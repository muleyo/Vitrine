use std::sync::LazyLock;

#[cfg(target_os = "linux")]
#[path = "glass/linux.rs"]
mod system;

/// Windows always blurs behind a window that asks for it.
#[cfg(windows)]
mod system {
    pub fn ask() -> Option<bool> {
        Some(true)
    }
}

/// Whether the desktop blurs what is behind a window. Without that a clear window is unreadable.
pub fn available() -> bool {
    static AVAILABLE: LazyLock<bool> = LazyLock::new(|| system::ask().unwrap_or(false));
    *AVAILABLE
}
