use anyhow::Result;
use tokio::sync::mpsc;
use windows::{
    Foundation::{TimeSpan, TypedEventHandler, Uri},
    Media::{
        MediaPlaybackStatus, MediaPlaybackType, Playback::MediaPlayer, SystemMediaTransportControls,
        SystemMediaTransportControlsButton as Button, SystemMediaTransportControlsButtonPressedEventArgs,
        SystemMediaTransportControlsTimelineProperties,
    },
    Storage::Streams::RandomAccessStreamReference,
    core::HSTRING,
};

use super::Update;
use crate::backend::{Command, Commands};

/// Exposes playback to media keys and the player in Windows' volume panel.
pub fn spawn(commands: Commands) -> mpsc::UnboundedSender<Update> {
    let (sender, updates) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        if let Err(e) = serve(commands, updates) {
            log::warn!("media keys: {e}");
        }
    });
    sender
}

fn serve(commands: Commands, mut updates: mpsc::UnboundedReceiver<Update>) -> Result<()> {
    // An idle player is the way to these controls that needs no window.
    let player = MediaPlayer::new()?;
    player.CommandManager()?.SetIsEnabled(false)?;
    let controls = player.SystemMediaTransportControls()?;
    controls.SetIsPlayEnabled(true)?;
    controls.SetIsPauseEnabled(true)?;
    controls.SetIsNextEnabled(true)?;
    controls.SetIsPreviousEnabled(true)?;
    let pressed = TypedEventHandler::<
        SystemMediaTransportControls,
        SystemMediaTransportControlsButtonPressedEventArgs,
    >::new(move |_, event| {
        if let Some(event) = event.as_ref() {
            let command = match event.Button()? {
                Button::Play => Command::Play,
                Button::Pause => Command::Pause,
                Button::Next => Command::Next,
                Button::Previous => Command::Previous,
                _ => return Ok(()),
            };
            let _ = commands.send(command);
        }
        Ok(())
    });
    controls.ButtonPressed(&pressed)?;

    let mut length = 0;
    while let Some(update) = updates.blocking_recv() {
        match update {
            Update::Track { name, byline, cover, duration_ms } => {
                length = duration_ms;
                controls.SetIsEnabled(true)?;
                let shown = controls.DisplayUpdater()?;
                shown.SetType(MediaPlaybackType::Music)?;
                let song = shown.MusicProperties()?;
                song.SetTitle(&HSTRING::from(name))?;
                song.SetArtist(&HSTRING::from(byline))?;
                if let Some(cover) = cover {
                    let address = Uri::CreateUri(&HSTRING::from(cover))?;
                    shown.SetThumbnail(&RandomAccessStreamReference::CreateFromUri(&address)?)?;
                }
                shown.Update()?;
            }
            Update::Playing(ms) => {
                controls.SetPlaybackStatus(MediaPlaybackStatus::Playing)?;
                show_place(&controls, ms, length)?;
            }
            Update::Paused(ms) => {
                controls.SetPlaybackStatus(MediaPlaybackStatus::Paused)?;
                show_place(&controls, ms, length)?;
            }
            // Windows has its own slider for every app.
            Update::Volume(_) => {}
            Update::Stopped => controls.SetPlaybackStatus(MediaPlaybackStatus::Stopped)?,
        }
    }
    Ok(())
}

fn show_place(controls: &SystemMediaTransportControls, ms: u32, length: u32) -> Result<()> {
    // Windows counts in steps of 100 nanoseconds.
    let span = |ms: u32| TimeSpan { Duration: i64::from(ms) * 10_000 };
    let place = SystemMediaTransportControlsTimelineProperties::new()?;
    place.SetStartTime(span(0))?;
    place.SetMinSeekTime(span(0))?;
    place.SetPosition(span(ms))?;
    place.SetMaxSeekTime(span(length))?;
    place.SetEndTime(span(length))?;
    controls.UpdateTimelineProperties(&place)?;
    Ok(())
}
