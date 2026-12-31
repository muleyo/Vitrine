//! Soloist's own equalizer, the same one Spotify's desktop app has.

use std::{fs, io::ErrorKind, path::Path};

use anyhow::Result;
use serde::{Deserialize, Deserializer, Serialize};

use crate::soloist;

pub const BANDS: [u32; 6] = [60, 150, 400, 1000, 2400, 15000];
/// Decibels in both directions.
pub const RANGE: f32 = 12.0;

pub type Gains = [f32; BANDS.len()];

pub const PRESETS: [(&str, Gains); 22] = [
    ("Flat", [0.0; 6]),
    ("Acoustic", [4.9, 3.95, 2.15, 1.75, 3.5, 2.15]),
    ("Bass booster", [4.25, 3.5, 1.25, 0.0, 0.0, 0.0]),
    ("Bass reducer", [-4.25, -3.5, -1.25, 0.0, 0.0, 0.0]),
    ("Classical", [3.75, 3.0, -1.5, -1.5, 0.0, 3.75]),
    ("Dance", [6.55, 4.99, 1.92, 3.65, 5.15, 0.0]),
    ("Deep", [3.55, 1.75, 2.85, 2.5, 1.45, -2.15]),
    ("Electronic", [3.8, 1.2, -2.15, 2.25, 0.85, 4.8]),
    ("Hip-hop", [4.25, 1.5, -1.0, -1.0, 1.5, 3.0]),
    ("Jazz", [3.0, 1.5, -1.5, -1.5, 0.0, 3.75]),
    ("Latin", [3.0, 0.0, -1.5, -1.5, -1.5, 4.5]),
    ("Loudness", [4.0, 0.0, -2.0, 0.0, -1.0, 1.0]),
    ("Lounge", [-1.5, -0.5, 4.0, 2.5, 0.0, 1.0]),
    ("Piano", [2.0, 0.0, 3.0, 1.5, 3.5, 3.5]),
    ("Pop", [-1.0, 0.0, 4.0, 4.0, 2.0, -1.5]),
    ("R&B", [6.92, 5.65, -2.19, -1.5, 2.32, 3.75]),
    ("Rock", [4.0, 3.0, -0.5, -1.0, 0.5, 4.5]),
    ("Small speakers", [4.25, 3.5, 1.25, 0.0, -1.25, -4.25]),
    ("Spoken word", [-0.47, 0.0, 3.46, 4.61, 4.84, 0.0]),
    ("Treble booster", [0.0, 0.0, 0.0, 1.25, 2.5, 5.5]),
    ("Treble reducer", [0.0, 0.0, 0.0, -1.25, -2.5, -5.5]),
    ("Vocal booster", [-3.0, -3.0, 3.75, 3.75, 3.0, -1.5]),
];

/// All of the names Soloist keeps these settings under start like this.
const PREFIX: &str = "audio.equalizer";
const FILTERS: [&str; BANDS.len()] =
    ["low_shelf", "low_peak", "low_mid_peak", "high_mid_peak", "high_peak", "high_shelf"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub on: bool,
    #[serde(deserialize_with = "stored_gains")]
    pub gains: Gains,
}

impl Settings {
    /// Flat is not the same as off, Soloist then still leaves room for boosts.
    pub fn sounds_like(&self, other: &Self) -> bool {
        self.on == other.on && (!self.on || self.gains == other.gains)
    }

    /// Only while Soloist is stopped, it reads them at the start and may write its own when it ends.
    pub fn store(&self) -> Result<()> {
        for account in fs::read_dir(soloist::data_dir().join("settings/Users"))? {
            self.store_in(&account?.path().join("prefs"))?;
        }
        Ok(())
    }

    fn store_in(&self, path: &Path) -> Result<()> {
        let old = match fs::read_to_string(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
            other => other?,
        };
        let new = self.put_into(&old);
        if new != old {
            fs::write(path, new)?;
        }
        Ok(())
    }

    fn put_into(&self, prefs: &str) -> String {
        let others = prefs.lines().filter(|line| !line.starts_with(PREFIX)).map(str::to_owned);
        let gains = FILTERS.iter().zip(self.gains).map(|(filter, gain)| {
            // The full range of a 32 bit number stands for 12 decibels.
            let share = f64::from(gain.clamp(-RANGE, RANGE) / RANGE);
            format!("{PREFIX}.{filter}_gain_v2={:.0}", share * f64::from(i32::MAX))
        });
        others.chain([format!("{PREFIX}_v2={}", self.on)]).chain(gains).map(|line| line + "\n").collect()
    }
}

fn stored_gains<'de, D: Deserializer<'de>>(source: D) -> Result<Gains, D::Error> {
    let stored = Vec::<f32>::deserialize(source)?;
    Ok(Gains::try_from(stored.as_slice()).unwrap_or_else(|_| from_ten_bands(&stored)))
}

/// Vitrine had ten other bands up to 0.1.2, their curve is read off at the new ones.
fn from_ten_bands(old: &[f32]) -> Gains {
    const OLD_BANDS: [f32; 10] = [32., 64., 125., 250., 500., 1000., 2000., 4000., 8000., 16000.];
    if old.len() != OLD_BANDS.len() {
        return Gains::default();
    }
    BANDS.map(|frequency| {
        let frequency = frequency as f32;
        let right = OLD_BANDS.iter().position(|band| *band >= frequency).unwrap_or(9).max(1);
        let (from, to) = (OLD_BANDS[right - 1], OLD_BANDS[right]);
        let share = (frequency / from).ln() / (to / from).ln();
        ((old[right - 1] + (old[right] - old[right - 1]) * share) * 2.).round() / 2.
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soloist_gets_the_numbers_it_expects() {
        let settings = Settings { on: true, gains: [9.0, 0.0, 40.0, 3.0, 0.0, -9.0] };
        let prefs = settings.put_into("audio.normalize_v2=false\naudio.equalizer_v2=false\naudio.equalizer.low_shelf_gain_v2=7\n");
        let lines: Vec<_> = prefs.lines().collect();
        assert_eq!(lines[..3], ["audio.normalize_v2=false", "audio.equalizer_v2=true", "audio.equalizer.low_shelf_gain_v2=1610612735"]);
        assert_eq!(lines[4], "audio.equalizer.low_mid_peak_gain_v2=2147483647");
        assert_eq!(lines[7], "audio.equalizer.high_shelf_gain_v2=-1610612735");
        assert_eq!(lines.len(), 8);
        assert_eq!(settings.put_into(&prefs), prefs);
    }

    #[test]
    fn only_what_can_be_heard_counts_as_a_change() {
        let off = Settings::default();
        let moved = Settings { gains: [3.0; 6], ..off };
        assert!(off.sounds_like(&moved));
        assert!(!off.sounds_like(&Settings { on: true, ..off }));
        assert!(!moved.sounds_like(&Settings { on: true, ..moved }));
    }

    #[test]
    fn a_curve_from_ten_bands_is_carried_over() {
        let read = |text| serde_json::from_str::<Settings>(text).unwrap();
        let old = read(r#"{ "on": true, "gains": [6, 6, 4, 2, 0, 0, 0, 0, 0, -4] }"#);
        assert_eq!(old, Settings { on: true, gains: [6.0, 3.5, 0.5, 0.0, 0.0, -3.5] });
        let new = Settings { on: true, gains: PRESETS[1].1 };
        let text = serde_json::to_string(&new).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), new);
        assert_eq!(read(r#"{ "on": true, "gains": [1] }"#).gains, [0.0; 6]);
    }
}
