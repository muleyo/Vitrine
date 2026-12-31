use std::{fs, io::Write, path::PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{equalizer, soloist::Quality};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 0.0 is clear glass, 1.0 is solid.
    pub opacity: f32,
    pub volume: u16,
    /// Where the sound comes back to after muting.
    pub unmuted_volume: u16,
    pub quality: Quality,
    pub levelling: bool,
    pub equalizer: equalizer::Settings,
    /// Closing the window keeps the music playing.
    pub close_to_tray: bool,
    pub look_for_updates: bool,
    pub accent: usize,
    pub tone: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            opacity: 0.45,
            volume: u16::MAX / 2,
            unmuted_volume: u16::MAX / 4,
            quality: Quality::default(),
            levelling: true,
            equalizer: equalizer::Settings::default(),
            close_to_tray: true,
            look_for_updates: true,
            accent: 0,
            tone: 0,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let mut config: Self = read_json(&config_path()).unwrap_or_default();
        config.opacity = config.opacity.clamp(0.0, 1.0);
        config
    }

    pub fn save(&self) -> Result<()> {
        write_private(&config_path(), self)
    }
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_default()
        .join("vitrine/config.json")
}

pub fn data_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_default().join("vitrine")
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_default().join("vitrine")
}

pub fn read_json<T: DeserializeOwned>(path: &PathBuf) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Tokens go through here, so the file is never readable by other users.
pub fn write_private<T: Serialize>(path: &PathBuf, value: &T) -> Result<()> {
    let dir = path.parent().context("path has no parent")?;
    fs::create_dir_all(dir)?;
    let temp = path.with_extension("tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // On Windows the profile folder is already private.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temp)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    fs::rename(&temp, path)?;
    Ok(())
}
