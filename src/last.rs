use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::config;

/// What was playing, so the next start can go on from there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Last {
    pub context: String,
    pub uri: String,
    pub name: String,
    pub byline: String,
    pub cover: Option<String>,
    pub duration_ms: u32,
    pub position_ms: u32,
    pub shuffle: bool,
    pub repeat: bool,
    pub repeat_track: bool,
}

impl Last {
    pub fn load() -> Option<Self> {
        config::read_json(&path()).filter(|last: &Self| !last.uri.is_empty())
    }

    pub fn save(&self) -> Result<()> {
        config::write_private(&path(), self)
    }

    pub fn forget() {
        // Usually missing already, and a leftover only shows an old song.
        let _ = std::fs::remove_file(path());
    }

    /// The list to play from, a song without one plays by itself.
    pub fn source(&self) -> &str {
        if self.context.starts_with("spotify:") { &self.context } else { &self.uri }
    }

    /// The position changes all the time and is not worth writing for.
    pub fn differs(&self, other: &Self) -> bool {
        *self != Self { position_ms: self.position_ms, ..other.clone() }
    }
}

fn path() -> PathBuf {
    config::data_dir().join("last.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_on_in_a_song_is_no_reason_to_write() {
        let last = Last { uri: "spotify:track:a".into(), position_ms: 1000, ..Default::default() };
        assert!(!last.differs(&Last { position_ms: 9000, ..last.clone() }));
        assert!(last.differs(&Last { shuffle: true, ..last.clone() }));
    }

    #[test]
    fn a_song_without_a_list_plays_by_itself() {
        let mut last = Last { uri: "spotify:track:a".into(), ..Default::default() };
        assert_eq!(last.source(), "spotify:track:a");
        last.context = "-".into();
        assert_eq!(last.source(), "spotify:track:a");
        last.context = "spotify:playlist:p".into();
        assert_eq!(last.source(), "spotify:playlist:p");
    }
}
