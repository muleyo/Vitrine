use std::{
    io::ErrorKind,
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
};

use futures::channel::mpsc::UnboundedSender;
use ksni::{Icon, MenuItem, TrayMethods, menu::StandardItem};

use super::{Request, set_shown};
use crate::backend::{Command, Commands};

struct Tray {
    commands: Commands,
    requests: UnboundedSender<Request>,
}

impl Tray {
    fn ask(&self, request: Request) {
        // Fails only while the app is already quitting.
        let _ = self.requests.unbounded_send(request);
    }

    fn entry(label: &str, run: fn(&mut Self)) -> MenuItem<Self> {
        StandardItem { label: label.into(), activate: Box::new(move |tray, _| run(tray)), ..Default::default() }
            .into()
    }
}

const PICTURES: [&[u8]; 4] = [
    include_bytes!("../../assets/icons/22.png"),
    include_bytes!("../../assets/icons/32.png"),
    include_bytes!("../../assets/icons/44.png"),
    include_bytes!("../../assets/icons/64.png"),
];

fn picture(png: &[u8]) -> Option<Icon> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.into_rgba8();
    let (width, height) = (image.width() as i32, image.height() as i32);
    let mut data = image.into_raw();
    // The tray wants ARGB.
    data.as_chunks_mut::<4>().0.iter_mut().for_each(|pixel| pixel.rotate_right(1));
    Some(Icon { width, height, data })
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "vitrine".into()
    }

    fn title(&self) -> String {
        "Vitrine".into()
    }

    // Sent as pictures, a name is only found once the desktop reloads its icon theme.
    fn icon_pixmap(&self) -> Vec<Icon> {
        PICTURES.iter().filter_map(|png| picture(png)).collect()
    }

    fn tray_available(&self) {
        set_shown(true);
    }

    fn tray_unavailable(&self, _: ksni::Error) -> bool {
        set_shown(false);
        true
    }

    fn activate(&mut self, _: i32, _: i32, _: Option<String>) {
        self.ask(Request::Show);
    }

    fn secondary_activate(&mut self, _: i32, _: i32, _: Option<String>) {
        let _ = self.commands.send(Command::PlayPause);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            Self::entry("Show Vitrine", |t| t.ask(Request::Show)),
            MenuItem::Separator,
            Self::entry("Play or pause", |t| drop(t.commands.send(Command::PlayPause))),
            Self::entry("Next", |t| drop(t.commands.send(Command::Next))),
            Self::entry("Previous", |t| drop(t.commands.send(Command::Previous))),
            MenuItem::Separator,
            Self::entry("Quit", |t| t.ask(Request::Quit)),
        ]
    }
}

/// Waits for a tray that comes up later, as at login, and notices when it goes away.
pub fn spawn(
    runtime: &tokio::runtime::Handle,
    commands: Commands,
    requests: UnboundedSender<Request>,
) {
    // Taken back at once when there is no tray.
    set_shown(true);
    runtime.spawn(async move {
        match (Tray { commands, requests }).assume_sni_available(true).spawn().await {
            // The icon lives as long as its handle.
            Ok(_handle) => std::future::pending::<()>().await,
            Err(e) => {
                set_shown(false);
                log::warn!("no tray icon: {e}");
            }
        }
    });
}

/// Returns false when Vitrine already runs, after asking that one to show itself.
pub fn claim_instance(requests: UnboundedSender<Request>) -> bool {
    claim(dirs::runtime_dir().unwrap_or_else(std::env::temp_dir).join("vitrine.sock"), requests)
}

fn claim(path: PathBuf, requests: UnboundedSender<Request>) -> bool {
    if UnixStream::connect(&path).is_ok() {
        return false;
    }
    // Nobody answered, so a file here is left over from a crash.
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != ErrorKind::NotFound => log::warn!("{}: {e}", path.display()),
        _ => {}
    }
    match UnixListener::bind(&path) {
        Ok(listener) => drop(std::thread::spawn(move || {
            for _ in listener.incoming().flatten() {
                if requests.unbounded_send(Request::Show).is_err() {
                    break;
                }
            }
        })),
        Err(e) => log::warn!("single instance: {e}"),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{StreamExt, channel::mpsc, executor::block_on};

    #[test]
    fn tray_pictures_have_clear_corners_and_a_solid_middle() {
        for (png, size) in PICTURES.iter().zip([22, 32, 44, 64]) {
            let icon = picture(png).unwrap();
            assert_eq!((icon.width, icon.height), (size, size));
            assert_eq!(icon.data[0], 0);
            assert_eq!(icon.data[((size * size / 2 + size / 2) * 4) as usize], 255);
        }
    }

    #[test]
    fn a_second_start_shows_the_first_and_a_stale_socket_is_reused() {
        let path = std::env::temp_dir().join(format!("vitrine-test-{}.sock", std::process::id()));
        drop(UnixListener::bind(&path).unwrap());
        let (first, mut shown) = mpsc::unbounded();
        let (second, _unused) = mpsc::unbounded();
        assert!(claim(path.clone(), first));
        assert!(!claim(path.clone(), second));
        assert_eq!(block_on(shown.next()), Some(Request::Show));
        std::fs::remove_file(path).unwrap();
    }
}
