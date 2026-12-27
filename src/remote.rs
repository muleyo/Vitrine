use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use http::Method;
use librespot_core::session::Session;
use librespot_protocol::{connect::Cluster, player::PlayerState};
use serde_json::{Value, json};

use crate::{backend::Command, player::Device};

const RESTART_AFTER_MS: u32 = 5_000;

/// Drives playback on another Spotify Connect device.
pub struct Remote<'a> {
    pub session: &'a Session,
    pub device: String,
}

impl Remote<'_> {
    pub async fn send(&self, command: &Command, playing: bool) -> Result<()> {
        let from = self.session.device_id();
        let to = &self.device;
        let (method, path, body) = match command {
            Command::Volume(volume) => (
                Method::PUT,
                format!("/connect-state/v1/connect/volume/from/{from}/to/{to}"),
                json!({ "volume": volume }),
            ),
            other => {
                let Some(command) = player_command(other, playing) else { return Ok(()) };
                (
                    Method::POST,
                    format!("/connect-state/v1/player/command/from/{from}/to/{to}"),
                    json!({ "command": command }),
                )
            }
        };
        let body = body.to_string();
        self.session.spclient().request(&method, &path, None, Some(body.as_bytes())).await?;
        Ok(())
    }
}

fn player_command(command: &Command, playing: bool) -> Option<Value> {
    Some(match command {
        Command::PlayContext { uri, track, shuffle } => play(
            json!({ "uri": uri, "url": format!("context://{uri}") }),
            track.as_ref().map_or(json!({}), |t| json!({ "track_uri": t })),
            *shuffle,
        ),
        Command::Resume(last) => {
            let uri = last.source();
            let mut body = play(
                json!({ "uri": uri, "url": format!("context://{uri}") }),
                json!({ "track_uri": last.uri }),
                last.shuffle,
            );
            let options = &mut body["options"];
            options["seek_to"] = json!(last.position_ms);
            options["player_options_override"]["repeating_context"] = json!(last.repeat);
            options["player_options_override"]["repeating_track"] = json!(last.repeat_track);
            body
        }
        Command::PlayPause if playing => json!({ "endpoint": "pause" }),
        Command::Play | Command::PlayPause => json!({ "endpoint": "resume" }),
        Command::Pause => json!({ "endpoint": "pause" }),
        Command::Next => json!({ "endpoint": "skip_next" }),
        Command::Previous => json!({ "endpoint": "skip_prev" }),
        Command::Seek(ms) => json!({ "endpoint": "seek_to", "value": ms, "position": ms }),
        Command::Shuffle(on) => json!({ "endpoint": "set_shuffling_context", "value": on }),
        Command::Repeat { context, track } => json!({
            "endpoint": "set_options",
            "repeating_context": context,
            "repeating_track": track,
        }),
        Command::Enqueue(track) => json!({
            "endpoint": "add_to_queue",
            "track": { "uri": track.uri, "metadata": { "is_queued": "true" }, "provider": "queue" },
        }),
        _ => return None,
    })
}

fn play(context: Value, skip_to: Value, shuffle: bool) -> Value {
    json!({
        "endpoint": "play",
        "context": context,
        "play_origin": { "feature_identifier": "vitrine" },
        "options": {
            "license": "on-demand",
            "skip_to": skip_to,
            "player_options_override": { "shuffling_context": shuffle },
        },
    })
}

/// True when the server already said it will refuse this, as DJ does for some buttons.
pub fn is_blocked(state: &PlayerState, command: &Command) -> bool {
    let rules = &state.restrictions;
    let reasons = match command {
        Command::Next => &rules.disallow_skipping_next_reasons,
        Command::Previous => &rules.disallow_skipping_prev_reasons,
        Command::Seek(_) => &rules.disallow_seeking_reasons,
        Command::Shuffle(_) => &rules.disallow_toggling_shuffle_reasons,
        Command::Repeat { .. } => &rules.disallow_toggling_repeat_context_reasons,
        Command::Enqueue(_) => &rules.disallow_add_to_queue_reasons,
        _ => return false,
    };
    !reasons.is_empty()
}

pub fn devices(cluster: &Cluster) -> Vec<Device> {
    let mut devices: Vec<_> = cluster
        .device
        .iter()
        .filter(|(_, info)| info.can_play && !info.is_offline)
        .map(|(id, info)| Device {
            id: id.clone(),
            name: info.name.clone(),
            active: *id == cluster.active_device_id,
        })
        .collect();
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    devices
}

/// The device playing right now, unless that is `me`.
pub fn active_elsewhere(cluster: &Cluster, me: &str) -> Option<String> {
    let id = &cluster.active_device_id;
    (!id.is_empty() && id != me && cluster.device.contains_key(id)).then(|| id.clone())
}

/// Whether going back means the start of this song instead of the one before.
pub fn restarts(state: &PlayerState) -> bool {
    position_ms(state) > RESTART_AFTER_MS && !is_blocked(state, &Command::Seek(0))
}

/// The song as its list names it. Spotify may play an identical copy with another uri.
pub fn song_uri(state: &PlayerState) -> &str {
    let track = &state.track;
    track.metadata.get("requested_uri").filter(|uri| !uri.is_empty()).unwrap_or(&track.uri)
}

pub fn position_ms(state: &PlayerState) -> u32 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    let run = if state.is_playing && !state.is_paused { (now - state.timestamp).max(0) } else { 0 };
    (state.position_as_of_timestamp + run).clamp(0, state.duration.max(0)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use librespot_protocol::connect::DeviceInfo;

    fn cluster(active: &str) -> Cluster {
        let info = |name: &str, can_play, is_offline| DeviceInfo {
            name: name.into(),
            can_play,
            is_offline,
            ..Default::default()
        };
        Cluster {
            active_device_id: active.into(),
            device: [
                ("me".to_owned(), info("Vitrine", true, false)),
                ("pc".to_owned(), info("Desk", true, false)),
                ("tv".to_owned(), info("Remote", false, false)),
                ("old".to_owned(), info("Desk", true, true)),
            ]
            .into(),
            ..Default::default()
        }
    }

    #[test]
    fn offline_and_silent_devices_are_hidden() {
        let devices = devices(&cluster("pc"));
        assert_eq!(devices.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["Desk", "Vitrine"]);
        assert!(devices[0].active && !devices[1].active);
    }

    #[test]
    fn only_another_device_counts_as_playing_elsewhere() {
        assert_eq!(active_elsewhere(&cluster("pc"), "me").as_deref(), Some("pc"));
        assert_eq!(active_elsewhere(&cluster("me"), "me"), None);
        assert_eq!(active_elsewhere(&cluster(""), "me"), None);
        assert_eq!(active_elsewhere(&cluster("gone"), "me"), None);
    }

    #[test]
    fn play_keeps_the_list_and_the_picked_song() {
        let command = Command::PlayContext {
            uri: "spotify:playlist:p".into(),
            track: Some("spotify:track:t".into()),
            shuffle: true,
        };
        let body = player_command(&command, false).unwrap();
        assert_eq!(body["context"]["uri"], "spotify:playlist:p");
        assert_eq!(body["options"]["skip_to"]["track_uri"], "spotify:track:t");
        assert_eq!(body["options"]["player_options_override"]["shuffling_context"], true);
    }

    #[test]
    fn going_back_restarts_a_song_that_has_played_a_while() {
        let at = |ms| PlayerState { position_as_of_timestamp: ms, duration: 200_000, ..Default::default() };
        assert!(!restarts(&at(4_000)));
        let mut state = at(6_000);
        assert!(restarts(&state));
        // Where jumping is not allowed, going back at all is better than nothing.
        state.restrictions.mut_or_insert_default().disallow_seeking_reasons.push("ad".into());
        assert!(!restarts(&state));
    }

    #[test]
    fn a_swapped_song_keeps_the_uri_from_its_list() {
        let mut state = PlayerState::default();
        let track = state.track.mut_or_insert_default();
        track.uri = "spotify:track:copy".into();
        assert_eq!(song_uri(&state), "spotify:track:copy");
        let track = state.track.mut_or_insert_default();
        track.metadata.insert("requested_uri".into(), "spotify:track:listed".into());
        assert_eq!(song_uri(&state), "spotify:track:listed");
    }

    #[test]
    fn going_on_starts_at_the_old_place() {
        let last = crate::last::Last {
            context: "spotify:playlist:p".into(),
            uri: "spotify:track:t".into(),
            position_ms: 61_000,
            repeat: true,
            ..Default::default()
        };
        let body = player_command(&Command::Resume(last), false).unwrap();
        assert_eq!(body["context"]["uri"], "spotify:playlist:p");
        assert_eq!(body["options"]["skip_to"]["track_uri"], "spotify:track:t");
        assert_eq!(body["options"]["seek_to"], 61_000);
        assert_eq!(body["options"]["player_options_override"]["repeating_context"], true);
    }

    #[test]
    fn a_single_song_is_its_own_context() {
        let command =
            Command::PlayContext { uri: "spotify:track:t".into(), track: None, shuffle: false };
        let body = player_command(&command, false).unwrap();
        assert_eq!(body["context"]["url"], "context://spotify:track:t");
        assert_eq!(body["options"]["skip_to"], json!({}));
    }

    #[test]
    fn only_the_forbidden_buttons_are_blocked() {
        let mut state = PlayerState::default();
        assert!(!is_blocked(&state, &Command::Previous));
        let rules = state.restrictions.mut_or_insert_default();
        rules.disallow_skipping_prev_reasons.push("dj".into());
        assert!(is_blocked(&state, &Command::Previous));
        assert!(!is_blocked(&state, &Command::Next) && !is_blocked(&state, &Command::Pause));
    }

    #[test]
    fn play_pause_follows_the_remote_state() {
        assert_eq!(player_command(&Command::PlayPause, true).unwrap()["endpoint"], "pause");
        assert_eq!(player_command(&Command::PlayPause, false).unwrap()["endpoint"], "resume");
    }

    #[test]
    fn position_runs_only_while_playing_and_stops_at_the_end() {
        let mut state = PlayerState {
            is_playing: true,
            is_paused: true,
            position_as_of_timestamp: 500,
            duration: 1000,
            ..Default::default()
        };
        assert_eq!(position_ms(&state), 500);
        state.is_paused = false;
        assert_eq!(position_ms(&state), 1000);
    }
}
