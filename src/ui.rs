mod fading;
mod home;
mod indicator;
mod progress;
mod search;
mod settings;
mod setup;
mod sidebar;
mod slider;
mod updates;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use futures::StreamExt;
use gpui::{
    Animation, AnimationExt, AnyElement, App, ClickEvent, ClipboardItem, Context, Corners, CursorStyle, Decorations, Div, Edges, ElementId,
    Entity, FocusHandle, Focusable, FontWeight, Hsla, KeyBinding, MouseButton, MouseDownEvent,
    NavigationDirection, NoAction, ObjectFit, Pixels, Point, ResizeEdge, SharedString, Size,
    Stateful, Svg, Tiling, UniformListScrollHandle, Window, WindowControlArea, actions, canvas, div, ease_out_quint, img, prelude::*, px, relative,
    svg, uniform_list,
};
use fading::{Fade, Fading};
use indicator::mute_button;
use slider::slider;
use tokio::sync::mpsc;

use crate::{
    backend::{Command, Commands, Content, DJ, Event, Events, SetupStep, Sound, Source, UpdateState},
    config::Config,
    glass,
    home::{Card, Facet, Home},
    input::{Edited, Field, Submitted},
    library::{Album, Artist, ArtistPage, PAGE, Playlist, Track, names, pick_image},
    media_keys::Update,
    player::{self, Device},
    search::{Filter, Found},
    smooth::Smooth,
    soloist::Crossfade,
    theme,
    update::{Install, Release},
};

/// Invisible margin that catches resize drags.
const EDGE: Pixels = px(8.);
const RADIUS: Pixels = px(16.);
const ROW: Pixels = px(54.);
const SIDEBAR: Pixels = px(330.);
const GAP: Pixels = px(12.);
const SMALLEST_TILE: Pixels = px(166.);
const VOLUME_STEP: i32 = u16::MAX as i32 / 20;
/// Short enough to feel instant, long enough to skip most half-typed words.
const TYPING_PAUSE: Duration = Duration::from_millis(120);
const VIEWS_KEPT: usize = 40;
const VOLUME_SETTLES: Duration = Duration::from_secs(2);
/// How long a click on a cover waits for a second one.
const DOUBLE_CLICK: Duration = Duration::from_millis(250);
const PAGE_MOTION: Duration = Duration::from_millis(320);
const PANEL_MOTION: Duration = Duration::from_millis(220);

actions!(shell, [TogglePlay, SkipNext, SkipPrevious, Louder, Quieter, ToggleShuffle, CycleRepeat, FocusSearch, GoBack, GoForward, Quit]);

pub fn key_bindings() -> Vec<KeyBinding> {
    let shell = Some("Shell");
    vec![
        KeyBinding::new("space", TogglePlay, shell),
        // Typing a space must not pause the music.
        KeyBinding::new("space", NoAction, Some("Field")),
        KeyBinding::new("ctrl-right", SkipNext, shell),
        KeyBinding::new("ctrl-left", SkipPrevious, shell),
        KeyBinding::new("ctrl-up", Louder, shell),
        KeyBinding::new("ctrl-down", Quieter, shell),
        KeyBinding::new("ctrl-s", ToggleShuffle, shell),
        KeyBinding::new("ctrl-r", CycleRepeat, shell),
        KeyBinding::new("ctrl-l", FocusSearch, shell),
        KeyBinding::new("ctrl-k", FocusSearch, shell),
        KeyBinding::new("alt-left", GoBack, shell),
        KeyBinding::new("alt-right", GoForward, shell),
        KeyBinding::new("ctrl-q", Quit, shell),
    ]
}

#[derive(PartialEq)]
enum Phase {
    SignedOut,
    Connecting,
    Ready,
}

#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Queue,
    Devices,
}

/// What a right click was on.
#[derive(Clone)]
enum Target {
    Track(Track),
    Playlist(Playlist),
    Album(Album),
    Artist(Artist),
}

#[derive(Clone)]
enum Dialog {
    New { first: Option<String> },
    Rename(Playlist),
    Delete(Playlist),
}

enum Body {
    Settings,
    Live,
    Loading,
    Message(String),
    Tracks { context: Option<String>, uris: Rc<Vec<String>>, tracks: Rc<Vec<Track>>, asked: usize },
    Home(Home),
    Cards(Vec<Card>),
    Artist(ArtistPage),
    Search(Found),
    Playlists(Vec<Playlist>),
}

#[derive(Default)]
struct NowPlaying {
    uri: String,
    name: String,
    byline: String,
    cover: Option<String>,
    duration_ms: u32,
    position_ms: u32,
    since: Option<Instant>,
    shuffle: bool,
    repeat: bool,
    repeat_track: bool,
    quality: String,
    /// Known a moment after the rest.
    track: Option<Track>,
    from: Option<Source>,
}

impl NowPlaying {
    fn position(&self) -> u32 {
        let run = self.since.map_or(0, |s| s.elapsed().as_millis() as u32);
        self.position_ms.saturating_add(run).min(self.duration_ms)
    }
}

pub struct Shell {
    config: Config,
    commands: Commands,
    media: mpsc::UnboundedSender<Update>,
    font: SharedString,
    focus: FocusHandle,
    phase: Phase,
    search_field: Entity<Field>,
    playlists: Vec<Playlist>,
    library: sidebar::Library,
    library_field: Entity<Field>,
    liked: String,
    saved: HashSet<String>,
    source: Source,
    history: Vec<Source>,
    /// Pages that were left with "back".
    ahead: Vec<Source>,
    body: Body,
    /// Views opened before, shown again while they refresh.
    seen: HashMap<String, Body>,
    keystrokes: usize,
    cover_clicks: usize,
    volume_set: Option<Instant>,
    crossfade: Option<Crossfade>,
    /// The equalizer point under the mouse button.
    held_band: Option<usize>,
    /// The song row that was clicked last, by place and uri.
    selected: Option<(usize, String)>,
    page_width: Pixels,
    tile_width: Pixels,
    /// Tiles that fit next to each other.
    columns: usize,
    filter_order: Vec<Filter>,
    /// True while the results on screen belong to the previous search.
    searching: bool,
    /// A page for the end of the overview is on its way.
    finding: bool,
    /// So many blocks below the first one have a known height at the current width.
    measured: Cell<usize>,
    scroll: UniformListScrollHandle,
    list_motion: Smooth,
    page_motion: Smooth,
    /// When the page on screen was opened.
    page_opened: Option<Instant>,
    shelf_motions: RefCell<HashMap<String, Smooth>>,
    sidebar_scroll: UniformListScrollHandle,
    sidebar_motion: Smooth,
    panel_motion: Smooth,
    now: NowPlaying,
    progress: progress::Progress,
    queue: Vec<Track>,
    devices: Vec<Device>,
    panel: Fading<Panel>,
    adding: Fading<Track>,
    menu: Fading<(Point<Pixels>, Target)>,
    dialog: Fading<Dialog>,
    name_field: Entity<Field>,
    setup: Option<SetupStep>,
    key_field: Entity<Field>,
    notice: Fading<(String, Instant)>,
    install: Option<Install>,
    update: UpdateState,
    update_card: Fading<Release>,
    /// The version the user does not want to hear about for now.
    update_later: Option<String>,
}

impl Shell {
    pub fn new(
        commands: Commands,
        mut events: Events,
        media: mpsc::UnboundedSender<Update>,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_field = cx.new(|cx| Field::new("Find music", String::new(), cx));
        cx.subscribe(&search_field, |this, _, Submitted(text): &Submitted, cx| {
            this.keystrokes += 1;
            this.search(text, cx);
        })
        .detach();
        cx.subscribe(&search_field, |this, _, Edited(text): &Edited, cx| this.search_soon(text.clone(), cx)).detach();

        let library_field = cx.new(|cx| Field::new("Search your library", String::new(), cx));
        cx.subscribe(&library_field, |this, _, Edited(text): &Edited, cx| {
            this.library.wanted.clone_from(text);
            this.sidebar_motion.to_top();
            cx.notify();
        })
        .detach();

        let key_field = cx.new(|cx| Field::new("Paste your key here", String::new(), cx));
        cx.subscribe(&key_field, |this, _, Submitted(key): &Submitted, cx| this.key_entered(key, cx)).detach();
        let name_field = cx.new(|cx| Field::new("Name", String::new(), cx));
        cx.subscribe(&name_field, |this, _, Submitted(name): &Submitted, cx| this.name_chosen(name, cx)).detach();

        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update(cx, |this, cx| this.on_event(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Drives the progress bar and hides old notices.
        cx.spawn(async move |this, cx| {
            let mut wait = Duration::ZERO;
            loop {
                cx.background_executor().timer(wait).await;
                let tick = this.update(cx, |this, cx| {
                    let expired = this.notice.get().is_some_and(|(_, at)| at.elapsed().as_secs() >= 5);
                    if expired {
                        this.notice.close();
                    }
                    if expired || this.now.since.is_some() {
                        cx.notify();
                    }
                    this.beat()
                });
                match tick {
                    Ok(next) => wait = next,
                    Err(_) => break,
                }
            }
        })
        .detach();

        cx.on_app_quit(|this, cx| {
            this.save_config();
            this.send(Command::Shutdown);
            // Gives the server a moment to hear that this device is gone.
            cx.background_executor().timer(Duration::from_millis(120))
        })
        .detach();

        let focus = cx.focus_handle();
        let scroll = UniformListScrollHandle::new();
        let list_motion = Smooth::new(scroll.0.borrow().base_handle.clone());
        let sidebar_scroll = UniformListScrollHandle::new();
        let sidebar_motion = Smooth::new(sidebar_scroll.0.borrow().base_handle.clone());
        let config = Config::load();
        theme::choose(config.accent, config.tone);
        let mut this = Self {
            config,
            commands,
            media,
            font: theme::desktop_font(&cx.text_system().all_font_names()).into(),
            focus,
            phase: Phase::SignedOut,
            search_field,
            playlists: Vec::new(),
            library: Default::default(),
            library_field,
            liked: String::new(),
            saved: HashSet::new(),
            source: Source::Home(Facet::All),
            history: Vec::new(),
            ahead: Vec::new(),
            body: Body::Loading,
            seen: HashMap::new(),
            keystrokes: 0,
            cover_clicks: 0,
            volume_set: None,
            crossfade: None,
            held_band: None,
            selected: None,
            page_width: SMALLEST_TILE,
            tile_width: SMALLEST_TILE,
            columns: 4,
            filter_order: Filter::PARTS.to_vec(),
            searching: false,
            finding: false,
            measured: Cell::new(0),
            scroll,
            list_motion,
            page_motion: Smooth::default(),
            page_opened: None,
            shelf_motions: RefCell::default(),
            sidebar_scroll,
            sidebar_motion,
            panel_motion: Smooth::default(),
            now: NowPlaying::default(),
            progress: Default::default(),
            queue: Vec::new(),
            devices: Vec::new(),
            panel: Fading::default(),
            adding: Fading::default(),
            menu: Fading::default(),
            dialog: Fading::default(),
            name_field,
            setup: None,
            key_field,
            notice: Fading::default(),
            install: Install::of_this_app(),
            update: UpdateState::default(),
            update_card: Fading::default(),
            update_later: None,
        };
        this.send(Command::WatchUpdates(this.install.is_some() && this.config.look_for_updates));
        if player::has_saved_login() {
            this.connect(cx);
        }
        this
    }

    /// Called for every new window, closing one keeps this state alive in the tray.
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.look_for_key(cx);
            }
        })
        .detach();
        cx.notify();
    }

    fn send(&self, command: Command) {
        if self.commands.send(command).is_err() {
            log::error!("backend stopped");
        }
    }

    pub fn closes_to_tray(&self) -> bool {
        self.config.close_to_tray
    }

    /// Solid where the desktop has no blur, text on clear glass would be lost.
    fn tint(&self) -> f32 {
        if glass::available() { self.config.opacity } else { 1. }
    }

    fn save_config(&self) {
        if let Err(e) = self.config.save() {
            log::error!("saving settings: {e:#}");
        }
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Connecting {
            self.phase = Phase::Connecting;
            self.send(Command::Connect(Sound {
                volume: self.config.volume,
                quality: self.config.quality,
                tuning: self.tuning(),
            }));
            cx.notify();
        }
    }

    fn open(&mut self, source: Source, cx: &mut Context<Self>) {
        if source.key() != self.source.key() {
            self.history.push(self.source.clone());
            self.ahead.clear();
        } else if !matches!(self.body, Body::Message(_)) {
            // Already here, only a page that failed is worth another try.
            return;
        }
        self.show(source, cx);
    }

    /// Called once per frame, tells whether another one is needed.
    fn is_animating(&mut self, cx: &App) -> bool {
        let still = cx.reduce_motion();
        if still || self.page_opened.is_some_and(|at| at.elapsed() >= PAGE_MOTION) {
            self.page_opened = None;
        }
        // Every one has to be asked, the finished ones clean up.
        let moving = [
            self.page_opened.is_some(),
            self.progress.is_moving(still),
            self.panel.settle(still),
            self.adding.settle(still),
            self.menu.settle(still),
            self.dialog.settle(still),
            self.notice.settle(still),
            self.update_card.settle(still),
        ];
        moving.contains(&true)
    }

    fn go_home(&mut self, cx: &mut Context<Self>) {
        // From a filtered home page this only takes the filter off.
        match self.source {
            Source::Home(Facet::All) => {}
            Source::Home(_) => self.show(Source::Home(Facet::All), cx),
            _ => self.open(Source::Home(Facet::All), cx),
        }
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if let Some(source) = self.history.pop() {
            self.ahead.push(self.source.clone());
            self.show(source, cx);
        }
    }

    fn forward(&mut self, cx: &mut Context<Self>) {
        if let Some(source) = self.ahead.pop() {
            self.history.push(self.source.clone());
            self.show(source, cx);
        }
    }

    fn search_soon(&mut self, text: String, cx: &mut Context<Self>) {
        self.keystrokes += 1;
        let keystroke = self.keystrokes;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_PAUSE).await;
            // Fails only when the window is already gone.
            let _ = this.update(cx, |this, cx| {
                if this.keystrokes == keystroke {
                    this.search(&text, cx);
                }
            });
        })
        .detach();
    }

    fn search(&mut self, text: &str, cx: &mut Context<Self>) {
        // A chosen filter stays while the text changes.
        let filter = match self.source {
            Source::Search { filter, .. } => filter,
            _ => Filter::All,
        };
        let source = Source::Search { text: text.to_owned(), filter };
        if text.is_empty() || self.phase != Phase::Ready || source.key() == self.source.key() {
            return;
        }
        // Typing on refines the same search, it is not a new step to go back to.
        if matches!(self.source, Source::Search { .. }) {
            self.show(source, cx);
        } else {
            self.open(source, cx);
        }
    }

    fn show(&mut self, source: Source, cx: &mut Context<Self>) {
        let (refining, refiltered) = match (&self.source, &source) {
            (Source::Search { text: old, .. }, Source::Search { text: new, .. }) => (true, old == new),
            _ => (false, false),
        };
        let (old_key, old_page) = (self.source.key(), self.page_key());
        self.source = source.clone();
        // Neither typing on in the search nor arriving songs restart the motion.
        if self.page_key() != old_page {
            self.page_opened = Some(Instant::now());
        }
        // While refining, the previous results stay up until the new ones arrive.
        if refining && let Body::Search(found) = &self.body {
            // What this filter already has is a good start, a kept page is better.
            if refiltered && !self.searching {
                self.seen.insert(old_key, Body::Search(found.clone()));
            }
            if let Some(kept) = self.seen.remove(&source.key()) {
                self.body = kept;
            }
        } else {
            let next = match source {
                Source::Settings => Body::Settings,
                _ => self.seen.remove(&source.key()).unwrap_or(Body::Loading),
            };
            let old = std::mem::replace(&mut self.body, next);
            if !matches!(old, Body::Loading | Body::Message(_) | Body::Settings) {
                if self.seen.len() >= VIEWS_KEPT {
                    self.seen.clear();
                }
                self.seen.insert(old_key, old);
            }
        }
        self.complete_artist();
        self.adding.close();
        self.list_motion.to_top();
        // Typing on in the search keeps the place, every other page starts at the top.
        if !refining || refiltered {
            self.page_motion.to_top();
        }
        self.searching = matches!(source, Source::Search { .. });
        self.finding = false;
        self.measured.set(0);
        if !matches!(source, Source::Settings) {
            self.send(Command::Open(source));
        }
        cx.notify();
    }

    /// Songs only name their artists, the picture comes with the page.
    fn complete_artist(&mut self) {
        if let (Source::Artist(artist), Body::Artist(page)) = (&mut self.source, &self.body) {
            artist.clone_from(&page.artist);
        }
    }

    /// The same for everything that counts as one page.
    fn page_key(&self) -> String {
        match &self.source {
            Source::Search { filter, .. } => format!("search:{filter:?}"),
            source => source.key(),
        }
    }

    fn tell_desktop(&self, update: Update) {
        // Media keys are optional, playback works without them.
        let _ = self.media.send(update);
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Ready { playlists, saved, liked } => {
                self.tell_desktop(Update::Volume(self.config.volume));
                self.liked = liked;
                self.phase = Phase::Ready;
                self.library.fill(&playlists);
                self.playlists = playlists;
                self.saved = saved.tracks.into_iter().chain(saved.albums).collect();
                self.show(Source::Home(Facet::All), cx);
            }
            Event::Playlists(playlists) => {
                self.library.fill(&playlists);
                self.playlists = playlists;
            }
            Event::Library(entries) => {
                // Followed artists are only named here.
                let kept = entries.iter().filter(|e| matches!(e.source, Source::Artist(_) | Source::Album(_)));
                self.saved.extend(kept.map(|e| e.source.key()));
                self.library.entries = entries;
                self.library.complete = true;
            }
            Event::Setup(step) => {
                self.setup = step;
                self.look_for_key(cx);
            }
            Event::ConnectFailed(message) => {
                self.phase = Phase::SignedOut;
                self.notice.open((message, Instant::now()));
            }
            Event::SignedOut => {
                self.phase = Phase::SignedOut;
                self.now = NowPlaying::default();
                self.seen.clear();
                self.body = Body::Loading;
                self.playlists.clear();
                self.library = Default::default();
                self.saved.clear();
                self.history.clear();
                self.ahead.clear();
                self.queue.clear();
                self.devices.clear();
                self.panel.close();
            }
            // Answers for a view the user already left are dropped.
            Event::Content { key, content } if key == self.source.key() => {
                // An unchanged list keeps what was already scrolled into view.
                let unchanged = matches!((&self.body, &content),
                    (Body::Tracks { uris: old, .. }, Content::Tracks { uris: new, .. }) if **old == *new);
                if !unchanged {
                    self.searching = false;
                    self.measured.set(0);
                    if let Content::Search(found) = &content
                        && !found.order.is_empty()
                    {
                        self.filter_order.clone_from(&found.order);
                    }
                    self.body = body_of(content);
                    self.complete_artist();
                }
            }
            Event::Appended { key, uris: part, tracks: more } if key == self.source.key() => {
                // The list may have been refreshed since this part was asked for.
                if let Body::Tracks { uris, tracks, asked, .. } = &mut self.body
                    && uris[..*asked].ends_with(&part)
                {
                    Rc::make_mut(tracks).extend(more);
                }
            }
            Event::Failed { key, message } if key == self.source.key() => match self.body {
                Body::Loading | Body::Message(_) | Body::Search(_) => self.body = Body::Message(message),
                // A failed refresh is no reason to hide what is already there.
                _ => self.notice.open((message, Instant::now())),
            },
            Event::FoundMore { key, kind, found: more } if key == self.source.key() && !self.searching => {
                self.finding = false;
                if let Body::Search(found) = &mut self.body {
                    match self.source {
                        Source::Search { filter: Filter::All, .. } => found.append_below(kind, more),
                        _ => found.append(more),
                    }
                }
            }
            Event::Content { .. } | Event::Appended { .. } | Event::FoundMore { .. } | Event::Failed { .. } => {}
            Event::Queue(queue) => self.queue = queue,
            Event::Devices(devices) => self.devices = devices,
            Event::Saved { uri, saved } => {
                if saved {
                    self.saved.insert(uri);
                } else {
                    self.saved.remove(&uri);
                }
            }
            Event::Notice(message) => self.notice.open((message, Instant::now())),
            Event::Update(state) => self.update_news(state, cx),
            Event::TrackChanged { uri, name, byline, cover, duration_ms } => {
                self.tell_desktop(Update::Track {
                    name: name.clone(),
                    byline: byline.clone(),
                    cover: cover.clone(),
                    duration_ms,
                });
                self.jump(cx, |this| {
                    this.forget_seek();
                    this.now = NowPlaying {
                        uri,
                        name,
                        byline,
                        cover,
                        duration_ms,
                        position_ms: 0,
                        since: None,
                        track: None,
                        from: None,
                        ..std::mem::take(&mut this.now)
                    };
                });
            }
            Event::Playing(position) => {
                self.played_to(position, true, cx);
                self.tell_desktop(Update::Playing(position));
            }
            Event::Paused(position) => {
                self.played_to(position, false, cx);
                self.tell_desktop(Update::Paused(position));
            }
            Event::Origin { track, from } if track.uri == self.now.uri => {
                self.now.track = Some(track);
                self.now.from = from;
            }
            Event::Origin { .. } => {}
            Event::SeekRefused => self.forget_seek(),
            Event::Stopped => {
                self.now.position_ms = self.now.position();
                self.now.since = None;
                self.tell_desktop(Update::Stopped);
            }
            // Late answers would drag the slider back to where it was.
            Event::Volume(_) if self.volume_set.is_some_and(|at| at.elapsed() < VOLUME_SETTLES) => {}
            Event::Volume(volume) => {
                self.config.volume = volume;
                self.tell_desktop(Update::Volume(volume));
            }
            Event::AskVolume(volume) => self.set_volume(volume, cx),
            Event::Crossfade(crossfade) => self.crossfade = Some(crossfade),
            Event::Shuffle(on) => self.now.shuffle = on,
            Event::PlayingQuality(label) => self.now.quality = label,
            Event::Repeat { context, track } => {
                self.now.repeat = context;
                self.now.repeat_track = track;
            }
        }
        cx.notify();
    }

    fn play_uri(&self, uri: &str) {
        self.send(Command::PlayContext { uri: uri.to_owned(), track: None, shuffle: self.now.shuffle });
    }

    /// One click opens the page, two play it and stay here.
    fn cover_clicked(&mut self, clicks: usize, source: Source, uri: &str, cx: &mut Context<Self>) {
        self.cover_clicks += 1;
        if clicks >= 2 {
            return self.play_uri(uri);
        }
        let click = self.cover_clicks;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DOUBLE_CLICK).await;
            // Fails only when the window is already gone.
            let _ = this.update(cx, |this, cx| {
                if this.cover_clicks == click {
                    this.open(source, cx);
                }
            });
        })
        .detach();
    }

    fn select(&mut self, ix: usize, uri: &str, cx: &mut Context<Self>) {
        self.selected = Some((ix, uri.to_owned()));
        cx.notify();
    }

    /// Plays the current list from `track`, or from the top.
    fn play_list(&self, track: Option<String>) {
        if let Body::Tracks { context: Some(uri), .. } = &self.body {
            self.send(Command::PlayContext { uri: uri.clone(), track, shuffle: self.now.shuffle });
        }
    }

    fn plays_here(&self) -> bool {
        {
            let own = crate::soloist::own_id();
            self.devices.iter().any(|d| d.active && Some(&d.id) == own.as_ref())
        }
    }

    fn cycle_repeat(&self) {
        let (context, track) = match (self.now.repeat, self.now.repeat_track) {
            (false, false) => (true, false),
            (true, false) => (true, true),
            _ => (false, false),
        };
        self.send(Command::Repeat { context, track });
    }

    fn set_volume(&mut self, volume: u16, cx: &mut Context<Self>) {
        self.config.volume = volume;
        self.volume_set = Some(Instant::now());
        self.send(Command::Volume(volume));
        self.tell_desktop(Update::Volume(volume));
        cx.notify();
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        if self.config.volume > 0 {
            self.config.unmuted_volume = self.config.volume;
            self.set_volume(0, cx);
        } else {
            self.set_volume(self.config.unmuted_volume.max(VOLUME_STEP as u16), cx);
        }
    }

    fn nudge_volume(&mut self, by: i32, cx: &mut Context<Self>) {
        let volume = (self.config.volume as i32 + by).clamp(0, u16::MAX as i32);
        self.set_volume(volume as u16, cx);
    }

    fn toggle_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        if self.panel.get() == Some(&panel) {
            self.panel.close();
        } else {
            self.panel.open(panel);
        }
        cx.notify();
    }

    fn save_button(&self, id: impl Into<ElementId>, uri: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        let saved = self.saved.contains(uri);
        let uri = uri.to_owned();
        icon_button(id, if saved { "star-full" } else { "star" }, saved).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.send(Command::SetSaved { uri: uri.clone(), saved: !saved });
            },
        ))
    }

    /// `buttons` is false where the desktop already draws its own.
    fn title_bar(&self, scale: f32, buttons: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = if scale > 1. { theme::APP_ICON_LARGE } else { theme::APP_ICON };
        let ready = self.phase == Phase::Ready;
        let home = matches!(self.source, Source::Home(_));
        div()
            .id("title-bar")
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(54.))
            .px_3()
            .map(|bar| {
                // Windows moves and maximises by itself once it knows the area.
                if cfg!(windows) {
                    return bar.window_control_area(WindowControlArea::Drag);
                }
                bar.on_mouse_down(MouseButton::Left, |event: &MouseDownEvent, window, _| {
                    if event.click_count == 2 {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                })
            })
            .child(img(icon).flex_none().size(px(28.)))
            .when(ready, |bar| {
                bar.child(
                    icon_button("back", "back", !self.history.is_empty())
                        .occlude()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.back(cx))),
                )
                .child(
                    icon_button("forward", "forward", !self.ahead.is_empty())
                        .occlude()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.forward(cx))),
                )
                .child(div().flex_1())
                .child(
                    icon_button("home", "home", home)
                        .occlude()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.go_home(cx))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .h(px(34.))
                        .w(px(360.))
                        .rounded(px(10.))
                        .bg(theme::veil(0.07))
                        .border_1()
                        .border_color(theme::veil(0.09))
                        .occlude()
                        // Keeps clicks in the field from dragging the window.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(glyph("search", theme::muted()))
                        .child(self.search_field.clone()),
                )
            })
            .child(div().flex_1())
            .when(ready, |bar| {
                let shown = matches!(self.source, Source::Settings);
                bar.child(icon_button("settings", "sliders", shown).occlude().on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if shown { this.back(cx) } else { this.open(Source::Settings, cx) }
                    },
                )))
            })
            .when(buttons, |bar| {
                bar.child(window_button("minimize", WindowControlArea::Min, |window| window.minimize_window()))
                    .child(window_button("maximize", WindowControlArea::Max, |window| window.zoom_window()))
                    .child(window_button("close", WindowControlArea::Close, Window::remove_window))
            })
    }

    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let waiting = self.phase == Phase::Connecting;
        let hint = if waiting && !player::has_saved_login() {
            "Finish signing in in your browser."
        } else if waiting {
            "Getting your library."
        } else {
            "Sign in with your Spotify account. Playback needs Premium."
        };
        div().flex_1().flex().items_center().justify_center().child(
            div()
                .w(px(360.))
                .flex()
                .flex_col()
                .items_center()
                .gap_4()
                .child(div().text_3xl().font_weight(FontWeight::SEMIBOLD).child("Vitrine"))
                .child(div().text_center().text_color(theme::muted()).child(hint))
                .when(!waiting, |d| {
                    d.child(
                        pill("sign-in", "Sign in")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.connect(cx))),
                    )
                }),
        )
    }

    fn content(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.body {
            Body::Loading => centered("Loading").into_any_element(),
            Body::Message(message) => centered(message).into_any_element(),
            Body::Tracks { tracks, .. } => uniform_list(
                "tracks",
                tracks.len(),
                cx.processor(|this, range: Range<usize>, _, cx| this.track_rows(range, cx)),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element(),
            Body::Settings => self.settings_page(cx).into_any_element(),
            Body::Live if self.queue.is_empty() => {
                centered("Press Play and DJ picks the songs").into_any_element()
            }
            Body::Live => scroller("live", &self.page_motion)
                .child(section("Coming up"))
                .children(self.queue.iter().enumerate().map(|(ix, track)| {
                    self.track_row(ix, track, cx).flex_none()
                }))
                .into_any_element(),
            Body::Home(home) => self.home_page(home, cx),
            Body::Cards(cards) if cards.is_empty() => centered("Nothing here").into_any_element(),
            Body::Cards(cards) => self.cards_page(cards, cx),
            Body::Artist(page) => scroller("artist-page", &self.page_motion)
                .when(!page.popular.is_empty(), |d| d.child(section("Popular")))
                .children(self.loose_rows(&page.popular, Some(&self.source.key()), cx))
                .when(!page.albums.is_empty(), |d| d.child(section("Releases")))
                .child(album_grid(&page.albums, self.tile_width, cx))
                .into_any_element(),
            Body::Search(found) => self.found(found, cx),
            Body::Playlists(playlists) if playlists.is_empty() => centered("No public playlists").into_any_element(),
            Body::Playlists(playlists) => scroller("profile", &self.page_motion)
                .child(section("Public playlists"))
                .child(self.playlist_grid(playlists, cx))
                .into_any_element(),
        };
        let arrived = self.page_opened.map_or(1., |at| at.elapsed().as_secs_f32() / PAGE_MOTION.as_secs_f32());
        let arrived = ease_out_quint()(arrived.min(1.));
        let page = div()
            .relative()
            .opacity(arrived)
            .top(px(14. * (1. - arrived)))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(match self.source {
                Source::Search { .. } => self.filters(cx),
                Source::Home(facet) => self.facets(facet, cx),
                _ => self.page_header(cx),
            })
            .when(matches!(self.body, Body::Tracks { .. }), |d| d.child(self.columns()))
            .child(match &self.body {
                Body::Loading | Body::Message(_) => body,
                Body::Tracks { .. } => gliding(&self.list_motion, body).into_any_element(),
                Body::Search(_) if !matches!(self.source, Source::Search { filter: Filter::All | Filter::Podcasts, .. }) => {
                    gliding(&self.list_motion, body).into_any_element()
                }
                _ => gliding(&self.page_motion, body).into_any_element(),
            });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .p_4()
            .mx_3()
            .rounded(px(14.))
            .bg(theme::veil(0.04))
            .overflow_hidden()
            .child(page)
    }

    fn page_header(&self, cx: &mut Context<Self>) -> Div {
        let (kind, art, by) = match &self.source {
            Source::Playlist(p) => ("Playlist", p.cover.clone(), p.owner.clone()),
            Source::Album(a) => {
                ("Album", pick_image(&a.images, 300).map(str::to_owned), names(&a.artists))
            }
            Source::Artist(a) => ("Artist", pick_image(&a.images, 300).map(str::to_owned), String::new()),
            Source::Liked => ("Collection", None, String::new()),
            Source::Show(s) => (if s.audiobook { "Audiobook" } else { "Podcast" }, s.cover.clone(), s.by.clone()),
            Source::Profile(p) => ("Profile", p.cover.clone(), String::new()),
            _ => {
                return div()
                    .flex_none()
                    .truncate()
                    .text_2xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.source.title());
            }
        };
        let count = match &self.body {
            Body::Tracks { uris, .. } => format!("{} songs", uris.len()),
            _ => String::new(),
        };
        let details = [by, count].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        let picture = artwork(&self.source, art, px(148.));
        let play_uri = match &self.source {
            Source::Artist(a) => Some(a.uri.clone()),
            _ => match &self.body {
                Body::Live => Some(DJ.to_owned()),
                Body::Tracks { context, .. } => context.clone(),
                _ => None,
            },
        };
        let savable = match &self.source {
            Source::Album(a) => Some(a.uri.clone()),
            Source::Artist(a) => Some(a.uri.clone()),
            _ => None,
        };
        div()
            .flex()
            .flex_none()
            .items_end()
            .gap_4()
            .child(picture)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().text_color(theme::muted()).child(kind))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(38.))
                            .line_height(px(46.))
                            .font_weight(FontWeight::BOLD)
                            .child(self.source.title()),
                    )
                    .child(div().truncate().text_color(theme::muted()).child(details)),
            )
            .when_some(savable, |d, uri| d.child(self.save_button("save-page", &uri, cx)))
            .when_some(play_uri, |d, uri| {
                d.child(
                    pill("play-all", "Play")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.play_uri(&uri))),
                )
            })
    }

    fn columns(&self) -> Div {
        let editable = matches!(&self.source, Source::Playlist(p) if p.editable);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_2()
            .pb_2()
            .border_b_1()
            .border_color(theme::veil(0.08))
            .text_xs()
            .text_color(theme::faint())
            .child(div().w(px(26.)).flex().justify_end().child("#"))
            .child(div().flex_1().min_w_0().child("Title"))
            .child(div().w(relative(0.26)).child("Album"))
            // Room for the buttons in the rows below.
            .child(div().w(px(if editable { 96. } else { 64. })))
            .child(div().w(px(32.)))
            .child(div().w(px(44.)).child("Time"))
    }

    fn track_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let Body::Tracks { uris, tracks, asked, .. } = &mut self.body else { return Vec::new() };
        let tracks = tracks.clone();
        if range.end + 20 >= tracks.len() && *asked < uris.len() {
            let end = (*asked + PAGE).min(uris.len());
            let more = uris[*asked..end].to_vec();
            *asked = end;
            self.send(Command::More { key: self.source.key(), uris: more });
        }
        range
            .filter_map(|ix| {
                let track = tracks.get(ix)?;
                let uri = track.uri.clone();
                let row = self.track_row(ix, track, cx);
                Some(row.on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    if event.click_count() >= 2 {
                        this.play_list(Some(uri.clone()));
                    } else {
                        this.select(ix, &uri, cx);
                    }
                })))
            })
            .collect()
    }

    /// Rows outside a list. Without a `context` each song plays by itself.
    fn loose_rows(
        &self,
        tracks: &[Track],
        context: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        self.rows(tracks, 0..tracks.len(), context, cx)
    }

    fn song_rows(&self, tracks: &[Track], range: Range<usize>, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        self.rows(tracks, range, None, cx)
    }

    fn rows(
        &self,
        tracks: &[Track],
        range: Range<usize>,
        context: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let rows = range.filter_map(|ix| Some((ix, tracks.get(ix)?))).map(|(ix, track)| {
            let (uri, track_uri) = match context {
                Some(context) => (context.to_owned(), Some(track.uri.clone())),
                None => (track.uri.clone(), None),
            };
            let selected = track.uri.clone();
            self.track_row(ix, track, cx).flex_none().on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() < 2 {
                    return this.select(ix, &selected, cx);
                }
                this.send(Command::PlayContext {
                    uri: uri.clone(),
                    track: track_uri.clone(),
                    shuffle: this.now.shuffle,
                })
            }))
        });
        rows.collect()
    }

    fn track_row(&self, ix: usize, track: &Track, cx: &mut Context<Self>) -> Stateful<Div> {
        let current = track.uri == self.now.uri;
        let album = Source::Album(track.album.clone());
        let linked = !track.album.uri.is_empty();
        let (queued, added) = (track.clone(), track.clone());
        let editable = match &self.source {
            Source::Playlist(p) if p.editable => Some(p.clone()),
            _ => None,
        };
        let uri = track.uri.clone();
        let selected = self.selected.as_ref().is_some_and(|(at, chosen)| *at == ix && *chosen == track.uri);
        div()
            .id(("track", ix))
            .group("track")
            .w_full()
            .h(ROW)
            .px_2()
            .flex()
            .items_center()
            .gap_3()
            .rounded_lg()
            .when(selected, |d| d.bg(theme::veil(0.13)))
            .when(!selected, |d| d.hover(|s| s.bg(theme::veil(0.07))))
            .on_mouse_down(MouseButton::Right, right_click(Target::Track(track.clone()), cx))
            .child(
                div()
                    .w(px(26.))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .text_sm()
                    .text_color(if current { theme::accent() } else { theme::faint() })
                    .child((ix + 1).to_string()),
            )
            .child(cover(pick_image(&track.album.images, 64).map(str::to_owned), px(40.), px(6.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_color(if current { theme::accent() } else { theme::text() })
                            .child(track.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .text_sm()
                            .text_color(theme::muted())
                            .when(track.explicit, |d| {
                                d.child(div().flex_none().text_color(theme::faint()).child("E"))
                            })
                            .child(div().min_w_0().truncate().child(track.byline.clone())),
                    ),
            )
            .child(
                div()
                    .id(("row-album", ix))
                    .w(relative(0.26))
                    .truncate()
                    .text_sm()
                    .text_color(theme::faint())
                    .when(linked, |d| {
                        d.hover(|s| s.text_color(theme::text())).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.open(album.clone(), cx);
                            },
                        ))
                    })
                    .child(track.album.name.clone()),
            )
            .child(
                div()
                    .flex()
                    .invisible()
                    .group_hover("track", |s| s.visible())
                    .child(icon_button(("enqueue", ix), "enqueue", false).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.send(Command::Enqueue(queued.clone()));
                        },
                    )))
                    .child(icon_button(("add", ix), "add", false).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.adding.open(added.clone());
                            cx.notify();
                        },
                    )))
                    .when_some(editable, |d, playlist| {
                        d.child(icon_button(("remove", ix), "minimize", false).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.remove_track(&playlist, &uri);
                                cx.notify();
                            },
                        )))
                    }),
            )
            .child(self.save_button(("save", ix), &track.uri, cx))
            .child(div().w(px(44.)).text_sm().text_color(theme::faint()).child(clock(track.duration_ms)))
    }

    fn playlist_grid(&self, playlists: &[Playlist], cx: &mut Context<Self>) -> Div {
        grid().children(playlists.iter().enumerate().map(|(ix, playlist)| self.playlist_tile(playlist, ix, cx)))
    }

    fn playlist_tile(&self, playlist: &Playlist, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let source = Source::Playlist(playlist.clone());
        let art = playlist.cover.as_deref();
        let by = playlist.owner.clone();
        tile(("home-playlist", ix), self.tile_width, art, &playlist.name, by, source, &playlist.uri, cx)
    }

    /// The page the song is played from, or its album when that has no page.
    fn playing_from(&self) -> Option<Source> {
        match &self.now.from {
            Some(Source::Playlist(playlist)) => {
                // The one from the library knows whether it can be changed.
                let own = self.playlists.iter().find(|p| p.uri == playlist.uri);
                Some(Source::Playlist(own.unwrap_or(playlist).clone()))
            }
            Some(source) => Some(source.clone()),
            None => {
                let album = &self.now.track.as_ref()?.album;
                (!album.uri.is_empty()).then(|| Source::Album(album.clone()))
            }
        }
    }

    fn is_playing_from(&self, source: &Source) -> bool {
        self.now.from.as_ref().is_some_and(|from| from.key() == source.key())
    }

    /// Every artist leads to its own page, only the last name is cut when there is no room.
    fn now_artists(&self, cx: &mut Context<Self>) -> Div {
        let line = div().flex().text_sm().text_color(theme::muted());
        let Some(track) = self.now.track.as_ref().filter(|t| !t.artists.is_empty()) else {
            return line.child(div().truncate().child(self.now.byline.clone()));
        };
        let last = track.artists.len() - 1;
        line.overflow_hidden().children(track.artists.iter().enumerate().flat_map(|(ix, artist)| {
            let name = div()
                .id(("now-artist", ix))
                .map(|d| if ix == last { d.min_w_0().truncate() } else { d.flex_none() })
                .cursor_pointer()
                .hover(|s| s.underline().text_color(theme::text()))
                .on_click(opens(Source::Artist(artist.clone()), cx))
                .child(artist.name.clone());
            [Some(name.into_any_element()), (ix < last).then(|| div().flex_none().mr_1().child(",").into_any_element())]
        }).flatten())
    }

    fn dock(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = &self.now;
        let idle = now.uri.is_empty();
        let duration = now.duration_ms;
        let shuffle = now.shuffle;
        let shell = cx.entity();
        let muting = shell.clone();
        let source = self.playing_from();
        let song = div().id("now-name").truncate().font_weight(FontWeight::SEMIBOLD).child(now.name.clone());
        let artwork = div().id("now-cover").flex_none().child(fade_in(
            cover(now.cover.clone(), px(52.), px(10.)),
            SharedString::from(format!("artwork-{}", now.uri)),
        ));
        let title = div()
            .flex()
            .items_center()
            .gap_3()
            .w(relative(0.28))
            .min_w_0()
            .when_some(now.track.clone(), |d, track| {
                d.on_mouse_down(MouseButton::Right, right_click(Target::Track(track), cx))
            })
            .child(artwork.when_some(source.clone(), |d, source| {
                d.cursor_pointer().hover(|s| s.opacity(0.85)).on_click(opens(source, cx))
            }))
            .child(
                div()
                    .min_w_0()
                    .child(song.when_some(source, |d, source| {
                        d.cursor_pointer().hover(|s| s.underline()).on_click(opens(source, cx))
                    }))
                    .child(self.now_artists(cx))
                    .when(self.plays_here() && !now.quality.is_empty(), |d| {
                        d.child(div().truncate().text_xs().text_color(theme::accent()).child(now.quality.clone()))
                    }),
            )
            .when(!idle, |d| d.child(self.save_button("save-current", &now.uri, cx)));

        let transport = div()
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .child(icon_button("shuffle", "shuffle", shuffle).on_click(
                cx.listener(move |this, _: &ClickEvent, _, _| this.send(Command::Shuffle(!shuffle))),
            ))
            .child(
                icon_button("previous", "previous", false)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.send(Command::Previous))),
            )
            .child(
                div()
                    .id("play-pause")
                    .size(px(38.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(12.))
                    .bg(theme::accent())
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.send(Command::PlayPause)))
                    .child(glyph(if now.since.is_some() { "pause" } else { "play" }, theme::sheet(1.0))),
            )
            .child(
                icon_button("next", "next", false)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.send(Command::Next))),
            )
            .child(
                icon_button(
                    "repeat",
                    if now.repeat_track { "repeat-one" } else { "repeat" },
                    now.repeat || now.repeat_track,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.cycle_repeat())),
            );

        let progress = div()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(theme::faint())
            .child(div().w(px(42.)).flex().justify_end().child(clock(self.played_time())))
            .child(self.progress_bar(cx))
            .child(div().w(px(42.)).child(clock(duration)));

        let extras = div()
            .flex()
            .items_center()
            .justify_end()
            .gap_1()
            .w(relative(0.28))
            .child(
                icon_button("queue", "queue", self.panel.get() == Some(&Panel::Queue))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_panel(Panel::Queue, cx))),
            )
            .child(
                icon_button("devices", "device", self.panel.get() == Some(&Panel::Devices))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_panel(Panel::Devices, cx))),
            )
            .child(mute_button(self.config.volume == 0, move |_, cx| {
                muting.update(cx, |this, cx| this.toggle_mute(cx))
            }))
            .child(div().w(px(110.)).flex().child(slider(
                "volume",
                self.config.volume as f32 / u16::MAX as f32,
                move |fraction, _, cx| {
                    shell.update(cx, |this, cx| this.set_volume((fraction * u16::MAX as f32) as u16, cx))
                },
            )));

        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_4()
            .m_3()
            .px_4()
            .h(px(84.))
            .rounded(px(18.))
            .bg(theme::veil(0.06))
            .border_1()
            .border_color(theme::veil(0.1))
            .child(title)
            .child(div().flex_1().flex().flex_col().gap_1().child(transport).child(progress))
            .child(extras)
    }

    fn side_panel(&self, panel: Panel, fade: Fade, cx: &mut Context<Self>) -> Div {
        let (heading, rows): (&'static str, Vec<AnyElement>) = match panel {
            Panel::Queue => {
                let rows = self.queue.iter().enumerate().map(|(ix, track)| {
                    side_row(("queued", ix), false)
                        .cursor(CursorStyle::Arrow)
                        .child(cover(pick_image(&track.album.images, 64).map(str::to_owned), px(30.), px(6.)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().text_color(theme::text()).child(track.name.clone()))
                                .child(div().truncate().text_xs().child(track.byline.clone())),
                        )
                        .into_any_element()
                });
                ("Up next", rows.collect())
            }
            Panel::Devices => {
                let rows = self.devices.iter().enumerate().map(|(ix, device)| {
                    let id = device.id.clone();
                    side_row(("device", ix), device.active)
                        .child(glyph("device", if device.active { theme::accent() } else { theme::muted() }))
                        .child(device.name.clone())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                            this.send(Command::MoveTo(id.clone()))
                        }))
                        .into_any_element()
                });
                ("Play on", rows.collect())
            }
        };
        let empty = rows.is_empty();
        let content = floating(fade)
            .bottom(px(112.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(heading))
            .when(empty, |d| d.child(div().text_color(theme::muted()).child("Nothing here")))
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .id("panel-rows")
                            .max_h(px(460.))
                            .overflow_y_scroll()
                            .track_scroll(self.panel_motion.handle())
                            .children(rows),
                    )
                    .child(self.panel_motion.catcher()),
            );
        fade.apply(content)
    }

    fn ask(&mut self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        let start = match &dialog {
            Dialog::New { .. } => "New playlist".to_owned(),
            Dialog::Rename(playlist) | Dialog::Delete(playlist) => playlist.name.clone(),
        };
        self.dialog.open(dialog);
        self.adding.close();
        self.name_field.update(cx, |field, cx| field.set(start, cx));
        let field = self.name_field.focus_handle(cx);
        window.focus(&field, cx);
        cx.notify();
    }

    fn name_chosen(&mut self, name: &str, cx: &mut Context<Self>) {
        if name.is_empty() {
            return;
        }
        let name = name.to_owned();
        match self.dialog.get().cloned() {
            Some(Dialog::New { first }) => self.send(Command::CreatePlaylist { name, first }),
            Some(Dialog::Rename(playlist)) => self.send(Command::RenamePlaylist { playlist, name }),
            Some(Dialog::Delete(_)) | None => {}
        }
        self.dialog.close();
        cx.notify();
    }

    fn menu_entries(&self, target: &Target) -> Vec<(&'static str, MenuAction)> {
        let mut entries: Vec<(&'static str, MenuAction)> = Vec::new();
        let mut add = |label, action: MenuAction| entries.push((label, action));
        let uri = match target {
            Target::Track(t) => t.uri.clone(),
            Target::Playlist(p) => p.uri.clone(),
            Target::Album(a) => a.uri.clone(),
            Target::Artist(a) => a.uri.clone(),
        };
        let played = uri.clone();
        add("Play", Box::new(move |this, _, _| this.play_uri(&played)));
        if let Target::Track(track) = target {
            let (queued, added) = (track.clone(), track.clone());
            add("Add to queue", Box::new(move |this, _, _| this.send(Command::Enqueue(queued.clone()))));
            add("Add to playlist", Box::new(move |this, _, _| this.adding.open(added.clone())));
        }
        if matches!(target, Target::Track(_) | Target::Album(_)) {
            let saved = self.saved.contains(&uri);
            let label = match (target, saved) {
                (Target::Track(_), false) => "Add to liked songs",
                (Target::Track(_), true) => "Remove from liked songs",
                (_, false) => "Save album",
                (_, true) => "Remove album",
            };
            let uri = uri.clone();
            add(label, Box::new(move |this, _, _| this.send(Command::SetSaved { uri: uri.clone(), saved: !saved })));
        }
        let artist = match target {
            Target::Track(t) => t.artists.first(),
            Target::Album(a) => a.artists.first(),
            _ => None,
        };
        if let Some(artist) = artist.filter(|a| !a.uri.is_empty()).cloned() {
            add("Go to artist", Box::new(move |this, _, cx| this.open(Source::Artist(artist.clone()), cx)));
        }
        if let Target::Track(track) = target {
            if !track.album.uri.is_empty() {
                let album = track.album.clone();
                add("Go to album", Box::new(move |this, _, cx| this.open(Source::Album(album.clone()), cx)));
            }
            if let Source::Playlist(playlist) = &self.source
                && playlist.editable
                // The song in the player can come from somewhere else.
                && matches!(&self.body, Body::Tracks { uris, .. } if uris.contains(&track.uri))
            {
                let (playlist, uri) = (playlist.clone(), track.uri.clone());
                add("Remove from this playlist", Box::new(move |this, _, _| this.remove_track(&playlist, &uri)));
            }
        }
        if let Target::Playlist(playlist) = target {
            let known = self.playlists.iter().find(|p| p.uri == playlist.uri);
            match known {
                Some(own) if own.editable => {
                    let (renamed, deleted) = (own.clone(), own.clone());
                    add("Rename", Box::new(move |this, window, cx| {
                        this.ask(Dialog::Rename(renamed.clone()), window, cx)
                    }));
                    add("Delete", Box::new(move |this, _, _| this.dialog.open(Dialog::Delete(deleted.clone()))));
                }
                found => {
                    let kept = found.is_none();
                    let playlist = playlist.clone();
                    let label = if kept { "Add to your library" } else { "Remove from your library" };
                    add(label, Box::new(move |this, _, _| {
                        this.send(Command::KeepPlaylist { playlist: playlist.clone(), kept })
                    }));
                }
            }
            add("New playlist", Box::new(|this, window, cx| {
                this.ask(Dialog::New { first: None }, window, cx)
            }));
        }
        if let Some(link) = share_link(&uri) {
            add("Copy link", Box::new(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(link.clone()))
            }));
        }
        entries
    }

    fn remove_track(&mut self, playlist: &Playlist, uri: &str) {
        self.send(Command::RemoveFromPlaylist { playlist: playlist.clone(), uri: uri.to_owned() });
        if let Body::Tracks { tracks, .. } = &mut self.body {
            Rc::make_mut(tracks).retain(|t| t.uri != uri);
        }
    }

    fn context_menu(&self, at: Point<Pixels>, target: &Target, fade: Fade, size: Size<Pixels>, cx: &mut Context<Self>) -> Div {
        let entries = self.menu_entries(target);
        let (width, height) = (px(230.), px(34. * entries.len() as f32 + 14.));
        // Opens towards the middle when there is no room below or to the right.
        let left = at.x.min(size.width - width - GAP).max(px(0.));
        let top = at.y.min(size.height - height - GAP).max(px(0.));
        let close = || {
            |this: &mut Self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.menu.close();
                cx.stop_propagation();
                cx.notify();
            }
        };
        let rows = entries.into_iter().enumerate().map(|(ix, (label, action))| {
            side_row(("menu", ix), false).text_color(theme::text()).child(label).on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    this.menu.close();
                    action(this, window, cx);
                    cx.notify();
                },
            ))
        });
        let list = div()
            .absolute()
            .left(left)
            .top(top - px(6. * (1. - fade.shown)))
            .w(width)
            .p(px(6.))
            .rounded(px(12.))
            .bg(theme::sheet(0.94))
            .border_1()
            .border_color(theme::veil(0.18))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(rows);
        div()
            .absolute()
            .inset_0()
            .when(fade.open, |d| {
                d.occlude()
                    .on_mouse_down(MouseButton::Left, cx.listener(close()))
                    .on_mouse_down(MouseButton::Right, cx.listener(close()))
            })
            .child(fade.apply(list))
    }

    fn dialog_sheet(&self, dialog: &Dialog, fade: Fade, cx: &mut Context<Self>) -> Div {
        let cancel = pill("dialog-cancel", "Cancel").bg(theme::veil(0.12)).text_color(theme::text()).on_click(
            cx.listener(|this, _: &ClickEvent, _, cx| {
                this.dialog.close();
                cx.notify();
            }),
        );
        let (title, middle, confirm) = if let Dialog::Delete(playlist) = dialog.clone() {
            let middle = div()
                .text_color(theme::muted())
                .child("It leaves your library on every device.")
                .into_any_element();
            let title = format!("Delete {}?", playlist.name);
            let confirm = pill("dialog-ok", "Delete").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.dialog.close();
                this.send(Command::KeepPlaylist { playlist: playlist.clone(), kept: false });
                if this.source.key() == playlist.uri {
                    this.go_home(cx);
                }
                cx.notify();
            }));
            (title, middle, confirm)
        } else {
            let (title, label) = match dialog {
                Dialog::Rename(playlist) => (format!("Rename {}", playlist.name), "Rename"),
                _ => ("New playlist".to_owned(), "Create"),
            };
            let middle = div()
                .px_3()
                .py_2()
                .rounded(px(10.))
                .bg(theme::veil(0.08))
                .border_1()
                .border_color(theme::veil(0.14))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.name_field.clone())
                .into_any_element();
            let confirm = pill("dialog-ok", label).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                let name = this.name_field.read(cx).text().trim().to_owned();
                this.name_chosen(&name, cx);
            }));
            (title, middle, confirm)
        };
        let sheet = div()
            .relative()
            .top(px(12. * (1. - fade.shown)))
            .w(px(380.))
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .rounded(px(16.))
            .bg(theme::sheet(0.95))
            .border_1()
            .border_color(theme::veil(0.18))
            .child(div().truncate().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(middle)
            .child(div().flex().justify_end().gap_2().child(cancel).child(confirm));
        div()
            .absolute()
            .inset_0()
            .when(fade.open, |d| d.occlude())
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.35 * fade.shown))
            .child(fade.apply(sheet))
    }

    fn playlist_picker(&self, track: &Track, fade: Fade, cx: &mut Context<Self>) -> Div {
        let editable = self.playlists.iter().filter(|p| p.editable).enumerate();
        fade.apply(floating(fade)
            .top(px(58.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().min_w_0().truncate().child(format!("Add {} to", track.name)))
                    .child(icon_button("cancel-add", "close", false).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.adding.close();
                            cx.notify();
                        },
                    ))),
            )
            .child({
                let first = Some(track.uri.clone());
                side_row("pick-new", false).child(glyph("add", theme::muted())).child("New playlist").on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.ask(Dialog::New { first: first.clone() }, window, cx)
                    }),
                )
            })
            .child(div().id("picker").max_h(px(320.)).overflow_y_scroll().children(editable.map(
                |(ix, playlist)| {
                    let (playlist, uri) = (playlist.clone(), track.uri.clone());
                    side_row(("pick", ix), false).child(playlist.name.clone()).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.send(Command::AddToPlaylist { playlist: playlist.clone(), uri: uri.clone() });
                            this.adding.close();
                            cx.notify();
                        },
                    ))
                },
            ))))
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Some X11 desktops insist on their own title bar.
        let (tiling, framed) = match window.window_decorations() {
            Decorations::Client { .. } if window.is_maximized() => (Tiling::tiled(), false),
            Decorations::Client { tiling } => (tiling, false),
            Decorations::Server => (Tiling::tiled(), cfg!(target_os = "linux")),
        };
        let margin = margin(tiling);
        let resizable = margin != Edges::default();
        let floats = !tiling.is_tiled();
        let radius = if floats { RADIUS } else { px(0.) };
        // Never changes with the tiling: gpui drops it on tiled sides, and restores with the last value it got.
        window.set_client_inset(if framed { px(0.) } else { EDGE });
        // gpui hands these to the compositor as the blur region.
        window.set_client_corner_radii(Corners::all(radius));
        // Sidebar, three gaps around the panels and the padding inside the page.
        let page = window.viewport_size().width - margin.left - margin.right - SIDEBAR - GAP * 3. - px(34.);
        self.columns = columns(page);
        let width = tile_width(page);
        if width != self.tile_width {
            self.measured.set(0);
        }
        self.tile_width = width;
        self.page_width = page;
        self.find_more_near_end();
        if self.is_animating(cx) {
            window.request_animation_frame();
        }

        let sheet = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(radius)
            .bg(theme::sheet(self.tint()))
            .when(floats, |d| d.border_1().border_color(theme::veil(0.14)))
            .cursor(CursorStyle::Arrow)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    // Leaves the search field, so space controls playback again.
                    window.focus(&this.focus, cx);
                    // Only the resize margin must not get it, Windows needs it to move the window.
                    if resizable {
                        cx.stop_propagation();
                    }
                }),
            )
            .child(self.title_bar(window.scale_factor(), !framed, cx))
            .map(|d| {
                if self.phase != Phase::Ready {
                    return d.child(self.welcome(cx));
                }
                if let Some(step) = &self.setup {
                    return d.child(self.setup_page(step, cx));
                }
                d.child(div().flex_1().min_h_0().flex().child(self.sidebar(cx)).child(self.content(cx)))
                    .child(self.dock(cx))
            })
            .children(self.panel.drawn().map(|(panel, fade)| self.side_panel(*panel, fade, cx)))
            .children(self.adding.drawn().map(|(track, fade)| self.playlist_picker(track, fade, cx)))
            .children(self.menu.drawn().map(|((at, target), fade)| {
                let size = window.viewport_size() - gpui::size(margin.left + margin.right, margin.top + margin.bottom);
                self.context_menu(*at - gpui::point(margin.left, margin.top), target, fade, size, cx)
            }))
            .children(self.update_card.drawn().and_then(|(release, fade)| self.update_popup(release, fade, cx)))
            .children(self.dialog.drawn().map(|(dialog, fade)| self.dialog_sheet(dialog, fade, cx)))
            .children(self.notice.drawn().map(|((message, _), fade)| {
                div()
                    .absolute()
                    .bottom(px(112. - 8. * (1. - fade.shown)))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .opacity(fade.shown)
                    .child(
                        div()
                            .max_w(px(560.))
                            .px_4()
                            .py_2()
                            .rounded_lg()
                            .bg(theme::sheet(0.92))
                            .border_1()
                            .border_color(theme::veil(0.16))
                            .child(message.clone()),
                    )
            }));

        div()
            .id("frame")
            .key_context("Shell")
            .track_focus(&self.focus)
            .size_full()
            .pt(margin.top)
            .pr(margin.right)
            .pb(margin.bottom)
            .pl(margin.left)
            .font_family(self.font.clone())
            .text_size(px(14.))
            .text_color(theme::text())
            .on_action(cx.listener(|this, _: &TogglePlay, _, _| this.send(Command::PlayPause)))
            .on_action(cx.listener(|this, _: &SkipNext, _, _| this.send(Command::Next)))
            .on_action(cx.listener(|this, _: &SkipPrevious, _, _| this.send(Command::Previous)))
            .on_action(cx.listener(|this, _: &Louder, _, cx| this.nudge_volume(VOLUME_STEP, cx)))
            .on_action(cx.listener(|this, _: &Quieter, _, cx| this.nudge_volume(-VOLUME_STEP, cx)))
            .on_action(cx.listener(|this, _: &ToggleShuffle, _, _| this.send(Command::Shuffle(!this.now.shuffle))))
            .on_action(cx.listener(|this, _: &CycleRepeat, _, _| this.cycle_repeat()))
            .on_action(cx.listener(|this, _: &GoBack, _, cx| this.back(cx)))
            .on_action(cx.listener(|this, _: &GoForward, _, cx| this.forward(cx)))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _: &MouseDownEvent, _, cx| this.back(cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _: &MouseDownEvent, _, cx| this.forward(cx)),
            )
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                let field = this.search_field.focus_handle(cx);
                window.focus(&field, cx);
            }))
            .on_action(|_: &Quit, _, cx| cx.quit())
            .when(resizable, |d| {
                d.child(resize_cursor(margin))
                    .on_mouse_move(|_, window, _| window.refresh())
                    .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, _| {
                        if let Some(edge) = resize_edge(event.position, window.viewport_size(), margin) {
                            window.start_window_resize(edge);
                        }
                    })
            })
            .child(sheet)
    }
}

type MenuAction = Box<dyn Fn(&mut Shell, &mut Window, &mut Context<Shell>)>;

fn opens(source: Source, cx: &mut Context<Shell>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this, _: &ClickEvent, _, cx| this.open(source.clone(), cx))
}

fn right_click(
    target: Target,
    cx: &mut Context<Shell>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
        cx.stop_propagation();
        this.menu.open((event.position, target.clone()));
        cx.notify();
    })
}

fn share_link(uri: &str) -> Option<String> {
    let (kind, id) = uri.strip_prefix("spotify:")?.split_once(':')?;
    Some(format!("https://open.spotify.com/{kind}/{id}"))
}

fn body_of(content: Content) -> Body {
    match content {
        Content::Tracks { tracks, .. } if tracks.is_empty() => Body::Message("Nothing here yet".into()),
        Content::Tracks { context, uris, tracks } => {
            let asked = uris.len().min(PAGE);
            Body::Tracks { context, uris: Rc::new(uris), tracks: Rc::new(tracks), asked }
        }
        Content::Home(home) => Body::Home(home),
        Content::Cards(cards) => Body::Cards(cards),
        Content::Artist(page) => Body::Artist(page),
        Content::Live => Body::Live,
        Content::Search(found) => Body::Search(found),
        Content::Playlists(playlists) => Body::Playlists(playlists),
    }
}

/// Widest tile that still fills the page with whole columns.
fn tile_width(page: Pixels) -> Pixels {
    ((page + GAP) / columns(page) as f32 - GAP).floor()
}

fn columns(page: Pixels) -> usize {
    ((page + GAP) / (SMALLEST_TILE + GAP)).max(1.) as usize
}

/// Clear space for the resize handles, only on sides that don't touch a screen edge.
fn margin(tiling: Tiling) -> Edges<Pixels> {
    let side = |tiled: bool| if tiled { px(0.) } else { EDGE };
    Edges { top: side(tiling.top), right: side(tiling.right), bottom: side(tiling.bottom), left: side(tiling.left) }
}

fn resize_edge(at: Point<Pixels>, size: Size<Pixels>, margin: Edges<Pixels>) -> Option<ResizeEdge> {
    let (left, right) = (at.x < margin.left, at.x > size.width - margin.right);
    let (top, bottom) = (at.y < margin.top, at.y > size.height - margin.bottom);
    if !(left || right || top || bottom) {
        return None;
    }
    // Corners reach further in, 8 px squares are hard to hit.
    let corner = margin.map(|side| *side * 2.5);
    let (near_left, near_right) = (at.x < corner.left, at.x > size.width - corner.right);
    let (near_top, near_bottom) = (at.y < corner.top, at.y > size.height - corner.bottom);
    Some(match () {
        _ if near_top && near_left => ResizeEdge::TopLeft,
        _ if near_top && near_right => ResizeEdge::TopRight,
        _ if near_bottom && near_left => ResizeEdge::BottomLeft,
        _ if near_bottom && near_right => ResizeEdge::BottomRight,
        _ if top => ResizeEdge::Top,
        _ if bottom => ResizeEdge::Bottom,
        _ if left => ResizeEdge::Left,
        _ => ResizeEdge::Right,
    })
}

fn resize_cursor(margin: Edges<Pixels>) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let Some(edge) = resize_edge(window.mouse_position(), window.viewport_size(), margin) else { return };
            let style = match edge {
                ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
                ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
                ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
                ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
            };
            window.set_cursor_style(style, &hitbox);
        },
    )
    .absolute()
    .inset_0()
}

fn glyph(name: &'static str, color: Hsla) -> Svg {
    svg().path(name).flex_none().size(px(18.)).text_color(color)
}

fn icon_button(id: impl Into<ElementId>, name: &'static str, active: bool) -> Stateful<Div> {
    // The title bar would start a window drag otherwise.
    button_face(id, name, active).on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Windows presses these itself, which is what brings up its snap menu and restores the size.
fn window_button(name: &'static str, area: WindowControlArea, press: fn(&mut Window)) -> Stateful<Div> {
    if cfg!(windows) {
        return button_face(name, name, false).occlude().window_control_area(area);
    }
    icon_button(name, name, false).on_click(move |_, window, _| press(window))
}

fn button_face(id: impl Into<ElementId>, name: &'static str, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(10.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::veil(0.1)))
        .child(glyph(name, if active { theme::accent() } else { theme::muted() }))
}

fn pill(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px_5()
        .py_1p5()
        .rounded(px(10.))
        .bg(theme::accent().opacity(0.9))
        .text_color(theme::sheet(1.0))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .child(label)
}

fn side_row(id: impl Into<ElementId>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .min_h(px(34.))
        .rounded(px(10.))
        .cursor_pointer()
        .text_color(if active { theme::accent() } else { theme::muted() })
        .when(active, |d| d.bg(theme::veil(0.07)))
        .hover(|s| s.bg(theme::veil(0.09)))
}

fn floating(fade: Fade) -> Div {
    div()
        .absolute()
        .right(px(16. - 24. * (1. - fade.shown)))
        .w(px(320.))
        .p_4()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(px(14.))
        .bg(theme::sheet(0.9))
        .border_1()
        .border_color(theme::veil(0.16))
        .occlude()
}

/// Holds a scroll area together with the layer that makes the wheel glide.
fn gliding(motion: &Smooth, area: impl IntoElement) -> Div {
    div().relative().flex_1().min_h_0().child(area).child(motion.catcher())
}

fn scroller(id: &'static str, motion: &Smooth) -> Stateful<Div> {
    div().id(id).size_full().overflow_y_scroll().track_scroll(motion.handle()).flex().flex_col().gap_3()
}

fn section(title: impl Into<SharedString>) -> Div {
    div().flex_none().pt_1().text_color(theme::muted()).child(title.into())
}

fn centered(message: &str) -> Div {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme::muted())
        .child(message.to_owned())
}

fn cover(url: Option<String>, side: Pixels, radius: Pixels) -> Div {
    div()
        .flex_none()
        .size(side)
        .rounded(radius)
        .bg(theme::veil(0.06))
        .overflow_hidden()
        .when_some(url, |d, url| {
            // Square on its own, or a tall photo would grow out of its frame.
            let picture = img(SharedString::from(url)).size(side).aspect_square();
            d.child(picture.rounded(radius).object_fit(ObjectFit::Cover))
        })
}

/// People are round, the liked songs have no picture of their own.
fn artwork(source: &Source, image: Option<String>, side: Pixels) -> Div {
    let radius = match source {
        Source::Artist(_) | Source::Profile(_) => side / 2.,
        _ => px(10.),
    };
    let picture = cover(image, side, radius);
    if !matches!(source, Source::Liked) {
        return picture;
    }
    let star = glyph("star-full", theme::accent()).size(side * 0.42);
    picture.bg(theme::accent().opacity(0.16)).flex().items_center().justify_center().child(star)
}

fn target_of(source: &Source) -> Option<Target> {
    Some(match source {
        Source::Album(album) => Target::Album(album.clone()),
        Source::Playlist(playlist) => Target::Playlist(playlist.clone()),
        Source::Artist(artist) => Target::Artist(artist.clone()),
        _ => return None,
    })
}

/// A filter above a list.
fn chip(id: impl Into<ElementId>, label: &'static str, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px_3()
        .py_1p5()
        .rounded(px(10.))
        .text_sm()
        .cursor_pointer()
        .map(|d| {
            if active {
                d.bg(theme::accent().opacity(0.9)).text_color(theme::sheet(1.0))
            } else {
                d.bg(theme::veil(0.09)).hover(|s| s.bg(theme::veil(0.15)))
            }
        })
        .child(label)
}

fn grid() -> Div {
    div().flex().flex_none().flex_wrap().gap_3()
}

#[allow(clippy::too_many_arguments)]
fn tile(
    id: (&'static str, usize),
    width: Pixels,
    image: Option<&str>,
    title: &str,
    subtitle: String,
    source: Source,
    uri: &str,
    cx: &mut Context<Shell>,
) -> Stateful<Div> {
    let (clicked, played) = (uri.to_owned(), uri.to_owned());
    let target = target_of(&source);
    let picture = artwork(&source, image.map(str::to_owned), width - px(16.));
    // A person has a page but nothing to play.
    let playable = !matches!(source, Source::Profile(_));
    let play = div()
        .id(("play-tile", id.1))
        .absolute()
        .right(px(8.))
        .bottom(px(8.))
        .size(px(40.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(12.))
        .bg(theme::accent())
        .invisible()
        .group_hover("tile", |s| s.visible())
        .hover(|s| s.opacity(0.85))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.play_uri(&played);
        }))
        .child(glyph("play", theme::sheet(1.0)));
    div()
        .id(id)
        .group("tile")
        .w(width)
        .p_2()
        .flex()
        .flex_col()
        .gap_1()
        .rounded_xl()
        .cursor_pointer()
        .hover(|s| s.bg(theme::veil(0.07)))
        .when_some(target, |d, target| d.on_mouse_down(MouseButton::Right, right_click(target, cx)))
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if playable {
                this.cover_clicked(event.click_count(), source.clone(), &clicked, cx)
            } else {
                this.open(source.clone(), cx)
            }
        }))
        .child(div().relative().child(picture).when(playable, |d| d.child(play)))
        .child(div().truncate().child(title.to_owned()))
        .child(div().truncate().text_sm().text_color(theme::muted()).child(subtitle))
}

fn fade_in(element: Div, id: SharedString) -> impl IntoElement {
    let motion = Animation::new(PANEL_MOTION).with_easing(ease_out_quint());
    element.with_animation(id, motion, |element, progress| element.opacity(progress))
}

fn album_grid(albums: &[Album], width: Pixels, cx: &mut Context<Shell>) -> Div {
    grid().children(albums.iter().enumerate().map(|(ix, album)| album_tile(album, ix, width, cx)))
}

fn album_tile(album: &Album, ix: usize, width: Pixels, cx: &mut Context<Shell>) -> Stateful<Div> {
    let source = Source::Album(album.clone());
    let by = names(&album.artists);
    let subtitle = match album.year {
        Some(year) => format!("{year} · {by}"),
        None => by,
    };
    tile(("album", ix), width, pick_image(&album.images, 200), &album.name, subtitle, source, &album.uri, cx)
}

fn clock(ms: u32) -> String {
    let secs = ms / 1000;
    match secs / 3600 {
        0 => format!("{}:{:02}", secs / 60, secs % 60),
        hours => format!("{hours}:{:02}:{:02}", secs / 60 % 60, secs % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    #[test]
    fn clock_switches_to_hours_for_long_episodes() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(59_999), "0:59");
        assert_eq!(clock(3_599_000), "59:59");
        assert_eq!(clock(3_661_000), "1:01:01");
    }

    #[test]
    fn position_never_runs_past_the_end() {
        let now = NowPlaying {
            duration_ms: 1000,
            position_ms: 900,
            since: Instant::now().checked_sub(Duration::from_secs(5)),
            ..Default::default()
        };
        assert_eq!(now.position(), 1000);
    }

    #[test]
    fn links_open_the_same_thing_in_a_browser() {
        let link = share_link("spotify:playlist:abc");
        assert_eq!(link.as_deref(), Some("https://open.spotify.com/playlist/abc"));
        assert_eq!(share_link("nonsense"), None);
    }

    #[test]
    fn tiles_fill_the_page_without_wrapping_early() {
        for page in [540., 832., 1000., 2200.] {
            let width = f32::from(tile_width(px(page)));
            let columns = ((page + 12.) / (width + 12.)).floor();
            let used = columns * (width + 12.) - 12.;
            assert!(width >= 166. && used <= page && page - used <= columns, "{page}: {width}");
        }
    }

    #[test]
    fn resize_only_starts_in_the_margin() {
        let floating = margin(Tiling::default());
        let edge = |x: f32, y: f32| resize_edge(point(px(x), px(y)), size(px(800.), px(600.)), floating);
        assert!(edge(400., 300.).is_none());
        assert!(matches!(edge(2., 300.), Some(ResizeEdge::Left)));
        assert!(matches!(edge(2., 15.), Some(ResizeEdge::TopLeft)));
        assert!(matches!(edge(795., 598.), Some(ResizeEdge::BottomRight)));
    }

    #[test]
    fn sides_on_a_screen_edge_do_not_resize() {
        let half = margin(Tiling { top: true, left: true, bottom: true, right: false });
        let edge = |x: f32, y: f32| resize_edge(point(px(x), px(y)), size(px(800.), px(600.)), half);
        assert!(edge(0., 300.).is_none());
        assert!(edge(400., 0.).is_none());
        // Not a corner, the top is stuck to the screen.
        assert!(matches!(edge(796., 2.), Some(ResizeEdge::Right)));
    }
}
