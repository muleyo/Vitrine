// A console window next to the player would be odd.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod auth;
mod backend;
mod child;
mod config;
mod equalizer;
mod glass;
mod home;
mod input;
mod last;
mod library;
mod media_keys;
mod pairing;
mod player;
mod remote;
mod search;
mod setup;
mod smooth;
mod soloist;
mod theme;
mod tray;
mod ui;
mod update;

use std::{sync::Arc, time::Duration};

use anyhow::Result;
use futures::{FutureExt, StreamExt, future::BoxFuture};
use gpui::{
    App, Bounds, Entity, Global, QuitMode, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowHandle, WindowOptions,
    http_client::{AsyncBody, HttpClient, Request, Response, Url, http::HeaderValue},
    prelude::*,
    px, size,
};

/// Lets gpui fetch cover art through reqwest.
struct Covers {
    http: reqwest::Client,
    runtime: tokio::runtime::Handle,
}

impl HttpClient for Covers {
    fn user_agent(&self) -> Option<&HeaderValue> {
        None
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(&self, request: Request<AsyncBody>) -> BoxFuture<'static, Result<Response<AsyncBody>>> {
        let http = self.http.clone();
        let url = request.uri().to_string();
        let task = self.runtime.spawn(async move {
            let response = http.get(url).send().await?;
            let status = response.status().as_u16();
            let body = AsyncBody::from(response.bytes().await?.to_vec());
            Ok(Response::builder().status(status).body(body)?)
        });
        async move { task.await? }.boxed()
    }
}

/// The interface outlives its window, so music and pages survive in the tray.
struct Ui {
    shell: Entity<ui::Shell>,
    window: Option<WindowHandle<ui::Shell>>,
    opening: bool,
}

impl Global for Ui {}

fn show_window(cx: &mut App) {
    let ui = cx.global::<Ui>();
    if ui.opening {
        return;
    }
    if let Some(window) = ui.window
        && window.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1180.), px(760.)), cx))),
        window_min_size: Some(size(px(900.), px(600.))),
        window_background: if glass::available() {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Transparent
        },
        window_decorations: Some(WindowDecorations::Client),
        // Windows would draw its own bar above ours otherwise.
        titlebar: Some(TitlebarOptions {
            title: Some("Vitrine".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        app_id: Some("vitrine".into()),
        icon: window_icon(),
        ..Default::default()
    };
    let ui = cx.global_mut::<Ui>();
    ui.opening = true;
    let shell = ui.shell.clone();
    let opened = cx.open_window(options, move |window, cx| {
        window.set_window_title("Vitrine");
        shell.update(cx, |shell, cx| shell.shown(window, cx));
        shell
    });
    cx.spawn(async move |cx| {
        let opened = opened.await;
        cx.update(|cx| {
            let ui = cx.global_mut::<Ui>();
            ui.opening = false;
            match opened {
                Ok(window) => ui.window = Some(window),
                Err(e) => {
                    eprintln!("vitrine: could not open a window: {e:#}");
                    cx.quit();
                }
            }
        });
    })
    .detach();
}

/// Only X11 asks for a picture, everything else goes by the desktop entry.
fn window_icon() -> Option<Arc<image::RgbaImage>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let picture = image::load_from_memory(include_bytes!("../assets/icons/64.png")).ok()?;
    Some(Arc::new(picture.into_rgba8()))
}

fn main() -> Result<()> {
    env_logger::init();
    #[cfg(windows)]
    update::finish();
    let (requests, mut asked) = futures::channel::mpsc::unbounded();
    if !tray::claim_instance(requests.clone()) {
        return Ok(());
    }
    let runtime = tokio::runtime::Runtime::new()?;
    let (commands, events) = backend::spawn(runtime.handle());
    let media = media_keys::spawn(commands.clone());
    tray::spawn(runtime.handle(), commands.clone(), requests);
    let covers = Covers {
        http: reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?,
        runtime: runtime.handle().clone(),
    };

    gpui_platform::application()
        .with_assets(theme::Icons)
        .with_http_client(Arc::new(covers))
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            cx.bind_keys(ui::key_bindings());
            cx.bind_keys(input::key_bindings());
            cx.on_window_closed(|cx, _| {
                // Without a tray icon there would be no way back.
                let stays = tray::is_shown() && cx.global::<Ui>().shell.read(cx).closes_to_tray();
                if !stays {
                    cx.quit();
                }
            })
            .detach();
            let shell = cx.new(|cx| ui::Shell::new(commands, events, media, cx));
            cx.set_global(Ui { shell, window: None, opening: false });
            show_window(cx);
            cx.spawn(async move |cx| {
                while let Some(request) = asked.next().await {
                    cx.update(|cx| match request {
                        tray::Request::Show => show_window(cx),
                        tray::Request::Quit => cx.quit(),
                    });
                }
            })
            .detach();
        });
    Ok(())
}
