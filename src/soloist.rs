use std::{
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

use anyhow::{Result, anyhow, bail, ensure};
use futures::{SinkExt, StreamExt};
use librespot_core::session::Session;
use librespot_protocol::connect::Cluster;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

use crate::{child, config, setup};

pub const FILE_NAME: &str = if cfg!(windows) { "soloist.exe" } else { "soloist" };

const EXPIRED: i32 = 10;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Quality {
    Normal,
    High,
    VeryHigh,
    #[default]
    Lossless,
}

impl Quality {
    pub const ALL: [Self; 4] = [Self::Normal, Self::High, Self::VeryHigh, Self::Lossless];

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::High => "High",
            Self::VeryHigh => "Very high",
            Self::Lossless => "Lossless",
        }
    }

    /// The number Spotify's settings service uses.
    fn level(self) -> u8 {
        match self {
            Self::Normal => 2,
            Self::High => 3,
            Self::VeryHigh => 4,
            Self::Lossless => 6,
        }
    }
}

/// Soloist takes these from Spotify's servers, not from local options.
pub async fn store_settings(
    session: &Session,
    device: &str,
    quality: Quality,
    levelling: bool,
) -> Result<()> {
    settings_call(session, "WriteDeviceValue", settings_request(device, quality, levelling)).await?;
    Ok(())
}

/// Fading between songs. Spotify keeps it for the whole account, not per device.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crossfade {
    pub on: bool,
    pub ms: u32,
}

impl Crossfade {
    pub const LONGEST_MS: u32 = 12_000;

    fn from_reply(reply: &Value) -> Option<Self> {
        let fields = reply["user_settings"].as_array()?;
        let value = |id: &str| fields.iter().find(|f| f["id"] == id).map(|f| &f["value"]);
        Some(Self {
            on: value("CROSSFADE")?["bool_value"].as_bool().unwrap_or(false),
            ms: value("CROSSFADE_DURATION_MS")
                .and_then(|v| v["int_value"].as_u64())
                .map_or(5000, |ms| ms.min(Self::LONGEST_MS.into()) as u32),
        })
    }

    pub async fn load(session: &Session) -> Result<Option<Self>> {
        let wanted = json!({ "requested_setting_fields": ["CROSSFADE", "CROSSFADE_DURATION_MS"] });
        Ok(Self::from_reply(&settings_call(session, "GetSettings", wanted).await?))
    }

    pub async fn store(self, session: &Session) -> Result<()> {
        let settings = json!({ "user_settings": [
            { "id": "CROSSFADE", "value": { "bool_value": self.on } },
            { "id": "CROSSFADE_DURATION_MS", "value": { "int_value": self.ms } },
        ] });
        settings_call(session, "WriteUserSettingValue", settings).await?;
        Ok(())
    }
}

async fn settings_call(session: &Session, method: &str, body: Value) -> Result<Value> {
    let spclient = session.spclient();
    let url = format!(
        "{}/playback-settings/spotify.playbacksettings.PlaybackSettingsService/{method}",
        spclient.base_url().await?
    );
    // Sent directly, the query that SpClient adds makes this service answer 404.
    let response = reqwest::Client::new()
        .post(url)
        .timeout(Duration::from_secs(15))
        .bearer_auth(session.login5().auth_token().await?.access_token)
        .header("client-token", spclient.client_token().await?)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    ensure!(response.status().is_success(), "Spotify refused the sound settings ({})", response.status());
    Ok(serde_json::from_slice(&response.bytes().await.map_err(reqwest::Error::without_url)?)?)
}

fn settings_request(device: &str, quality: Quality, levelling: bool) -> Value {
    json!({
        "device_descriptor": { "device_id": device },
        "field": [
            { "id": "AUDIO_QUALITY", "value": { "int_value": quality.level() } },
            { "id": "NORMALIZE", "value": { "bool_value": levelling } },
        ],
    })
}

#[derive(Debug, PartialEq)]
pub enum Heard {
    Quality(String),
    /// In percent, also when the desktop's mixer or a phone changed it.
    Volume(u32),
}

/// Talks to Soloist on this computer: volume goes out, what really happens comes back.
pub async fn link(mut volume: watch::Receiver<u16>, mut report: impl FnMut(Heard) -> bool) {
    loop {
        // The port changes with every start, so it is read again each time.
        if let Ok(port) = std::fs::read_to_string(data_dir().join("ws.port"))
            && let Ok((mut socket, _)) =
                tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}", port.trim())).await
        {
            loop {
                tokio::select! {
                    // Only the newest value is kept, so a fast drag never piles up.
                    Ok(()) = volume.changed() => {
                        let level = percent(*volume.borrow_and_update());
                        if socket.send(Message::text(volume_request(level))).await.is_err() {
                            break;
                        }
                    }
                    message = socket.next() => {
                        let Some(Ok(message)) = message else { break };
                        let Message::Text(text) = message else { continue };
                        let heard = serde_json::from_str(&text).ok().and_then(|event| heard(&event));
                        if let Some(heard) = heard && !report(heard) {
                            return;
                        }
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

fn volume_request(level: u32) -> String {
    json!({ "type": "command", "command": "set_volume", "volume": level }).to_string()
}

fn heard(event: &Value) -> Option<Heard> {
    if event["type"] == "volume_changed" {
        return event["volume"].as_u64().map(|percent| Heard::Volume(percent.min(100) as u32));
    }
    quality_label(event).map(Heard::Quality)
}

/// `None` for messages that say nothing about the quality.
fn quality_label(event: &Value) -> Option<String> {
    if event["type"] != "playback_state" {
        return None;
    }
    let quality = &event["audio_quality"];
    Some(match quality["tier"].as_str()? {
        "low" => "Low".into(),
        "normal" => "Normal".into(),
        "high" => "High".into(),
        "very_high" => "Very high".into(),
        "lossless" => match quality["source_bit_depth"].as_u64() {
            Some(bits) => format!("Lossless {bits}-bit"),
            None => "Lossless".into(),
        },
        _ => String::new(),
    })
}

/// Spotify's headless player, which makes the sound on this computer.
#[derive(Default)]
pub struct Soloist {
    child: Option<Child>,
}

impl Soloist {
    /// True once it is installed, has its key and is paired.
    pub fn is_set_up() -> bool {
        setup::missing().is_none()
    }

    /// Starts the player unless it is already running.
    pub fn ensure_running(&mut self, volume: u16, output: Option<&str>) -> Result<()> {
        if let Some(child) = &mut self.child {
            match child.try_wait()? {
                None => return Ok(()),
                Some(status) if status.code() == Some(EXPIRED) => {
                    self.child = None;
                    bail!(Expired);
                }
                // Also the case for a moment after a quick restart, the old one still holds its files.
                Some(status) => log::warn!("soloist ended with {status}, starting it again"),
            }
        }
        std::fs::create_dir_all(config::cache_dir())?;
        let log = std::fs::File::create(log_path())?;
        let mut command = Command::new(program());
        command
            .args(["--device-name", &device_name(), "--integrator-name", "vitrine"])
            .args(["--ws", "127.0.0.1:0"])
            .args(["--initial-volume", &percent(volume).to_string()])
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        if let Some(output) = output {
            command.args(["--audio-device", output]);
        }
        self.child = Some(child::spawn(&mut command).map_err(|e| anyhow!("Could not start Soloist: {e}"))?);
        Ok(())
    }

    /// Why it ended, in its own words. `None` while it runs.
    pub fn complaint(&mut self) -> Option<String> {
        self.child.as_mut()?.try_wait().ok()??;
        complaint_in(&std::fs::read_to_string(log_path()).ok()?)
    }

    /// Its login can get lost, it then runs but nobody can play on it.
    pub fn waits_for_login(&self) -> bool {
        self.child.is_some() && std::fs::read_to_string(log_path()).is_ok_and(|log| lost_login(&log))
    }

    pub fn stop(&mut self) {
        let Some(mut child) = self.child.take() else { return };
        if matches!(child.try_wait(), Ok(None)) {
            child::ask_to_end(&mut child);
        }
    }
}

/// Spotify ends every build after 90 days.
#[derive(Debug)]
pub struct Expired;

impl std::fmt::Display for Expired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This Soloist version has expired")
    }
}

impl std::error::Error for Expired {}

/// The one Vitrine downloads and keeps current.
pub fn own_folder() -> PathBuf {
    config::data_dir().join("soloist")
}

/// Apps started from the menu do not search `~/.local/bin`, so it is checked here.
fn found() -> Option<PathBuf> {
    let own = own_folder().join(FILE_NAME);
    let user = dirs::executable_dir().map(|dir| dir.join(FILE_NAME));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut places = std::iter::once(own).chain(user).chain(std::env::split_paths(&path).map(|dir| dir.join(FILE_NAME)));
    places.find(|place| place.is_file())
}

pub fn program() -> PathBuf {
    found().unwrap_or_else(|| FILE_NAME.into())
}

pub fn is_installed() -> bool {
    found().is_some()
}

/// Two computers on one account need different names.
pub fn device_name() -> String {
    match hostname::get().ok().and_then(|name| name.into_string().ok()).filter(|name| !name.is_empty()) {
        Some(host) => format!("Vitrine ({host})"),
        None => "Vitrine PC".into(),
    }
}

/// The Connect id of our Soloist, once it has shown up. A name could be another computer's.
pub fn device_in(cluster: &Cluster) -> Option<String> {
    own_id().filter(|id| is_ready(cluster, id))
}

fn is_ready(cluster: &Cluster, id: &str) -> bool {
    cluster.device.get(id).is_some_and(|info| info.can_play && !info.is_offline)
}

pub fn own_id() -> Option<String> {
    let id = std::fs::read_to_string(data_dir().join(".device_id")).ok()?;
    Some(id.trim().to_owned()).filter(|id| !id.is_empty())
}

pub fn data_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_default().join("soloist");
    if cfg!(windows) { base.join("data") } else { base }
}

fn log_path() -> PathBuf {
    config::cache_dir().join("soloist.log")
}

fn lost_login(log: &str) -> bool {
    log.contains("waiting for login") && !log.contains("logged in as")
}

pub fn complaint_in(log: &str) -> Option<String> {
    log.lines().rev().find_map(|line| line.strip_prefix("Error: ")).map(str::to_owned)
}

pub fn level(percent: u32) -> u16 {
    (percent * u32::from(u16::MAX) / 100) as u16
}

fn percent(volume: u16) -> u32 {
    (u32::from(volume) * 100 + u32::from(u16::MAX) / 2) / u32::from(u16::MAX)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_is_taken_from_the_log() {
        let log = "client expires in 88 days\nError: another session is running\nStop it first.\n";
        assert_eq!(complaint_in(log).as_deref(), Some("another session is running"));
        assert_eq!(complaint_in("logged in\n"), None);
        assert!(lost_login("ready\nwaiting for login, connect from your app\nrunning\n"));
        assert!(!lost_login("ready\nrestoring session\nlogged in as someone\n"));
    }

    #[test]
    fn crossfade_is_read_from_the_account() {
        let reply = json!({ "user_settings": [
            { "id": "GAPLESS", "value": { "bool_value": true } },
            { "id": "CROSSFADE", "value": { "bool_value": true } },
            { "id": "CROSSFADE_DURATION_MS", "value": { "int_value": 5360 } },
        ] });
        assert_eq!(Crossfade::from_reply(&reply), Some(Crossfade { on: true, ms: 5360 }));
        assert_eq!(Crossfade::from_reply(&json!({})), None);
    }
    use librespot_protocol::connect::DeviceInfo;

    #[test]
    fn lossless_uses_the_number_the_service_expects() {
        let request = settings_request("dev", Quality::Lossless, true);
        assert_eq!(request["field"][1]["value"]["bool_value"], true);
        assert_eq!(request["device_descriptor"]["device_id"], "dev");
        assert_eq!(request["field"][0]["id"], "AUDIO_QUALITY");
        assert_eq!(request["field"][0]["value"]["int_value"], 6);
    }

    #[test]
    fn label_shows_only_what_soloist_reports() {
        let state = |tier: &str, bits: Value| {
            json!({ "type": "playback_state", "audio_quality": { "tier": tier, "source_bit_depth": bits } })
        };
        assert_eq!(quality_label(&state("lossless", json!(24))).as_deref(), Some("Lossless 24-bit"));
        assert_eq!(quality_label(&state("lossless", Value::Null)).as_deref(), Some("Lossless"));
        assert_eq!(quality_label(&state("high", Value::Null)).as_deref(), Some("High"));
        assert_eq!(quality_label(&state("unknown", Value::Null)).as_deref(), Some(""));
        assert_eq!(quality_label(&json!({ "type": "volume_changed", "volume": 3 })), None);
    }

    #[test]
    fn hears_when_something_else_changes_the_volume() {
        let event = json!({ "type": "volume_changed", "volume": 54 });
        assert_eq!(heard(&event), Some(Heard::Volume(54)));
        assert!((0..=100).all(|p| percent(level(p)) == p));
    }

    #[test]
    fn volume_covers_the_whole_range() {
        assert_eq!([0, u16::MAX / 2, u16::MAX].map(percent), [0, 50, 100]);
    }

    #[test]
    fn an_offline_soloist_is_not_a_target() {
        let cluster = |is_offline| Cluster {
            device: [(
                "s".to_owned(),
                DeviceInfo { can_play: true, is_offline, ..Default::default() },
            )]
            .into(),
            ..Default::default()
        };
        assert!(is_ready(&cluster(false), "s") && !is_ready(&cluster(false), "another computer"));
        assert!(!is_ready(&cluster(true), "s"));
    }
}
