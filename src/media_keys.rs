#[cfg_attr(target_os = "linux", path = "media_keys/linux.rs")]
#[cfg_attr(windows, path = "media_keys/windows.rs")]
mod system;

pub use system::spawn;

#[derive(Debug)]
pub enum Update {
    Track { name: String, byline: String, cover: Option<String>, duration_ms: u32 },
    Playing(u32),
    Paused(u32),
    Stopped,
    #[cfg_attr(windows, allow(dead_code))]
    Volume(u16),
}
