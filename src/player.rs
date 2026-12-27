use anyhow::{Result, anyhow};
use futures::StreamExt;
use http::{HeaderMap, Method};
use librespot_connect::{
    ConnectConfig, LoadContextOptions, LoadRequest, LoadRequestOptions, Options, PlayingTrack, Spirc,
};
use librespot_core::{
    SessionConfig, SpotifyUri, authentication::Credentials, cache::Cache, config::DeviceType,
    dealer::protocol::Message, session::Session,
};
use librespot_playback::{
    audio_backend,
    config::{AudioFormat, Bitrate, PlayerConfig},
    mixer::{self, MixerConfig},
    player::{Player, PlayerEventChannel},
};
use librespot_protocol::connect::{
    Capabilities, Cluster, ClusterUpdate, Device as ConnectDevice, DeviceInfo, MemberType, PutStateRequest,
};
use protobuf::{Message as _, MessageField};
use tokio::sync::mpsc;

use crate::{auth, config};

pub const DEVICE_NAME: &str = "Vitrine";
const AUDIO_CACHE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub active: bool,
}

pub struct Engine {
    spirc: Spirc,
    session: Session,
    /// Device lists we asked for go the same way as the reported ones.
    asked: mpsc::UnboundedSender<Cluster>,
}

pub struct Streams {
    pub player: PlayerEventChannel,
    pub clusters: mpsc::UnboundedReceiver<Cluster>,
}

fn cache() -> Result<Cache> {
    let audio = config::cache_dir().join("audio");
    Ok(Cache::new(Some(config::data_dir()), None, Some(audio), Some(AUDIO_CACHE_BYTES))?)
}

pub fn saved_login() -> Option<Credentials> {
    cache().ok()?.credentials()
}

pub fn has_saved_login() -> bool {
    saved_login().is_some()
}

/// Forgets the login on this computer.
pub fn forget_login() -> Result<()> {
    match std::fs::remove_file(config::data_dir().join("credentials.json")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

impl Engine {
    /// Uses the saved login if there is one, otherwise opens the browser.
    pub async fn start(volume: u16) -> Result<(Self, Streams)> {
        let session_config = SessionConfig::default();
        let cache = cache()?;
        let credentials = match cache.credentials() {
            Some(saved) => saved,
            None => {
                Credentials::with_access_token(auth::browser_login(&session_config.client_id).await?)
            }
        };
        let session = Session::new(session_config, Some(cache));

        let mixer = mixer::find(None).ok_or_else(|| anyhow!("No volume mixer available"))?;
        let mixer = mixer(MixerConfig::default())?;
        let backend = audio_backend::find(None).ok_or_else(|| anyhow!("No sound output available"))?;
        let player_config = PlayerConfig { bitrate: Bitrate::Bitrate320, ..Default::default() };
        let player = Player::new(player_config, session.clone(), mixer.get_soft_volume(), move || {
            backend(None, AudioFormat::default())
        });
        let player_events = player.get_player_event_channel();

        // Has to be registered before Spirc connects, or the first update is missed.
        let mut updates = session
            .dealer()
            .listen_for("hm://connect-state/v1/cluster", Message::from_raw::<ClusterUpdate>)?;
        let (cluster_sender, clusters) = mpsc::unbounded_channel();
        let asked = cluster_sender.clone();
        tokio::spawn(async move {
            while let Some(update) = updates.next().await {
                match update {
                    Ok(mut update) => {
                        if let Some(cluster) = update.cluster.take() && cluster_sender.send(cluster).is_err() {
                            break;
                        }
                    }
                    Err(e) => log::warn!("device update: {e}"),
                }
            }
        });

        let connect_config = ConnectConfig {
            name: DEVICE_NAME.into(),
            device_type: DeviceType::Computer,
            initial_volume: volume,
            emit_set_queue_events: true,
            ..Default::default()
        };
        let (spirc, task) =
            Spirc::new(connect_config, session.clone(), credentials, player, mixer).await?;
        tokio::spawn(task);
        Ok((Self { spirc, session, asked }, Streams { player: player_events, clusters }))
    }

    /// Asks for the devices. Spotify only reports changes, and a player back within seconds is none.
    pub async fn refresh_devices(&self) -> Result<()> {
        let connection = self.session.connection_id();
        // Empty until the session is fully up, the first list then arrives by itself.
        if connection.is_empty() {
            return Ok(());
        }
        // A hidden observer, the answer to signing it in is the whole list.
        let capabilities = Capabilities { hidden: true, needs_full_player_state: true, ..Default::default() };
        let info = DeviceInfo { capabilities: MessageField::some(capabilities), ..Default::default() };
        let request = PutStateRequest {
            member_type: MemberType::CONNECT_STATE.into(),
            device: MessageField::some(ConnectDevice {
                device_info: MessageField::some(info),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut headers = HeaderMap::new();
        headers.insert("x-spotify-connection-id", connection.parse()?);
        let path = format!("/connect-state/v1/devices/hobs_{}", self.session.device_id());
        let client = self.session.spclient();
        let answer = client.request_with_protobuf(&Method::PUT, &path, Some(headers), &request).await?;
        // Nobody listens any more while Vitrine quits.
        let _ = self.asked.send(Cluster::parse_from_bytes(&answer)?);
        Ok(())
    }

    pub fn session(&self) -> Session {
        self.session.clone()
    }

    pub fn is_alive(&self) -> bool {
        !self.session.is_invalid()
    }

    pub fn play_context(&self, uri: String, track: Option<String>, shuffle: bool) -> Result<()> {
        let options = load_options(track.map(PlayingTrack::Uri), shuffle);
        self.load(LoadRequest::from_context_uri(uri, options))
    }

    fn load(&self, request: LoadRequest) -> Result<()> {
        self.spirc.activate()?;
        Ok(self.spirc.load(request)?)
    }

    pub fn play(&self) -> Result<()> {
        Ok(self.spirc.play()?)
    }

    pub fn pause(&self) -> Result<()> {
        Ok(self.spirc.pause()?)
    }

    pub fn play_pause(&self) -> Result<()> {
        Ok(self.spirc.play_pause()?)
    }

    pub fn next(&self) -> Result<()> {
        Ok(self.spirc.next()?)
    }

    pub fn previous(&self) -> Result<()> {
        Ok(self.spirc.prev()?)
    }

    pub fn seek(&self, position_ms: u32) -> Result<()> {
        Ok(self.spirc.set_position_ms(position_ms)?)
    }

    pub fn set_volume(&self, volume: u16) -> Result<()> {
        Ok(self.spirc.set_volume(volume)?)
    }

    pub fn shuffle(&self, on: bool) -> Result<()> {
        Ok(self.spirc.shuffle(on)?)
    }

    pub fn repeat(&self, context: bool, track: bool) -> Result<()> {
        self.spirc.repeat(context)?;
        Ok(self.spirc.repeat_track(track)?)
    }

    pub fn enqueue(&self, uri: &str) -> Result<()> {
        Ok(self.spirc.add_to_queue(SpotifyUri::from_uri(uri)?)?)
    }

    pub async fn move_to(&self, device_id: &str) -> Result<()> {
        if device_id == self.session.device_id() {
            return Ok(self.spirc.transfer(None)?);
        }
        // Naming the target twice moves playback from whichever device is active.
        self.session.spclient().transfer(device_id, device_id, None).await?;
        Ok(())
    }

    /// Stops playing here, so another device can take over.
    pub fn release(&self) -> Result<()> {
        Ok(self.spirc.disconnect(true)?)
    }

    pub fn shutdown(&self) {
        if let Err(e) = self.spirc.shutdown() {
            log::warn!("player shutdown: {e}");
        }
    }
}

fn load_options(playing_track: Option<PlayingTrack>, shuffle: bool) -> LoadRequestOptions {
    LoadRequestOptions {
        start_playing: true,
        context_options: Some(LoadContextOptions::Options(Options { shuffle, ..Default::default() })),
        playing_track,
        ..Default::default()
    }
}
