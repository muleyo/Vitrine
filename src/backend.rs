use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering},
};
use std::time::Duration;

use anyhow::{Result, anyhow};
use futures::channel::mpsc as ui_channel;
use librespot_core::{error::ErrorKind, session::Session};
use librespot_metadata::audio::UniqueFields;
use librespot_playback::player::PlayerEvent;
use librespot_protocol::{connect::Cluster, player::PlayerState};
use tokio::sync::{Mutex, RwLock, mpsc, watch};

use crate::{
    setup::{self, Missing},
    last::Last,
    search::{Filter, Found, Kind, Profile, Show},
    home::{Card, Entry, Facet, Home},
    library::{Album, Artist, ArtistPage, Library, PAGE, Playlist, Saved, Track, pick_image},
    player::{self, Device, Engine, Streams},
    remote::{self, Remote},
    soloist::{self, Heard, Quality, Soloist, Tuning},
    update::{self, Install, Release},
};

const QUEUE_SHOWN: usize = 50;
const NOT_ALLOWED: &str = "Spotify doesn't allow that for what is playing";
/// Seconds to wait before asking for a refused song again.
const RETRY_PAUSES: [u64; 2] = [5, 20];
const SOLOIST_TIMEOUT: Duration = Duration::from_secs(20);
/// It normally takes one second.
const SOLOIST_LISTED: Duration = Duration::from_secs(4);
/// Spotify needs a moment until a change shows up in the library.
const LIBRARY_LAG: Duration = Duration::from_secs(2);
const NEWS_LAG: Duration = Duration::from_millis(700);
const RENEW_EVERY: Duration = Duration::from_secs(12 * 60 * 60);
const LOOK_FOR_UPDATES_EVERY: Duration = Duration::from_secs(12 * 60 * 60);
const SOLOIST_RETRY: Duration = Duration::from_millis(400);

pub const DJ: &str = "spotify:playlist:37i9dQZF1EYkqdzj48dyYq";

/// What the content area shows.
#[derive(Clone, Debug)]
pub enum Source {
    Home(Facet),
    /// One row of the home page, in full.
    Section { uri: String, title: String },
    Liked,
    Playlist(Playlist),
    Album(Album),
    Artist(Artist),
    Search { text: String, filter: Filter },
    Show(Show),
    Profile(Profile),
    Settings,
}

impl Source {
    pub fn key(&self) -> String {
        match self {
            Self::Home(facet) => format!("home:{facet:?}"),
            Self::Section { uri, .. } => uri.clone(),
            Self::Liked => "liked".into(),
            Self::Playlist(p) => p.uri.clone(),
            Self::Album(a) => a.uri.clone(),
            Self::Artist(a) => a.uri.clone(),
            Self::Search { text, filter } => format!("search:{filter:?}:{text}"),
            Self::Show(s) => s.uri.clone(),
            Self::Profile(p) => p.uri.clone(),
            Self::Settings => "settings".into(),
        }
    }

    pub fn title(&self) -> String {
        match self {
            Self::Home(_) => "Home".into(),
            Self::Section { title, .. } => title.clone(),
            Self::Liked => "Liked songs".into(),
            Self::Playlist(p) => p.name.clone(),
            Self::Album(a) => a.name.clone(),
            Self::Artist(a) => a.name.clone(),
            Self::Search { text, .. } => format!("Results for “{text}”"),
            Self::Show(s) => s.name.clone(),
            Self::Profile(p) => p.name.clone(),
            Self::Settings => "Settings".into(),
        }
    }
}

/// Sound settings needed before the first song.
#[derive(Clone, Debug)]
pub struct Sound {
    pub volume: u16,
    pub quality: Quality,
    pub tuning: Tuning,
}

#[derive(Clone, Debug)]
pub enum Command {
    Connect(Sound),
    /// Goes on with the setup, with a key once it was asked for.
    SetUpSoloist { key: Option<String> },
    /// Kept by Spotify for this device.
    Quality(Quality),
    Tuning(Tuning),
    Crossfade(soloist::Crossfade),
    SignOut,
    Open(Source),
    FindMore { key: String, text: String, kind: Kind, offset: usize, limit: usize },
    More { key: String, uris: Vec<String> },
    PlayContext { uri: String, track: Option<String>, shuffle: bool },
    /// Goes on where the last run ended.
    Resume(Last),
    Play,
    Pause,
    PlayPause,
    Next,
    Previous,
    Seek(u32),
    Volume(u16),
    /// From the desktop, the window takes it over and sets it.
    #[cfg_attr(windows, allow(dead_code))]
    AskVolume(u16),
    Shuffle(bool),
    Repeat { context: bool, track: bool },
    Enqueue(Track),
    MoveTo(String),
    SetSaved { uri: String, saved: bool },
    AddToPlaylist { playlist: Playlist, uri: String },
    RemoveFromPlaylist { playlist: Playlist, uri: String },
    /// `first` is a song to put in right away.
    CreatePlaylist { name: String, first: Option<String> },
    RenamePlaylist { playlist: Playlist, name: String },
    KeepPlaylist { playlist: Playlist, kept: bool },
    /// Whether to look for updates every now and then.
    WatchUpdates(bool),
    LookForUpdate,
    InstallUpdate(Release),
    Shutdown,
}

#[derive(Debug)]
pub enum Content {
    /// `uris` is the whole list, `tracks` the part already looked up.
    Tracks { context: Option<String>, uris: Vec<String>, tracks: Vec<Track> },
    Home(Home),
    Cards(Vec<Card>),
    Artist(ArtistPage),
    Search(Found),
    Playlists(Vec<Playlist>),
    /// DJ picks songs as it goes, so its page shows what is coming up.
    Live,
}

/// Where the setup of the sound stands.
#[derive(Clone, Debug, PartialEq)]
pub enum SetupStep {
    Installing,
    NeedsKey,
    Pairing,
    Failed { step: usize, message: String },
}

/// What is known about a newer version.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum UpdateState {
    #[default]
    Unknown,
    Looking,
    Newest,
    Found(Release),
    Fetching(Release, u8),
    /// Waits for Vitrine to quit.
    Ready,
    Failed(Option<Release>, String),
}

#[derive(Debug)]
pub enum Event {
    /// `None` once everything is ready.
    Setup(Option<SetupStep>),
    /// `liked` is the uri of the liked songs.
    Ready { playlists: Vec<Playlist>, saved: Saved, liked: String },
    /// The same playlists again, with names and covers filled in.
    Playlists(Vec<Playlist>),
    /// Everything in the library, in the order of the sidebar.
    Library(Vec<Entry>),
    ConnectFailed(String),
    SignedOut,
    Content { key: String, content: Content },
    /// `uris` is the part of the list these tracks belong to.
    Appended { key: String, uris: Vec<String>, tracks: Vec<Track> },
    FoundMore { key: String, kind: Kind, found: Found },
    Failed { key: String, message: String },
    Queue(Vec<Track>),
    Devices(Vec<Device>),
    Saved { uri: String, saved: bool },
    Notice(String),
    TrackChanged { uri: String, name: String, byline: String, cover: Option<String>, duration_ms: u32 },
    Playing(u32),
    Paused(u32),
    /// The whole song and the page it is played from, a moment after `TrackChanged`.
    Origin { track: Track, from: Option<Source> },
    /// The next position is the real one, however far away.
    SeekRefused,
    Stopped,
    Volume(u16),
    /// The desktop's media controls want another volume.
    AskVolume(u16),
    Crossfade(soloist::Crossfade),
    Shuffle(bool),
    Repeat { context: bool, track: bool },
    /// What Soloist reports for the current song, empty when unknown.
    PlayingQuality(String),
    Update(UpdateState),
}

pub type Commands = mpsc::UnboundedSender<Command>;
pub type Events = ui_channel::UnboundedReceiver<Event>;

struct Backend {
    library: RwLock<Option<Library>>,
    engine: Mutex<Option<Engine>>,
    volume: AtomicU16,
    /// Volume for Soloist here, and for a device elsewhere.
    local_volume: watch::Sender<u16>,
    remote_volume: watch::Sender<u16>,
    cluster: watch::Sender<Option<Cluster>>,
    soloist: Mutex<Soloist>,
    sound: Mutex<Option<Sound>>,
    tuning_wanted: watch::Sender<Tuning>,
    crossfade_wanted: watch::Sender<Option<soloist::Crossfade>>,
    updates_wanted: watch::Sender<bool>,
    /// Set while Soloist restarts for a change of the sound, the window need not see that.
    retuning: AtomicBool,
    /// Set while a refused song is being stopped.
    stopping: AtomicBool,
    refusals: AtomicUsize,
    /// Counts what the user asked to play, so an old retry can tell it is outdated.
    request: AtomicUsize,
    last_play: Mutex<Option<Command>>,
    /// What plays now, written down for the next start.
    last: Mutex<Option<Last>>,
    /// From the last run, until something plays.
    asleep: Mutex<Option<Last>>,
    events: ui_channel::UnboundedSender<Event>,
}

pub fn spawn(runtime: &tokio::runtime::Handle) -> (Commands, Events) {
    let (commands, mut inbox) = mpsc::unbounded_channel::<Command>();
    let (events, outbox) = ui_channel::unbounded();
    let asleep = Last::load().filter(|_| player::has_saved_login());
    let backend = Arc::new(Backend {
        library: RwLock::new(None),
        engine: Mutex::new(None),
        volume: AtomicU16::new(u16::MAX / 2),
        local_volume: watch::Sender::new(0),
        remote_volume: watch::Sender::new(0),
        cluster: watch::Sender::new(None),
        soloist: Mutex::default(),
        sound: Mutex::default(),
        tuning_wanted: watch::Sender::new(Default::default()),
        crossfade_wanted: watch::Sender::new(None),
        updates_wanted: watch::Sender::new(false),
        retuning: AtomicBool::new(false),
        stopping: AtomicBool::new(false),
        refusals: AtomicUsize::new(0),
        request: AtomicUsize::new(0),
        last_play: Mutex::new(None),
        last: Mutex::new(None),
        asleep: Mutex::new(asleep),
        events,
    });
    if let Ok(asleep) = backend.asleep.try_lock()
        && let Some(last) = asleep.as_ref()
    {
        backend.emit(Event::TrackChanged {
            uri: last.uri.clone(),
            name: last.name.clone(),
            byline: last.byline.clone(),
            cover: last.cover.clone(),
            duration_ms: last.duration_ms,
        });
        backend.emit(Event::Paused(last.position_ms));
        backend.emit(Event::Shuffle(last.shuffle));
        backend.emit(Event::Repeat { context: last.repeat, track: last.repeat_track });
    }
    let watcher = backend.clone();
    runtime.spawn(soloist::link(backend.local_volume.subscribe(), move |heard| {
        let event = match heard {
            Heard::Quality(label) => Event::PlayingQuality(label),
            Heard::Volume(percent) => {
                let level = soloist::level(percent);
                watcher.volume.store(level, Ordering::Relaxed);
                Event::Volume(level)
            }
        };
        watcher.events.unbounded_send(event).is_ok()
    }));
    let renewed = backend.clone();
    runtime.spawn(async move {
        loop {
            // Vitrine can sit in the tray for weeks, so once at the start is not enough.
            if Soloist::is_set_up() && let Err(e) = setup::renew().await {
                log::warn!("renewing soloist: {e:#}");
            }
            if renewed.events.is_closed() {
                return;
            }
            tokio::time::sleep(RENEW_EVERY).await;
        }
    });
    let looking = backend.clone();
    runtime.spawn(async move {
        let mut wanted = looking.updates_wanted.subscribe();
        while wanted.wait_for(|on| *on).await.is_ok() {
            match looking.look_for_update().await {
                Ok(state) => looking.emit(Event::Update(state)),
                // Nobody asked, so nobody needs to hear about it.
                Err(e) => log::warn!("looking for updates: {e:#}"),
            }
            let _ = tokio::time::timeout(LOOK_FOR_UPDATES_EVERY, wanted.changed()).await;
        }
    });
    let faded = backend.clone();
    runtime.spawn(async move {
        let mut wanted = faded.crossfade_wanted.subscribe();
        while wanted.changed().await.is_ok() {
            // Every save goes to Spotify, so a dragged slider settles first.
            tokio::time::sleep(Duration::from_millis(400)).await;
            let Some(crossfade) = *wanted.borrow_and_update() else { continue };
            let stored = match faded.session().await {
                Ok(session) => crossfade.store(&session).await,
                Err(e) => Err(e),
            };
            if let Err(e) = stored {
                faded.emit(Event::Notice(e.to_string()));
            }
        }
    });
    let tuned = backend.clone();
    runtime.spawn(async move {
        let mut wanted = tuned.tuning_wanted.subscribe();
        // Whatever is chosen during a restart is taken together for the next one.
        while wanted.changed().await.is_ok() {
            let mut soloist = tuned.soloist.lock().await;
            let tuning = *wanted.borrow_and_update();
            if !soloist.is_out_of_tune(&tuning) {
                continue;
            }
            tuned.retuning.store(true, Ordering::Relaxed);
            let retuned = soloist.retune(&tuning, tuned.volume.load(Ordering::Relaxed)).await;
            drop(soloist);
            // What Spotify tells about the restart comes a little late.
            tokio::time::sleep(NEWS_LAG).await;
            tuned.retuning.store(false, Ordering::Relaxed);
            if let Some(engine) = tuned.engine.lock().await.as_ref()
                && let Err(e) = engine.refresh_devices().await
            {
                log::warn!("asking for devices: {e:#}");
            }
            if let Err(e) = retuned {
                tuned.emit(Event::Notice(e.to_string()));
            }
        }
    });
    let far = backend.clone();
    runtime.spawn(async move {
        let mut volume = far.remote_volume.subscribe();
        // Values set while one is being sent are skipped, except the last.
        while volume.changed().await.is_ok() {
            let level = *volume.borrow_and_update();
            if let Err(e) = far.playback(Command::Volume(level)).await {
                far.emit(Event::Notice(e.to_string()));
            }
        }
    });
    runtime.spawn(async move {
        while let Some(command) = inbox.recv().await {
            if let Command::Volume(level) = command {
                backend.set_volume(level).await;
                continue;
            }
            if let Command::AskVolume(level) = command {
                backend.emit(Event::AskVolume(level));
                continue;
            }
            if let Command::Crossfade(crossfade) = command {
                backend.crossfade_wanted.send_replace(Some(crossfade));
                continue;
            }
            if let Command::WatchUpdates(on) = command {
                backend.updates_wanted.send_replace(on);
                continue;
            }
            if let Command::Tuning(tuning) = command {
                backend.tuning_wanted.send_replace(tuning);
                continue;
            }
            // Playback stays in order, lookups may overlap.
            if command.is_playback() {
                let seeking = matches!(command, Command::Seek(_));
                if let Err(e) = backend.playback(command).await {
                    backend.emit(Event::Notice(explain(&e)));
                    if seeking {
                        backend.undo_seek();
                    }
                }
            } else {
                let backend = backend.clone();
                tokio::spawn(async move { backend.request(command).await });
            }
        }
    });
    (commands, outbox)
}

impl Command {
    /// Everything else is a lookup. One missing here is answered with an error, not dropped.
    fn is_playback(&self) -> bool {
        matches!(
            self,
            Self::PlayContext { .. }
                | Self::Resume(_)
                | Self::Play
                | Self::Pause
                | Self::PlayPause
                | Self::Next
                | Self::Previous
                | Self::Seek(_)
                | Self::Volume(_)
                | Self::Shuffle(_)
                | Self::Repeat { .. }
                | Self::Enqueue(_)
                | Self::MoveTo(_)
                | Self::SignOut
                | Self::Shutdown
        )
    }
}

impl Backend {
    fn emit(&self, event: Event) {
        // Fails only when the window is already gone.
        let _ = self.events.unbounded_send(event);
    }

    /// Never waits for the network, so the slider stays immediate.
    async fn set_volume(&self, level: u16) {
        self.volume.store(level, Ordering::Relaxed);
        let here = Soloist::is_set_up()
            && self.cluster.borrow().as_ref().is_none_or(|c| {
                c.active_device_id.is_empty() || soloist::device_in(c).as_ref() == Some(&c.active_device_id)
            });
        if here { &self.local_volume } else { &self.remote_volume }.send_replace(level);
    }

    async fn library(&self) -> Result<Library> {
        self.library.read().await.clone().ok_or_else(|| anyhow!("Not signed in"))
    }

    async fn start_engine(self: &Arc<Self>) -> Result<Engine> {
        let (engine, streams) = Engine::start(self.volume.load(Ordering::Relaxed)).await?;
        let library = Library::new(engine.session());
        *self.library.write().await = Some(library.clone());
        tokio::spawn(self.clone().forward(streams, library, engine.session().device_id().to_owned()));
        Ok(engine)
    }

    async fn start_soloist(&self, volume: u16) -> Result<()> {
        let tuning = *self.tuning_wanted.borrow();
        let started = self.soloist.lock().await.ensure_running(volume, &tuning);
        match started {
            Err(e) if e.is::<soloist::Expired>() => {
                self.emit(Event::Notice("Getting the current Soloist".into()));
                setup::install(true).await?;
                self.soloist.lock().await.ensure_running(volume, &tuning)
            }
            other => other,
        }
    }

    /// Does every step that needs nobody, and stops to ask for the key.
    async fn set_up_soloist(self: &Arc<Self>, mut key: Option<String>) {
        // One at a time, a second click must not start another download.
        let Ok(session) = self.session().await else { return };
        let Ok(mut soloist) = self.soloist.try_lock() else { return };
        soloist.stop();
        let failed = |step, e: anyhow::Error| Event::Setup(Some(SetupStep::Failed { step, message: e.to_string() }));
        let mut paired = false;
        // A key typed in again replaces one that did not work.
        if soloist::is_installed() && let Some(key) = key.take() && let Err(e) = setup::save_key(&key) {
            return self.emit(failed(1, e));
        }
        loop {
            match setup::missing() {
                Some(Missing::Program) => {
                    self.emit(Event::Setup(Some(SetupStep::Installing)));
                    if let Err(e) = setup::install(true).await {
                        return self.emit(failed(0, e));
                    }
                }
                Some(Missing::Key) => return self.emit(Event::Setup(Some(SetupStep::NeedsKey))),
                Some(Missing::Pairing) if !paired => {
                    self.emit(Event::Setup(Some(SetupStep::Pairing)));
                    if let Err(e) = setup::pair(&session).await {
                        return self.emit(failed(2, e));
                    }
                    paired = true;
                }
                Some(Missing::Pairing) => {
                    return self.emit(failed(2, anyhow!("Soloist did not keep the login")));
                }
                None => break,
            }
        }
        drop(soloist);
        self.emit(Event::Setup(None));
        self.use_soloist();
    }

    /// Starts the player and gives it the chosen sound settings.
    fn use_soloist(self: &Arc<Self>) {
        let backend = self.clone();
        tokio::spawn(async move {
            let Some(Sound { volume, quality, .. }) = backend.sound.lock().await.clone() else { return };
            let started = backend.start_soloist(volume).await;
            let stored = backend.store_quality(quality).await;
            for problem in [started, stored].into_iter().filter_map(Result::err) {
                backend.emit(Event::Notice(problem.to_string()));
            }
        });
    }

    async fn session(&self) -> Result<Session> {
        let slot = self.engine.lock().await;
        Ok(slot.as_ref().ok_or_else(|| anyhow!("Not signed in"))?.session())
    }

    async fn store_quality(&self, quality: Quality) -> Result<()> {
        let device = self.soloist_device().await?;
        let session = self.session().await?;
        soloist::store_quality(&session, &device, quality).await
    }

    async fn connect(self: &Arc<Self>, sound: Sound) -> Result<()> {
        self.volume.store(sound.volume, Ordering::Relaxed);
        self.tuning_wanted.send_replace(sound.tuning);
        *self.sound.lock().await = Some(sound);
        let engine = self.start_engine().await?;
        *self.engine.lock().await = Some(engine);
        let backend = self.clone();
        tokio::spawn(async move {
            let Ok(session) = backend.session().await else { return };
            match soloist::Crossfade::load(&session).await {
                Ok(Some(crossfade)) => backend.emit(Event::Crossfade(crossfade)),
                Ok(None) => {}
                Err(e) => log::warn!("crossfade: {e:#}"),
            }
        });
        // Started after the session, so its arrival is announced to us.
        let ready = Soloist::is_set_up();
        if ready {
            self.use_soloist();
        }
        let library = self.library().await?;
        let (backend, known) = (self.clone(), library.clone());
        tokio::spawn(async move {
            // The song from the last run came from a file that only has its name.
            if let Some(last) = backend.asleep.lock().await.clone() {
                backend.show_origin(&known, &last.uri, &last.context, &mut Shown::default()).await;
            }
        });
        let (playlists, saved) = futures::try_join!(library.playlists(), library.saved())?;
        self.emit(Event::Ready { playlists: playlists.clone(), saved, liked: library.liked_uri() });
        self.shelve(&library, Duration::ZERO);
        if !ready {
            let backend = self.clone();
            tokio::spawn(async move { backend.set_up_soloist(None).await });
        }
        self.emit(Event::Playlists(library.complete_playlists(playlists).await));
        Ok(())
    }

    /// The bar is already at the new place, this takes it back to the real one.
    fn undo_seek(&self) {
        self.emit(Event::SeekRefused);
        if let Some(cluster) = self.cluster.borrow().as_ref() {
            self.emit(place_in(&cluster.player_state));
        }
    }

    /// While only the last run's song is shown, the buttons act on that.
    async fn wake(&self, command: Command) -> Option<Command> {
        let mut asleep = self.asleep.lock().await;
        let Some(last) = asleep.as_mut() else { return Some(command) };
        match command {
            // Nothing is loaded yet, so there is nothing to skip from either.
            Command::Play | Command::PlayPause | Command::Next => {
                return Some(Command::Resume(last.clone()));
            }
            Command::Previous => return Some(Command::Resume(Last { position_ms: 0, ..last.clone() })),
            Command::Seek(ms) => {
                last.position_ms = ms;
                self.emit(Event::Paused(ms));
            }
            Command::Shuffle(on) => {
                last.shuffle = on;
                self.emit(Event::Shuffle(on));
            }
            Command::Repeat { context, track } => {
                (last.repeat, last.repeat_track) = (context, track);
                self.emit(Event::Repeat { context, track });
            }
            other => return Some(other),
        }
        None
    }

    /// Writes down the exact position before everything stops.
    async fn save_last(&self) {
        let Some(mut last) = self.last.lock().await.clone() else { return };
        if let Some(cluster) = self.cluster.borrow().as_ref()
            && remote::song_uri(&cluster.player_state) == last.uri
        {
            last.position_ms = remote::position_ms(&cluster.player_state);
        }
        if let Err(e) = last.save() {
            log::warn!("remembering the song: {e:#}");
        }
    }

    async fn playback(self: &Arc<Self>, command: Command) -> Result<()> {
        if matches!(command, Command::Shutdown) {
            self.save_last().await;
        }
        let Some(command) = self.wake(command).await else { return Ok(()) };
        let restarts = matches!(command, Command::Previous)
            && self.cluster.borrow().as_ref().is_some_and(|c| remote::restarts(&c.player_state));
        let command = if restarts { Command::Seek(0) } else { command };
        let mut slot = self.engine.lock().await;
        if matches!(command, Command::Shutdown | Command::SignOut) {
            if let Some(engine) = slot.take() {
                engine.shutdown();
            }
            self.soloist.lock().await.stop();
            if matches!(command, Command::SignOut) {
                player::forget_login()?;
                Last::forget();
                *self.last.lock().await = None;
                *self.asleep.lock().await = None;
                *self.library.write().await = None;
                self.emit(Event::SignedOut);
            }
            return Ok(());
        }
        // Suspend and network loss end the session, the saved login brings it back.
        if !slot.as_ref().is_some_and(Engine::is_alive) {
            if !player::has_saved_login() {
                return Err(anyhow!("Not signed in"));
            }
            *slot = Some(self.start_engine().await?);
        }
        let Some(engine) = slot.as_ref() else { return Ok(()) };
        let session = engine.session();
        if matches!(command, Command::PlayContext { .. } | Command::Resume(_)) {
            *self.last_play.lock().await = Some(command.clone());
            self.request.fetch_add(1, Ordering::Relaxed);
            self.refusals.store(0, Ordering::Relaxed);
            self.stopping.store(false, Ordering::Relaxed);
        }
        if let Command::MoveTo(device) = &command {
            return engine.move_to(device).await;
        }
        let elsewhere = self.cluster.borrow().as_ref().and_then(|c| remote::active_elsewhere(c, session.device_id()));
        if let Some(device) = elsewhere {
            return self.play_remotely(&session, device, &command).await;
        }
        if Soloist::is_set_up() {
            // Waiting for Soloist must not hold up the engine.
            drop(slot);
            let device = self.soloist_device().await?;
            return self.play_remotely(&session, device, &command).await;
        }
        match command {
            Command::PlayContext { .. } | Command::Resume(_) => start_list(engine, command),
            Command::Play => engine.play(),
            Command::Pause => engine.pause(),
            Command::PlayPause => engine.play_pause(),
            Command::Next => engine.next(),
            Command::Previous => engine.previous(),
            Command::Seek(ms) => engine.seek(ms),
            Command::Volume(volume) => {
                self.volume.store(volume, Ordering::Relaxed);
                engine.set_volume(volume)
            }
            Command::Shuffle(on) => engine.shuffle(on),
            Command::Repeat { context, track } => engine.repeat(context, track),
            Command::Enqueue(track) => {
                engine.enqueue(&track.uri)?;
                self.emit(Event::Notice(format!("Added {} to the queue", track.name)));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    async fn request(self: &Arc<Self>, command: Command) {
        let event = match command {
            Command::Connect(sound) => match self.connect(sound).await {
                Ok(()) => return,
                Err(e) => Event::ConnectFailed(e.to_string()),
            },
            Command::SetUpSoloist { key } => return self.set_up_soloist(key).await,
            Command::Quality(quality) => match self.store_quality(quality).await {
                Ok(()) => return,
                Err(e) => Event::Notice(e.to_string()),
            },
            Command::LookForUpdate => {
                self.emit(Event::Update(UpdateState::Looking));
                let found = self.look_for_update().await;
                Event::Update(found.unwrap_or_else(|e| UpdateState::Failed(None, e.to_string())))
            }
            Command::InstallUpdate(release) => {
                let report = |percent| self.emit(Event::Update(UpdateState::Fetching(release.clone(), percent)));
                report(0);
                Event::Update(match update::install(&release, report).await {
                    Ok(()) => UpdateState::Ready,
                    Err(e) => UpdateState::Failed(Some(release), e.to_string()),
                })
            }
            Command::Open(source) => {
                let key = source.key();
                match self.open(source).await {
                    Ok(content) => Event::Content { key, content },
                    Err(e) => Event::Failed { key, message: e.to_string() },
                }
            }
            Command::FindMore { key, text, kind, offset, limit } => {
                let found = self.find_more(&text, kind, offset, limit).await.unwrap_or_else(|e| {
                    self.emit(Event::Notice(e.to_string()));
                    Found::default()
                });
                Event::FoundMore { key, kind, found }
            }
            Command::More { key, uris } => match self.more(&uris).await {
                Ok(tracks) => Event::Appended { key, uris, tracks },
                Err(e) => Event::Failed { key, message: e.to_string() },
            },
            other => self.edit(other).await.unwrap_or_else(|e| Event::Notice(e.to_string())),
        };
        self.emit(event);
    }

    async fn look_for_update(&self) -> Result<UpdateState> {
        let Some(install) = Install::of_this_app() else { return Ok(UpdateState::Unknown) };
        Ok(update::find(install).await?.map_or(UpdateState::Newest, UpdateState::Found))
    }

    async fn find_more(&self, text: &str, kind: Kind, offset: usize, limit: usize) -> Result<Found> {
        let library = self.library().await?;
        let mut tries = 0;
        loop {
            match library.find_more(text, kind, offset, limit).await {
                // One hiccup must not end the results early.
                Err(e) if tries < 3 => {
                    log::warn!("more results: {e:#}");
                    tries += 1;
                    tokio::time::sleep(Duration::from_secs(tries)).await;
                }
                answer => return answer,
            }
        }
    }

    async fn more(&self, uris: &[String]) -> Result<Vec<Track>> {
        self.library().await?.tracks(uris).await
    }

    async fn open(&self, source: Source) -> Result<Content> {
        let library = self.library().await?;
        let (context, uris) = match source {
            Source::Home(facet) => {
                // Without an answer the page still has the own playlists to show.
                let home = library.home(facet).await;
                return Ok(Content::Home(home.unwrap_or_else(|e| {
                    log::warn!("home: {e:#}");
                    Home::default()
                })));
            }
            Source::Section { uri, .. } => return Ok(Content::Cards(library.section(&uri).await?)),
            Source::Artist(a) => return Ok(Content::Artist(library.artist(&a.uri).await?)),
            Source::Search { text, filter } => return Ok(Content::Search(library.find(&text, filter).await?)),
            Source::Profile(p) => return Ok(Content::Playlists(library.profile_playlists(&p.uri).await?)),
            Source::Show(s) => (s.uri.clone(), library.show_uris(&s.uri).await?),
            Source::Settings => return Err(anyhow!("Settings are not on the server")),
            Source::Liked => (library.liked_uri(), library.saved().await?.tracks),
            Source::Playlist(p) if p.uri == DJ => return Ok(Content::Live),
            Source::Playlist(p) => (p.uri.clone(), library.playlist_uris(&p.uri).await?),
            Source::Album(a) => (a.uri.clone(), library.album_uris(&a.uri).await?),
        };
        let tracks = library.tracks(&uris[..uris.len().min(PAGE)]).await?;
        Ok(Content::Tracks { context: Some(context), uris, tracks })
    }

    async fn refresh_playlists(&self, library: &Library) -> Result<()> {
        let playlists = library.playlists().await?;
        self.emit(Event::Playlists(library.complete_playlists(playlists).await));
        self.shelve(library, LIBRARY_LAG);
        Ok(())
    }

    /// Looks the library up again, in the background.
    fn shelve(&self, library: &Library, after: Duration) {
        let (library, events) = (library.clone(), self.events.clone());
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            match library.shelved().await {
                Ok(entries) => drop(events.unbounded_send(Event::Library(entries))),
                Err(e) => log::warn!("library: {e:#}"),
            }
        });
    }

    async fn edit(&self, command: Command) -> Result<Event> {
        let library = self.library().await?;
        Ok(match command {
            Command::SetSaved { uri, saved } => {
                library.set_saved(&uri, saved).await?;
                if !uri.starts_with("spotify:track:") {
                    self.shelve(&library, LIBRARY_LAG);
                }
                Event::Saved { uri, saved }
            }
            Command::AddToPlaylist { playlist, uri } => {
                library.add_to_playlist(&playlist.uri, &uri).await?;
                Event::Notice(format!("Added to {}", playlist.name))
            }
            Command::RemoveFromPlaylist { playlist, uri } => {
                library.remove_from_playlist(&playlist.uri, &uri).await?;
                Event::Notice(format!("Removed from {}", playlist.name))
            }
            Command::CreatePlaylist { name, first } => {
                let uri = library.create_playlist(&name).await?;
                if let Some(track) = first {
                    library.add_to_playlist(&uri, &track).await?;
                }
                let mut playlists = library.playlists().await?;
                // The list lags a moment behind, the new playlist should not.
                if !playlists.iter().any(|p| p.uri == uri) {
                    let owner = library.username();
                    let name = name.clone();
                    playlists.insert(0, Playlist { uri, name, owner, cover: None, editable: true });
                }
                self.emit(Event::Playlists(library.complete_playlists(playlists).await));
                self.shelve(&library, LIBRARY_LAG);
                Event::Notice(format!("Created {name}"))
            }
            Command::RenamePlaylist { playlist, name } => {
                library.rename_playlist(&playlist.uri, &name).await?;
                self.refresh_playlists(&library).await?;
                Event::Notice(format!("Renamed to {name}"))
            }
            Command::KeepPlaylist { playlist, kept } => {
                library.set_in_library(&playlist.uri, kept).await?;
                self.refresh_playlists(&library).await?;
                let what = if kept { "Added" } else { "Removed" };
                Event::Notice(format!("{what} {}", playlist.name))
            }
            other => return Err(anyhow!("unexpected command {other:?}")),
        })
    }
}

impl Backend {
    async fn soloist_device(&self) -> Result<String> {
        let volume = self.volume.load(Ordering::Relaxed);
        let mut clusters = self.cluster.subscribe();
        let mut deadline = tokio::time::Instant::now() + SOLOIST_TIMEOUT;
        let mut started = tokio::time::Instant::now();
        let mut paired = false;
        loop {
            // Checked again each round, it ends at once while an old one is still closing.
            self.start_soloist(volume).await?;
            let ready = clusters.wait_for(|c| c.as_ref().is_some_and(|c| soloist::device_in(c).is_some()));
            if let Ok(cluster) = tokio::time::timeout(SOLOIST_RETRY, ready).await {
                let device = cluster?.as_ref().and_then(soloist::device_in);
                return device.ok_or_else(|| anyhow!("Soloist went away"));
            }
            if let Some(engine) = self.engine.lock().await.as_ref()
                && let Err(e) = engine.refresh_devices().await
            {
                log::warn!("asking for devices: {e:#}");
            }
            // Taken before the lock, signing out needs both the other way round.
            let session = self.session().await?;
            let mut soloist = self.soloist.lock().await;
            if !paired && soloist.waits_for_login() {
                soloist.stop();
                setup::pair(&session).await?;
                paired = true;
                started = tokio::time::Instant::now();
                deadline = started + SOLOIST_TIMEOUT;
                continue;
            }
            drop(soloist);
            // The goodbye of the previous one can arrive late and take the new one off the list.
            if started.elapsed() >= SOLOIST_LISTED {
                self.soloist.lock().await.stop();
                started = tokio::time::Instant::now();
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(match self.soloist.lock().await.complaint() {
                    Some(reason) => anyhow!("Soloist could not start: {reason}"),
                    None => anyhow!("Spotify does not list Soloist yet, check the connection or pair it again"),
                });
            }
        }
    }

    async fn play_remotely(&self, session: &Session, device: String, command: &Command) -> Result<()> {
        let (playing, blocked) = match self.cluster.borrow().as_ref() {
            Some(c) => {
                let state = &c.player_state;
                (state.is_playing && !state.is_paused, remote::is_blocked(state, command))
            }
            None => (false, false),
        };
        if blocked {
            return Err(anyhow!(NOT_ALLOWED));
        }
        Remote { session, device }.send(command, playing).await?;
        if let Command::Enqueue(track) = command {
            self.emit(Event::Notice(format!("Added {} to the queue", track.name)));
        }
        Ok(())
    }

    /// Stops after a refused song and asks again later, instead of running through the list.
    async fn retry_refused(&self) -> Result<()> {
        let request = self.request.load(Ordering::Relaxed);
        self.with_engine(Engine::release).await?;
        let attempt = self.refusals.fetch_add(1, Ordering::Relaxed);
        let Some(pause) = RETRY_PAUSES.get(attempt) else {
            self.emit(Event::Stopped);
            self.emit(Event::Notice("Spotify won't let Vitrine play right now, try again later".into()));
            return Ok(());
        };
        self.emit(Event::Notice(format!("Spotify refused this song, trying again in {pause} s")));
        tokio::time::sleep(Duration::from_secs(*pause)).await;
        // The user picked something else in the meantime.
        if self.request.load(Ordering::Relaxed) != request {
            return Ok(());
        }
        let Some(command) = self.last_play.lock().await.clone() else { return Ok(()) };
        self.stopping.store(false, Ordering::Relaxed);
        self.with_engine(|engine| start_list(engine, command)).await
    }

    async fn with_engine(&self, run: impl FnOnce(&Engine) -> Result<()>) -> Result<()> {
        run(self.engine.lock().await.as_ref().ok_or_else(|| anyhow!("Not signed in"))?)
    }

    async fn forward(self: Arc<Self>, mut streams: Streams, library: Library, me: String) {
        let mut played = false;
        let mut missed = 0;
        let mut shown = Shown::default();
        loop {
            tokio::select! {
                Some(cluster) = streams.clusters.recv() => {
                    if self.retuning.load(Ordering::Relaxed) {
                        self.cluster.send_replace(Some(cluster));
                        continue;
                    }
                    let mut devices = remote::devices(&cluster);
                    // With Soloist making the sound, our own entry cannot play anything.
                    devices.retain(|d| d.id != me || !Soloist::is_set_up());
                    self.emit(Event::Devices(devices));
                    if remote::active_elsewhere(&cluster, &me).is_some() {
                        self.mirror(&cluster, &library, &mut shown).await;
                    } else {
                        shown = Shown::default();
                    }
                    self.cluster.send_replace(Some(cluster));
                }
                event = streams.player.recv() => match event {
                    None => return,
                    // Leftovers of a refused song, already dealt with.
                    Some(_) if self.stopping.load(Ordering::Relaxed) => {}
                    Some(PlayerEvent::Unavailable { .. }) => {
                        missed += 1;
                        // One missing song is normal once music has played, several mean a refusal.
                        if played && missed < 2 {
                            self.emit(Event::Notice("This track is not available".into()));
                            continue;
                        }
                        missed = 0;
                        self.stopping.store(true, Ordering::Relaxed);
                        let backend = self.clone();
                        tokio::spawn(async move {
                            if let Err(e) = backend.retry_refused().await {
                                backend.emit(Event::Notice(e.to_string()));
                            }
                        });
                    }
                    Some(PlayerEvent::SetQueue { next_tracks, .. }) => {
                        self.show_queue(&library, next_tracks.into_iter().map(|t| t.uri)).await;
                    }
                    Some(event) => {
                        if matches!(event, PlayerEvent::Playing { .. }) {
                            played = true;
                            missed = 0;
                            self.refusals.store(0, Ordering::Relaxed);
                        }
                        if let Some(event) = translate(event) {
                            self.emit(event);
                        }
                    }
                },
            }
        }
    }

    /// Shows what another device is playing.
    async fn mirror(&self, cluster: &Cluster, library: &Library, shown: &mut Shown) {
        let state = &cluster.player_state;
        let uri = remote::song_uri(state).to_owned();
        if !uri.is_empty() && uri != shown.track {
            match library.tracks(std::slice::from_ref(&uri)).await {
                Ok(tracks) => {
                    if let Some(track) = tracks.into_iter().next() {
                        shown.track = uri.clone();
                        shown.last = Last {
                            uri: uri.clone(),
                            name: track.name.clone(),
                            byline: track.byline.clone(),
                            cover: pick_image(&track.album.images, 640).map(str::to_owned),
                            duration_ms: track.duration_ms,
                            ..Default::default()
                        };
                        self.emit(Event::TrackChanged {
                            cover: pick_image(&track.album.images, 640).map(str::to_owned),
                            uri: track.uri,
                            name: track.name,
                            byline: track.byline,
                            duration_ms: track.duration_ms,
                        });
                    }
                }
                Err(e) => log::warn!("remote track lookup: {e}"),
            }
        }
        let position = remote::position_ms(state);
        let running = state.is_playing && !state.is_paused;
        if !uri.is_empty() && shown.track == uri {
            *self.asleep.lock().await = None;
            let last = Last {
                context: state.context_uri.clone(),
                position_ms: position,
                shuffle: state.options.shuffling_context,
                repeat: state.options.repeating_context,
                repeat_track: state.options.repeating_track,
                ..shown.last.clone()
            };
            // A crash loses the exact place at most, so playing on writes nothing.
            let changed = self.last.lock().await.replace(last.clone()).is_none_or(|old| old.differs(&last));
            if (changed || !running) && let Err(e) = last.save() {
                log::warn!("remembering the song: {e:#}");
            }
        }
        self.emit(place_in(state));
        self.emit(Event::Shuffle(state.options.shuffling_context));
        self.emit(Event::Repeat {
            context: state.options.repeating_context,
            track: state.options.repeating_track,
        });
        let volume = cluster.device.get(&cluster.active_device_id).map(|device| device.volume);
        // Only news counts, Soloist tells changes from this computer sooner than Spotify does.
        if let Some(level) = volume.filter(|_| volume != shown.volume) {
            self.emit(Event::Volume(level.min(u16::MAX.into()) as u16));
        }
        shown.volume = volume;
        let next: Vec<_> = state.next_tracks.iter().map(|t| t.uri.clone()).collect();
        if next != shown.queue {
            shown.queue = next.clone();
            self.show_queue(library, next.into_iter()).await;
        }
        if shown.track == uri && !uri.is_empty() {
            let wanted = (uri, state.context_uri.clone());
            if shown.origin_sent != wanted {
                self.show_origin(library, &wanted.0, &wanted.1, shown).await;
                shown.origin_sent = wanted;
            }
        }
    }

    async fn show_origin(&self, library: &Library, song: &str, context: &str, shown: &mut Shown) {
        if shown.context != context {
            shown.from = library.origin(context).await.unwrap_or_else(|e| {
                log::warn!("where it plays from: {e:#}");
                None
            });
            // What was played last moves up in the library.
            if !shown.context.is_empty() {
                self.shelve(library, LIBRARY_LAG);
            }
            shown.context = context.to_owned();
        }
        // Known already, so this asks nobody.
        if let Ok(mut tracks) = library.tracks(&[song.to_owned()]).await
            && let Some(track) = tracks.pop()
        {
            self.emit(Event::Origin { track, from: shown.from.clone() });
        }
    }

    async fn show_queue(&self, library: &Library, uris: impl Iterator<Item = String>) {
        let uris: Vec<_> = uris.filter(|u| !u.contains("delimiter")).take(QUEUE_SHOWN).collect();
        match library.tracks(&uris).await {
            Ok(tracks) => self.emit(Event::Queue(tracks)),
            Err(e) => log::warn!("queue lookup: {e}"),
        }
    }
}

fn place_in(state: &PlayerState) -> Event {
    let position = remote::position_ms(state);
    if state.is_playing && !state.is_paused { Event::Playing(position) } else { Event::Paused(position) }
}

/// Bare status codes help nobody.
fn explain(error: &anyhow::Error) -> String {
    match error.downcast_ref::<librespot_core::Error>() {
        Some(e) if e.kind == ErrorKind::PermissionDenied => NOT_ALLOWED.into(),
        _ => error.to_string(),
    }
}

fn start_list(engine: &Engine, command: Command) -> Result<()> {
    match command {
        Command::PlayContext { uri, track, shuffle } => engine.play_context(uri, track, shuffle),
        Command::Resume(last) => engine.play_context(last.source().to_owned(), Some(last.uri), last.shuffle),
        _ => Ok(()),
    }
}

/// What the window already shows for another device.
#[derive(Default)]
struct Shown {
    track: String,
    /// Where `from` was looked up for, and with which song it was sent.
    context: String,
    from: Option<Source>,
    origin_sent: (String, String),
    volume: Option<u32>,
    last: Last,
    queue: Vec<String>,
}

fn translate(event: PlayerEvent) -> Option<Event> {
    Some(match event {
        PlayerEvent::TrackChanged { audio_item } => {
            let byline = match &audio_item.unique_fields {
                UniqueFields::Track { artists, .. } => {
                    artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
                }
                UniqueFields::Episode { show_name, .. } => show_name.clone(),
                UniqueFields::Local { artists, .. } => artists.clone().unwrap_or_default(),
            };
            Event::TrackChanged {
                cover: audio_item.covers.iter().max_by_key(|c| c.width).map(|c| c.url.clone()),
                uri: audio_item.uri,
                name: audio_item.name,
                byline,
                duration_ms: audio_item.duration_ms,
            }
        }
        PlayerEvent::Playing { position_ms, .. } | PlayerEvent::PositionCorrection { position_ms, .. } => {
            Event::Playing(position_ms)
        }
        PlayerEvent::Paused { position_ms, .. } => Event::Paused(position_ms),
        PlayerEvent::Stopped { .. } => Event::Stopped,
        PlayerEvent::VolumeChanged { volume } => Event::Volume(volume),
        PlayerEvent::ShuffleChanged { shuffle } => Event::Shuffle(shuffle),
        PlayerEvent::RepeatChanged { context, track } => Event::Repeat { context, track },
        _ => return None,
    })
}
