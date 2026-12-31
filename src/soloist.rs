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
use tokio::{net::TcpStream, sync::watch};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};

use crate::{child, config, equalizer, setup};

pub const FILE_NAME: &str = if cfg!(windows) { "soloist.exe" } else { "soloist" };

const EXPIRED: i32 = 10;
const END_TIMEOUT: Duration = Duration::from_secs(3);
const PAUSE_TIMEOUT: Duration = Duration::from_secs(1);
const RETURN_TIMEOUT: Duration = Duration::from_secs(8);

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

/// What Soloist takes only at its start.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tuning {
    /// The same volume for all songs. Spotify keeps this too, but Soloist does not follow it.
    pub levelling: bool,
    pub equalizer: equalizer::Settings,
}

impl Tuning {
    fn sounds_like(&self, other: &Self) -> bool {
        self.levelling == other.levelling && self.equalizer.sounds_like(&other.equalizer)
    }

    fn options(&self) -> [&'static str; 2] {
        ["--volume-normalization", if self.levelling { "normal" } else { "off" }]
    }
}

/// Soloist takes the quality from Spotify's servers, not from a local option.
pub async fn store_quality(session: &Session, device: &str, quality: Quality) -> Result<()> {
    settings_call(session, "WriteDeviceValue", quality_request(device, quality)).await?;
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

fn quality_request(device: &str, quality: Quality) -> Value {
    json!({
        "device_descriptor": { "device_id": device },
        "field": [{ "id": "AUDIO_QUALITY", "value": { "int_value": quality.level() } }],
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
        if let Some(mut socket) = connect().await {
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

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn port_file() -> PathBuf {
    data_dir().join("ws.port")
}

/// The port changes with every start, so it is read again each time.
async fn connect() -> Option<Socket> {
    let port = std::fs::read_to_string(port_file()).ok()?;
    let (socket, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}", port.trim())).await.ok()?;
    Some(socket)
}

async fn next_event(socket: &mut Socket) -> Option<Value> {
    loop {
        if let Message::Text(text) = socket.next().await?.ok()? {
            return serde_json::from_str(&text).ok();
        }
    }
}

fn request(command: &str) -> Message {
    Message::text(json!({ "type": "command", "command": command }).to_string())
}

/// What was going on before a restart.
struct Place {
    playing: bool,
    position_ms: u64,
}

impl Place {
    /// `None` when another device is in use, or nothing was played yet.
    fn from_event(event: &Value) -> Option<Self> {
        let status = event["status"].as_str().filter(|status| *status != "idle")?;
        let position_ms = event["position"]["position_ms"].as_u64()?;
        (event["is_active"] == true).then_some(Self { playing: status != "paused", position_ms })
    }

    /// A returning Soloist first reports the start of the song.
    fn is_reached_in(&self, event: &Value) -> bool {
        event["status"] == if self.playing { "playing" } else { "paused" }
            && Self::from_event(event).is_some_and(|now| now.position_ms + 2000 >= self.position_ms)
    }
}

/// Pauses first, only then does Soloist keep the exact position.
async fn pause_to_restart() -> Option<Place> {
    let mut socket = connect().await?;
    let mut place = None;
    let paused = tokio::time::timeout(PAUSE_TIMEOUT, async {
        while let Some(event) = next_event(&mut socket).await {
            if event["type"] != "playback_state" {
                continue;
            }
            let Some(now) = Place::from_event(&event) else { return };
            let was_playing = place.as_ref().is_some_and(|before: &Place| before.playing);
            let done = !now.playing;
            let asked = place.is_some();
            place = Some(Place { playing: now.playing || was_playing, ..now });
            if done || !asked && socket.send(request("pause")).await.is_err() {
                return;
            }
        }
    });
    // Without an answer it goes on from a few seconds earlier.
    let _ = paused.await;
    place
}

/// Waits for the login of a new start, before that it ignores commands.
async fn return_to(place: &Place) -> Result<()> {
    let mut asked = false;
    let back = tokio::time::timeout(RETURN_TIMEOUT, async {
        loop {
            if let Some(mut socket) = connect().await {
                while let Some(event) = next_event(&mut socket).await {
                    if !asked && event["type"] == "auth_state" && event["logged_in"] == true {
                        socket.send(request(if place.playing { "play" } else { "activate" })).await?;
                        asked = true;
                    }
                    if asked && event["type"] == "playback_state" && place.is_reached_in(&event) {
                        return Ok(());
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    });
    match back.await {
        Ok(result) => result,
        // Paused or changed by someone in the meantime.
        Err(_) if asked => Ok(()),
        Err(_) => Err(anyhow!("Soloist did not come back, press play")),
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
    /// What the running one was started with.
    tuning: Tuning,
}

impl Soloist {
    /// True once it is installed, has its key and is paired.
    pub fn is_set_up() -> bool {
        setup::missing().is_none()
    }

    /// Starts the player unless it is already running.
    pub fn ensure_running(&mut self, volume: u16, tuning: &Tuning) -> Result<()> {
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
        // Without it there is still music.
        if let Err(e) = tuning.equalizer.store() {
            log::warn!("equalizer: {e:#}");
        }
        // Left behind by the last one, nobody listens there any more.
        let _ = std::fs::remove_file(port_file());
        std::fs::create_dir_all(config::cache_dir())?;
        let log = std::fs::File::create(log_path())?;
        let mut command = Command::new(program());
        command
            .args(["--device-name", &device_name(), "--integrator-name", "vitrine"])
            .args(["--ws", "127.0.0.1:0"])
            .args(["--initial-volume", &percent(volume).to_string()])
            .args(tuning.options())
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        self.child = Some(child::spawn(&mut command).map_err(|e| anyhow!("Could not start Soloist: {e}"))?);
        self.tuning = *tuning;
        Ok(())
    }

    /// Whether it runs and sounds different from what is wanted.
    pub fn is_out_of_tune(&mut self, tuning: &Tuning) -> bool {
        let running = self.child.as_mut().is_some_and(|child| matches!(child.try_wait(), Ok(None)));
        running && !self.tuning.sounds_like(tuning)
    }

    /// Starts it again with other sound settings. Song, place and queue are back within a second.
    pub async fn retune(&mut self, tuning: &Tuning, volume: u16) -> Result<()> {
        let place = pause_to_restart().await;
        self.end().await;
        self.ensure_running(volume, tuning)?;
        match place {
            Some(place) => return_to(&place).await,
            None => Ok(()),
        }
    }

    /// Like `stop`, but nothing of it is left afterwards.
    async fn end(&mut self) {
        let Some(mut child) = self.child.take() else { return };
        child::ask_to_end(&mut child);
        let gone = tokio::time::timeout(END_TIMEOUT, async {
            while matches!(child.try_wait(), Ok(None)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        if gone.await.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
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
        let request = quality_request("dev", Quality::Lossless);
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
    fn levelling_reaches_soloist_and_counts_as_a_change() {
        let on = Tuning { levelling: true, ..Default::default() };
        let off = Tuning { levelling: false, ..on };
        assert_eq!((on.options()[1], off.options()[1]), ("normal", "off"));
        assert!(on.sounds_like(&on) && !on.sounds_like(&off));
    }

    #[test]
    fn a_restart_is_over_once_the_old_place_is_reached() {
        let state = |status: &str, active: bool, ms: u64| {
            json!({ "type": "playback_state", "status": status, "is_active": active, "position": { "position_ms": ms } })
        };
        assert!(Place::from_event(&state("playing", false, 60_000)).is_none());
        assert!(Place::from_event(&state("idle", true, 0)).is_none());
        let paused = Place::from_event(&state("paused", true, 60_000)).unwrap();
        assert!(!paused.is_reached_in(&state("paused", true, 0)));
        assert!(paused.is_reached_in(&state("paused", true, 60_000)));
        let playing = Place::from_event(&state("buffering", true, 60_000)).unwrap();
        assert!(!playing.is_reached_in(&state("paused", true, 60_000)));
        assert!(playing.is_reached_in(&state("playing", true, 60_100)));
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
