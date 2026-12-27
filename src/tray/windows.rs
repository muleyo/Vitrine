use std::{io::Write as _, thread};

use futures::channel::mpsc::UnboundedSender;
use tokio::net::windows::named_pipe::ServerOptions;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, TranslateMessage};

use super::{Request, set_shown};
use crate::backend::{Command, Commands};

const PICTURE: &[u8] = include_bytes!("../../assets/icons/32.png");

pub fn spawn(_: &tokio::runtime::Handle, commands: Commands, requests: UnboundedSender<Request>) {
    // The icon belongs to the thread that made it and needs its messages delivered there.
    thread::spawn(move || {
        if let Err(e) = run(commands, requests) {
            log::warn!("no tray icon: {e}");
        }
    });
}

fn run(commands: Commands, requests: UnboundedSender<Request>) -> anyhow::Result<()> {
    let picture = image::load_from_memory_with_format(PICTURE, image::ImageFormat::Png)?.into_rgba8();
    let (width, height) = picture.dimensions();
    let show = MenuItem::new("Show Vitrine", true, None);
    let toggle = MenuItem::new("Play or pause", true, None);
    let next = MenuItem::new("Next", true, None);
    let previous = MenuItem::new("Previous", true, None);
    let quit = MenuItem::new("Quit", true, None);
    let menu = Menu::new();
    menu.append_items(&[
        &show,
        &PredefinedMenuItem::separator(),
        &toggle,
        &next,
        &previous,
        &PredefinedMenuItem::separator(),
        &quit,
    ])?;

    // Sending fails only while the app is already quitting.
    let asked = requests.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left, button_state: MouseButtonState::Up, ..
        } = event
        {
            let _ = asked.unbounded_send(Request::Show);
        }
    }));
    let ids = [show.id(), toggle.id(), next.id(), previous.id(), quit.id()].map(Clone::clone);
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        match ids.iter().position(|id| *id == event.id) {
            Some(0) => drop(requests.unbounded_send(Request::Show)),
            Some(1) => drop(commands.send(Command::PlayPause)),
            Some(2) => drop(commands.send(Command::Next)),
            Some(3) => drop(commands.send(Command::Previous)),
            Some(4) => drop(requests.unbounded_send(Request::Quit)),
            _ => {}
        }
    }));
    let _icon = TrayIconBuilder::new()
        .with_tooltip("Vitrine")
        .with_icon(Icon::from_rgba(picture.into_raw(), width, height)?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;
    set_shown(true);

    // SAFETY: a plain message loop, the message is only read after Windows filled it in.
    unsafe {
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

/// Returns false when Vitrine already runs, after asking that one to show itself.
pub fn claim_instance(requests: UnboundedSender<Request>) -> bool {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let name = format!(r"\\.\pipe\vitrine-{user}");
    if let Ok(mut other) = std::fs::OpenOptions::new().write(true).open(&name) {
        let _ = other.write_all(b"show");
        return false;
    }
    thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(e) => return log::warn!("single instance: {e}"),
        };
        runtime.block_on(async {
            loop {
                let waiting = match ServerOptions::new().create(&name) {
                    Ok(pipe) => pipe,
                    Err(e) => return log::warn!("single instance: {e}"),
                };
                if waiting.connect().await.is_ok() && requests.unbounded_send(Request::Show).is_err() {
                    return;
                }
            }
        });
    });
    true
}
