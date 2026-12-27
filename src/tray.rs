use std::sync::atomic::{AtomicBool, Ordering};

#[cfg_attr(target_os = "linux", path = "tray/linux.rs")]
#[cfg_attr(windows, path = "tray/windows.rs")]
mod system;

pub use system::{claim_instance, spawn};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Request {
    Show,
    Quit,
}

static SHOWN: AtomicBool = AtomicBool::new(false);

/// Whether there is a tray icon to come back from. Some desktops have no tray at all.
pub fn is_shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

fn set_shown(shown: bool) {
    SHOWN.store(shown, Ordering::Relaxed);
}
