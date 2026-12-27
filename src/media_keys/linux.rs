use std::time::Duration;

use anyhow::Result;
use mpris_server::{
    Metadata, PlaybackStatus, Player, Time,
    zbus::{Connection, fdo::DBusProxy, Variant, names::BusName, proxy},
};
use tokio::sync::mpsc;

use super::Update;
use crate::backend::{Command, Commands};

/// Tells Plasma which program this entry already stands for, it then hides that one's.
const SHOWN_FOR: &str = "kde:pid";
/// Long enough for the desktop to notice, short enough to be missed.
const HANDOVER: Duration = Duration::from_millis(120);
const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// Spotify's own app shows the same playback as we do.
const MIRROR: &str = "org.mpris.MediaPlayer2.spotify";

#[proxy(
    interface = "org.mpris.MediaPlayer2.Player",
    default_path = "/org/mpris/MediaPlayer2",
    crate = "mpris_server::zbus"
)]
trait OtherPlayer {
    fn play(&self) -> mpris_server::zbus::Result<()>;
    fn pause(&self) -> mpris_server::zbus::Result<()>;
    #[zbus(property(emits_changed_signal = "false"))]
    fn playback_status(&self) -> mpris_server::zbus::Result<String>;
}

async fn mirror_pid(bus: &Connection) -> Option<u32> {
    let names = DBusProxy::new(bus).await.ok()?;
    names.get_connection_unix_process_id(BusName::try_from(MIRROR).ok()?).await.ok()
}

async fn playing_players(bus: &Connection) -> Vec<OtherPlayerProxy<'static>> {
    let mut playing = Vec::new();
    let Ok(names) = DBusProxy::new(bus).await else { return playing };
    for name in names.list_names().await.unwrap_or_default() {
        let name = name.to_string();
        // Pausing the mirror would pause us.
        if !name.starts_with(PREFIX) || name.starts_with(MIRROR) || name.starts_with("org.mpris.MediaPlayer2.vitrine") {
            continue;
        }
        let Ok(player) = OtherPlayerProxy::builder(bus).destination(name).build().await else { continue };
        if player.playback_status().await.is_ok_and(|status| status == "Playing") {
            playing.push(player);
        }
    }
    playing
}

/// Exposes playback to media keys and the desktop's player widget.
pub fn spawn(commands: Commands) -> mpsc::UnboundedSender<Update> {
    let (sender, updates) = mpsc::unbounded_channel();
    // The MPRIS player is not Send, so it gets its own thread.
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(e) => return log::warn!("media keys: {e}"),
        };
        let local = tokio::task::LocalSet::new();
        if let Err(e) = local.block_on(&runtime, serve(commands, updates)) {
            log::warn!("media keys: {e}");
        }
    });
    sender
}

async fn serve(commands: Commands, mut updates: mpsc::UnboundedReceiver<Update>) -> Result<()> {
    let player = Player::builder("vitrine")
        .identity("Vitrine")
        .desktop_entry("vitrine")
        .can_play(true)
        .can_pause(true)
        .can_go_next(true)
        .can_go_previous(true)
        .can_seek(true)
        .can_control(true)
        .build()
        .await?;

    let send = |make: fn() -> Command| {
        let commands = commands.clone();
        move |_: &Player| drop(commands.send(make()))
    };
    player.connect_play(send(|| Command::Play));
    player.connect_pause(send(|| Command::Pause));
    player.connect_stop(send(|| Command::Pause));
    player.connect_play_pause(send(|| Command::PlayPause));
    player.connect_next(send(|| Command::Next));
    player.connect_previous(send(|| Command::Previous));
    let seek = commands.clone();
    player.connect_set_position(move |_, _, position| {
        let _ = seek.send(Command::Seek(position.as_millis().max(0) as u32));
    });
    let ask = commands.clone();
    player.connect_set_volume(move |_, volume| {
        let _ = ask.send(Command::AskVolume((volume.clamp(0., 1.) * f64::from(u16::MAX)) as u16));
    });

    tokio::task::spawn_local(player.run());
    let bus = Connection::session().await?;
    let mut playing = false;
    while let Some(update) = updates.recv().await {
        match update {
            Update::Track { name, byline, cover, duration_ms } => {
                let mut metadata = Metadata::builder()
                    .title(name)
                    .artist([byline])
                    .length(Time::from_millis(duration_ms.into()));
                if let Some(cover) = cover {
                    metadata = metadata.art_url(cover);
                }
                let mut metadata = metadata.build();
                if let Some(pid) = mirror_pid(&bus).await {
                    metadata.set(SHOWN_FOR, Some(Variant::from(pid)));
                }
                player.set_metadata(metadata).await?;
            }
            Update::Playing(ms) => {
                player.set_position(Time::from_millis(ms.into()));
                if playing {
                    continue;
                }
                playing = true;
                if let Some(pid) = mirror_pid(&bus).await {
                    let mut metadata = player.metadata().clone();
                    metadata.set(SHOWN_FOR, Some(Variant::from(pid)));
                    player.set_metadata(metadata).await?;
                }
                // The desktop shows whoever started first, until that one pauses.
                let others = playing_players(&bus).await;
                for other in &others {
                    let _ = other.pause().await;
                }
                player.set_playback_status(PlaybackStatus::Playing).await?;
                if !others.is_empty() {
                    tokio::task::spawn_local(async move {
                        tokio::time::sleep(HANDOVER).await;
                        for other in &others {
                            let _ = other.play().await;
                        }
                    });
                }
            }
            Update::Paused(ms) => {
                playing = false;
                player.set_position(Time::from_millis(ms.into()));
                player.set_playback_status(PlaybackStatus::Paused).await?;
            }
            Update::Volume(level) => player.set_volume(f64::from(level) / f64::from(u16::MAX)).await?,
            Update::Stopped => {
                playing = false;
                player.set_playback_status(PlaybackStatus::Stopped).await?;
            }
        }
    }
    Ok(())
}
