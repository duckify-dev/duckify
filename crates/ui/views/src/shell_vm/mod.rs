//! `ShellVm`: GPUI Entity koji drži poslednji `AppState` i UI stanje (ruta, panel reda,
//! omiljene, šema). Jedan most task sluša `watch::Receiver<AppState>` i javlja promene.

mod dialogs;
mod equalizer;
mod hover_name;
mod library;
mod lyrics;
mod menus;
mod panels;
mod playlist_edit;
mod settings;
mod volume;

pub use hover_name::Named;
pub(crate) use panels::KeptNowPlayingSmall;
pub use playlist_edit::{NewCover, PlaylistEditVm};
pub use settings::Dropdown;
pub(crate) use settings::{KeptHomeLayout, KeptLiquidGlass};

use crate::cover_colors::CoverColors;
use crate::ui::selection::{ListId, Pick, TrackSelection};
use crate::vm::{
    AddAgainVm, ApiKeyPrompt, ApiKeyVm, AuthAction, AuthDialog, AuthDialogVm, DragOver,
    DuplicateSearch, DuplicatesVm, EqMatch, EqNameProblem, EqProfiles, History, HomeLayout,
    HomeSection, LibraryLayout, LibraryTab, ListView, PinDrag, PlayedCard, PlayerChoiceVm,
    PlaylistDrag, PlaylistPlace, Route, SectionDrag, SetupAction, SetupDialogVm, ShareLink,
    SoloistSetup, Sort, UpdateAction, UpdateDialogVm, UpdatePrompt, Words,
};
use crate::{EngineStatus, UpdateStatus};
use duckify_app::{
    Access, AppHandle, AppState, KeyCheck, ListSource, Loadable, OpenPage, PlayContext,
    PlaybackStatus, QueueLocation, RecentSearch, Refusal, SessionStatus,
};
use duckify_components::{TextField, TextFieldEvent};
use duckify_domain::ports::OutputSelector;
use duckify_domain::{AlbumId, ArtistId, AuthError, PlaylistId, SpotifyLink, Track, TrackId};
use duckify_theme::{AccentPalette, Appearance, AppearanceMode, Theme};
use gpui::{
    AppContext, ClipboardItem, Context, Entity, EventEmitter, Focusable, Pixels, Point,
    Subscription, Task, Window,
};
use raw_window_handle::HasWindowHandle;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The page behind a pasted link has opened, so the search field is done with it.
pub struct LinkOpened;

impl EventEmitter<LinkOpened> for ShellVm {}

/// Korak za ← / →.
pub const SEEK_STEP: Duration = Duration::from_secs(5);

/// The longest list that is read to its end to find the song to go on from.
const MAX_WAIT_FOR_SONG: u32 = 1000;

/// A list to be played as soon as its page has songs.
#[derive(Clone)]
struct PlayWhenLoaded {
    route: Route,
    /// Where to start; `None` = at the beginning.
    song: Option<TrackId>,
}

pub struct ShellVm {
    app: AppHandle,
    state: AppState,
    history: History,
    queue_open: bool,
    /// Fresh for every opening of the queue, so it opens at what comes next.
    queue_scroll: crate::ui::queue_scroll::QueueScroll,
    /// The song that is being moved in the queue.
    queue_drag: crate::ui::queue_drag::QueueDrag,
    now_fold: crate::ui::queue_now::NowFold,
    /// The song that is being moved in the open playlist.
    track_drag: crate::ui::track_drag::TrackDrag,
    /// Search field of the open playlist or of the library, new for every page.
    list_search: Option<(Entity<TextField>, Subscription)>,
    /// How the user sorted playlists since the start.
    list_sorts: std::collections::HashMap<Route, Sort>,
    /// Songs selected in the list on screen.
    selection: TrackSelection,
    /// Side panels covered by the currently open panel, newest last.
    side_panel_stack: Vec<SidePanel>,
    /// The dropdown in Settings that is open.
    dropdown: Option<Dropdown>,
    /// Device picker above the volume is open, with the list read when opened.
    devices: Option<DevicesMenu>,
    /// Name of the other device that plays. Kept while the device list is read again.
    playing_on: Option<String>,
    /// Library folders (kept on this computer).
    layout: LibraryLayout,
    layout_path: Option<std::path::PathBuf>,
    /// Scroll of the playlists pinned to the sidebar.
    pins_scroll: gpui::ScrollHandle,
    pin_drag: Option<PinDrag>,
    /// The button under the pointer, and whether its name shows.
    hover_name: hover_name::HoverName,
    /// Part of the library on screen, and how many of its cards are shown.
    library_tab: LibraryTab,
    library_shown: usize,
    /// Playlist being dragged in the library.
    playlist_drag: Option<PlaylistDrag>,
    /// Section of Home being dragged in Settings.
    section_drag: Option<SectionDrag>,
    /// Folder whose name is being edited in the sidebar.
    renaming: Option<u64>,
    /// The user looks for duplicates in the open playlist.
    duplicates: Option<DuplicateSearch>,
    /// The user changes one of their playlists.
    playlist_edit: Option<playlist_edit::PlaylistEdit>,
    /// Open context or create menu.
    menu: Option<Menu>,
    /// Lyrics fetched this run, per song.
    lyrics: std::collections::HashMap<TrackId, LyricsState>,
    /// Lyrics fill the whole window (sidebar and panels hidden).
    lyrics_full: bool,
    /// Pending write of equalizer settings (replaced on every change).
    eq_save: Option<Task<()>>,
    eq_transition_id: u64,
    /// An equalizer profile is being named.
    eq_naming: Option<EqNaming>,
    /// The name in Spotify Connect is being changed in Settings.
    connect_naming: Option<(Entity<TextField>, Subscription)>,
    cache_bytes: Option<u64>,
    /// The cache is being deleted right now.
    clearing_cache: bool,
    /// Mouse is over the collapsed volume in the bottom bar (the slider shows).
    volume_hover: bool,
    /// The volume slider is being dragged (it stays open until the button is let go).
    volume_drag: bool,
    /// Volume opening/closing animation: openness when it started, and when.
    volume_anim: (f32, Instant),
    /// List to start playing as soon as its tracks arrive (play button on a home card).
    play_when_loaded: Option<PlayWhenLoaded>,
    /// Open login or logout dialog.
    auth_dialog: Option<AuthDialog>,
    api_key: ApiKeyPrompt,
    /// Where the key is typed, while the guide to it is open.
    api_key_field: Option<(Entity<TextField>, Subscription)>,
    /// The login link was just copied (its button says so).
    link_copied: bool,
    /// This login sent the user to the browser, so its end brings the window back.
    from_browser: bool,
    setup: SoloistSetup,
    /// Runs while Soloist waits to be paired, until the user is asked to do it.
    setup_wait: Option<Task<()>>,
    /// When Settings was opened from the setup guide (its Soloist section is marked).
    setup_marked: Option<Instant>,
    update: UpdatePrompt,
    pub(crate) cover_colors: CoverColors,
    _engine: Subscription,
    _covers: Subscription,
    _bridge: Task<()>,
}

/// Length of the volume slider's open/close animation.
const VOLUME_ANIM_SECS: f32 = 0.2;

/// How many albums or artists the library shows at first, and how many more each time.
const LIBRARY_STEP: usize = 60;

/// Soloist may say "not paired" for a moment before it reads who it is paired with.
const PAIR_WAIT: Duration = Duration::from_secs(2);

/// Name of an equalizer profile being typed, until it is saved.
pub struct EqNaming {
    /// The profile that gets another name; `None` = the bands become a new one.
    renamed: Option<String>,
    pub field: Entity<TextField>,
    pub problem: Option<String>,
    _sub: Subscription,
}

/// Lyrics of one song.
#[derive(Clone, Debug, PartialEq)]
pub enum LyricsState {
    Loading,
    Ready(duckify_lyrics::Lyrics),
    /// LRCLIB does not know the song.
    Missing,
    Failed(String),
}

/// A popup menu and where it opened (window coordinates).
#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub kind: MenuKind,
    pub position: Point<Pixels>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuKind {
    /// "+" in the library: new playlist or folder.
    Create,
    Playlist(PlaylistId),
    /// "Delete playlist?" asked in place of the playlist menu.
    DeletePlaylist(PlaylistId),
    Album(AlbumId),
    Artist(ArtistId),
    /// A playlist outside the library: only sharing.
    Share(ShareLink),
    Folder(u64),
    /// Order of the open playlist.
    SortList,
    /// One of the user's equalizer profiles, by name.
    EqProfile(String),
    /// "Delete profile?" asked in place of its menu.
    DeleteEqProfile(String),
    Track {
        track: Box<Track>,
        /// The playlist the row belongs to (offers "Remove from this playlist").
        from_playlist: Option<PlaylistId>,
        /// The queue position, if this track came from the queue panel.
        queue_location: Option<QueueLocation>,
        /// Showing the playlist picker of "Add to playlist".
        picking: bool,
    },
    /// Several selected songs.
    Tracks {
        tracks: Arc<Vec<Track>>,
        /// The playlist they are in, if the user may change it.
        from_playlist: Option<PlaylistId>,
        step: TracksStep,
    },
    /// A queue item whose metadata is not loaded; it can still be removed.
    QueueTrack {
        location: QueueLocation,
    },
}

/// What the menu of several songs shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TracksStep {
    Actions,
    /// The playlist picker of "Add to playlist".
    PickPlaylist,
    /// "Remove songs?" asked in place of the actions.
    Remove,
    /// The same for taking them out of Liked Songs.
    Unlike,
}

/// Local outputs as last read from the system.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DevicesMenu {
    pub outputs: Vec<String>,
    /// The system default output. Not the device of the stream: a switch happens in
    /// the background, so right after a choice that is still the previous one.
    pub system_default: Option<String>,
    /// The user's choice (`None` = system default).
    pub selected: Option<String>,
    /// Spotify Connect devices on the account (filled from app state at render).
    pub connect: duckify_app::Loadable<Vec<duckify_domain::ConnectDevice>>,
    /// Duckify is playing (filled from app state at render).
    pub playing: bool,
    /// Another device of the account plays (filled from app state at render).
    pub elsewhere: bool,
    /// Local outputs can be switched (false in demo mode).
    pub local: bool,
    pub tab: DevicesTab,
}

impl DevicesMenu {
    fn read(o: &dyn OutputSelector, tab: DevicesTab) -> Self {
        let menu = Self {
            outputs: o.devices(),
            system_default: o.system_default(),
            selected: o.selected(),
            connect: duckify_app::Loadable::Loading,
            playing: false,
            elsewhere: false,
            local: true,
            tab,
        };
        tracing::info!(
            target: "audio_devices",
            devices = ?menu.outputs,
            current = ?o.current(),
            system_default = ?menu.system_default,
            selected = ?menu.selected,
            "devices panel read"
        );
        menu
    }

    /// The device under "System default", while that is the choice.
    pub fn default_detail(&self) -> Option<String> {
        self.system_default
            .clone()
            .filter(|_| self.selected.is_none())
    }

    /// The other device that plays, once the account's devices are known.
    pub fn active_elsewhere(&self) -> Option<&str> {
        self.connect
            .loaded()
            .filter(|_| self.elsewhere)
            .and_then(|d| active_name(d))
    }
}

/// The device that plays, other than Duckify's own.
fn active_name(devices: &[duckify_domain::ConnectDevice]) -> Option<&str> {
    let active = devices.iter().find(|d| d.active && !d.own)?;
    Some(active.name.as_str()).filter(|n| !n.is_empty())
}

/// Name of the other device that plays; `last` stands until the list is read again.
fn playing_on(s: &AppState, last: Option<String>) -> Option<String> {
    if !s.plays_elsewhere() {
        return None;
    }
    match s.library.connect.loaded() {
        Some(devices) => active_name(devices).map(String::from),
        None => last,
    }
}

/// A panel that can be restored after another side panel is closed.
#[derive(Clone, Debug)]
enum SidePanel {
    Queue,
    Devices(DevicesMenu),
}

/// The two tabs of the devices panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DevicesTab {
    /// Speakers and headphones on this computer.
    #[default]
    Local,
    /// The account's other devices (phone, watch, speakers).
    Connect,
}

impl DevicesTab {
    /// The tab the panel opens on: the one with the device that plays.
    fn opening(elsewhere: bool) -> Self {
        if elsewhere {
            Self::Connect
        } else {
            Self::Local
        }
    }
}

/// Koliko dugo poruka stoji pre nego što se sama skloni.
const NOTICE_TTL: std::time::Duration = std::time::Duration::from_secs(6);
/// Short confirmations leave sooner.
const TOAST_TTL: std::time::Duration = std::time::Duration::from_millis(2500);

/// Bytes of all files in a folder and its subfolders.
fn dir_size(path: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };

    entries
        .filter_map(Result::ok)
        .map(|entry| {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |meta| meta.len()),
                Ok(kind) if kind.is_dir() => dir_size(&path),
                _ => 0,
            }
        })
        .sum()
}

/// Songs and searches have no page of their own.
fn page_of(found: &RecentSearch) -> Option<Route> {
    match found {
        RecentSearch::Query(_) | RecentSearch::Track(_) => None,
        RecentSearch::Album(a) => Some(Route::Album(a.id.clone())),
        RecentSearch::Artist(a) => Some(Route::Artist(a.id.clone())),
        RecentSearch::Playlist(p) => Some(Route::Playlist(p.id.clone())),
    }
}

/// The user comes back from the browser to what they were doing.
fn came_back(old: &Access, new: &Access) -> bool {
    let back = match new {
        Access::Allowed => true,
        // As with the login: nobody is at the browser any more.
        Access::Failed(e) => *e != AuthError::TimedOut,
        _ => false,
    };
    back && matches!(old, Access::Waiting(_))
}

/// What has to be read again for this page.
fn open_page(route: &Route) -> OpenPage {
    match route {
        Route::Home => OpenPage::Home,
        Route::Library => OpenPage::Library,
        Route::Saved => OpenPage::List(ListSource::Saved),
        Route::Playlist(id) => OpenPage::List(ListSource::Playlist(id.clone())),
        Route::Album(id) => OpenPage::List(ListSource::Album(id.clone())),
        Route::Artist(id) => OpenPage::Artist(id.clone()),
        Route::Search => OpenPage::Search,
        Route::Settings
        | Route::SettingsEqualizer
        | Route::SettingsCrossfade
        | Route::SettingsProxy
        | Route::SettingsHome
        | Route::SettingsShortcuts
        | Route::Lyrics => OpenPage::Other,
    }
}

fn eq_not_saved(error: String) -> String {
    duckify_i18n::tf("eq.not_saved", &[("error", &error)])
}

impl ShellVm {
    /// `history`: from the window closed before, to go on with its page.
    pub fn new(app: AppHandle, history: Option<History>, cx: &mut Context<Self>) -> Self {
        let mut rx = app.subscribe();
        let state = rx.borrow_and_update().clone();
        let bridge = cx.spawn(async move |this, cx| {
            while rx.changed().await.is_ok() {
                let next = rx.borrow_and_update().clone();
                let alive = this.update(cx, |vm, cx| {
                    vm.apply(next, cx);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        // Before the login ends there is nothing to ask with; the login itself loads them.
        if matches!(state.session, SessionStatus::LoggedIn(_)) {
            app.load_playlists();
        }
        let auth_dialog = AuthDialog::for_status(&state.session);
        let layout_path = crate::hook(cx, |h| h.library_layout.clone());
        let layout = layout_path
            .as_deref()
            .map(LibraryLayout::load)
            .unwrap_or_default();
        let mut vm = Self {
            layout,
            layout_path,
            pins_scroll: gpui::ScrollHandle::new(),
            pin_drag: None,
            hover_name: Default::default(),
            library_tab: LibraryTab::default(),
            library_shown: LIBRARY_STEP,
            playlist_drag: None,
            section_drag: None,
            renaming: None,
            duplicates: None,
            playlist_edit: None,
            menu: None,
            lyrics: std::collections::HashMap::new(),
            lyrics_full: false,
            eq_save: None,
            eq_transition_id: 0,
            eq_naming: None,
            connect_naming: None,
            cache_bytes: None,
            clearing_cache: false,
            volume_hover: false,
            volume_drag: false,
            volume_anim: (0.0, Instant::now()),
            app,
            state: AppState::default(),
            history: History::default(),
            queue_open: true,
            queue_scroll: Default::default(),
            queue_drag: Default::default(),
            now_fold: Default::default(),
            track_drag: Default::default(),
            list_search: None,
            list_sorts: Default::default(),
            selection: Default::default(),
            side_panel_stack: Vec::new(),
            dropdown: None,
            devices: None,
            playing_on: None,
            play_when_loaded: None,
            auth_dialog,
            api_key: ApiKeyPrompt::default(),
            api_key_field: None,
            link_copied: false,
            from_browser: auth_dialog == Some(AuthDialog::Browser),
            setup: SoloistSetup::default(),
            setup_wait: None,
            setup_marked: None,
            update: UpdatePrompt::default(),
            cover_colors: CoverColors::default(),
            _engine: cx.observe_global::<crate::Hooks>(Self::follow_setup),
            _covers: cx.observe_global::<crate::Covers>(Self::sync_cover_colors),
            _bridge: bridge,
        };
        // Kao i svako sledeće stanje: i zatečene poruke moraju da se sklone.
        vm.apply(state, cx);
        vm.follow_setup(cx);
        let logged_in = matches!(vm.state.session, SessionStatus::LoggedIn(_));
        if let Some(history) = history.filter(|_| logged_in) {
            vm.history = history;
            // The page may still be in the state, but only opening it loads more of it.
            vm.enter_current(cx);
        }
        vm
    }

    fn apply(&mut self, state: AppState, cx: &mut Context<Self>) {
        // Nove poruke se same sklanjaju posle nekoliko sekundi.
        let newest = self.state.notice_seq;
        for n in state.notices.iter().filter(|n| n.id > newest) {
            let (app, id) = (self.app.clone(), n.id);
            // With a button there has to be time to reach it.
            let ttl = if n.brief && n.undo.is_none() {
                TOAST_TTL
            } else {
                NOTICE_TTL
            };
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(ttl).await;
                app.dismiss_notice(id);
            })
            .detach();
        }
        if self.state.session != state.session {
            self.session_changed(&state.session, cx);
        }
        let (old, new) = (&self.state.library, &state.library);
        for (old, new) in [
            (&old.follow_access, &new.follow_access),
            (&old.cover_access, &new.cover_access),
        ] {
            if old != new {
                self.link_copied = false;
                if came_back(old, new) {
                    cx.activate(true);
                }
            }
        }
        let check =
            (self.state.api_key.check != state.api_key.check).then(|| state.api_key.check.clone());
        if self.state.refusal != state.refusal {
            self.refusal_changed(state.refusal, cx);
        }
        let output_changed = self.state.playback.device != state.playback.device;
        let link = match self.state.search.opens {
            None => state.search.opens.clone(),
            Some(_) => None,
        };
        self.state = state;
        if let Some(found) = link {
            self.open_link(found, cx);
        }
        if let Some(check) = check {
            self.key_check_changed(&check, cx);
        }
        self.sync_api_key_field(cx);
        self.playing_on = playing_on(&self.state, self.playing_on.take());
        if output_changed && self.devices.is_some() {
            self.devices = Some(self.read_outputs(cx));
        }
        self.ensure_lyrics(cx);
        self.sync_cover_colors(cx);
        self.try_pending_play();
        self.follow_duplicates();
        self.load_rest(cx);
    }

    /// Opens a list and plays it from the first playable track once it loads.
    pub fn open_and_play(&mut self, route: Route, cx: &mut Context<Self>) {
        self.open_and_play_from(route, None, cx);
    }

    /// The same, but from `song`, if it is still there.
    fn open_and_play_from(&mut self, route: Route, song: Option<TrackId>, cx: &mut Context<Self>) {
        self.play_when_loaded = Some(PlayWhenLoaded {
            route: route.clone(),
            song,
        });
        self.navigate(route, cx);
        self.try_pending_play();
    }

    /// Goes on with something played lately, from the last song heard from it. If it is
    /// what plays now, pauses it or goes on.
    pub fn continue_played(&mut self, played: &PlayedCard, cx: &mut Context<Self>) {
        if played.current {
            self.app.toggle_pause();
        } else {
            self.open_and_play_from(played.route.clone(), played.track.clone(), cx);
        }
    }

    fn try_pending_play(&mut self) {
        let Some(PlayWhenLoaded { route, song }) = self.play_when_loaded.clone() else {
            return;
        };
        if self.history.current() != &route {
            self.play_when_loaded = None;
            return;
        }
        if let Route::Artist(id) = &route {
            let page = self.state.library.artist.as_ref().filter(|p| p.id == *id);
            let Some(page) = page else { return };
            match &page.songs {
                Loadable::Loaded(songs) => {
                    let songs = songs.clone();
                    self.play_when_loaded = None;
                    self.play_from(&songs, song, PlayContext::Artist(id.clone()));
                }
                Loadable::Failed(_) => self.play_when_loaded = None,
                Loadable::NotLoaded | Loadable::Loading => {}
            }
            return;
        }
        let Some(open) = self.state.library.open.as_ref() else {
            return;
        };
        let context = match (&route, &open.source) {
            (Route::Playlist(a), duckify_app::ListSource::Playlist(b)) if a == b => {
                PlayContext::Playlist(a.clone())
            }
            (Route::Album(a), duckify_app::ListSource::Album(b)) if a == b => {
                PlayContext::Album(a.clone())
            }
            (Route::Saved, duckify_app::ListSource::Saved) => PlayContext::SavedTracks,
            // Still showing the previous list.
            _ => return,
        };
        let more = open.error.is_none() && !open.complete;
        if open.tracks.is_empty() && more {
            return;
        }
        let missing = song
            .as_ref()
            .is_some_and(|id| open.tracks.iter().all(|t| t.id != *id));
        if missing && more && open.total <= MAX_WAIT_FOR_SONG {
            self.app.load_whole(open.source.clone());
            return;
        }
        self.play_when_loaded = None;
        // In the order its page shows.
        let view = ListView {
            query: String::new(),
            sort: self.list_sorts.get(&route).copied(),
        };
        self.play_from(&view.apply(&open.tracks), song, context);
    }

    /// From `song`, or from the beginning if it is not there.
    fn play_from(&self, tracks: &[Track], song: Option<TrackId>, context: PlayContext) {
        let at = song.and_then(|id| tracks.iter().position(|t| t.id == id && t.playable));
        match at {
            Some(at) => self.app.play(tracks, at, context),
            None => self.play_from_start(tracks, context),
        }
    }

    pub fn app(&self) -> &AppHandle {
        &self.app
    }

    pub fn state(&self) -> &AppState {
        &self.state
    }

    pub fn route(&self) -> &Route {
        self.history.current()
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    /// Whether there is a song for the player bar: one that plays, is paused or was left
    /// from the last run. Without it, as on the first start, the bar is not shown.
    pub fn has_song(&self) -> bool {
        self.state.playback.track.is_some() || self.state.plays_elsewhere()
    }

    /// Omiljene pesme; izvor istine je stanje aplikacije (server + izmene).
    pub fn liked(&self) -> &HashSet<TrackId> {
        &self.state.library.liked
    }

    pub fn track_drag(&self) -> &crate::ui::track_drag::TrackDrag {
        &self.track_drag
    }

    /// `None` = the open page is neither a playlist nor the library.
    pub fn list_search(&self) -> Option<&Entity<TextField>> {
        self.list_search.as_ref().map(|(field, _)| field)
    }

    pub fn list_view(&self, cx: &gpui::App) -> ListView {
        let query = self.list_search().map(|f| f.read(cx).text().to_string());
        ListView {
            query: query.unwrap_or_default(),
            sort: self.list_sorts.get(self.route()).copied(),
        }
    }

    pub fn sort_list(&mut self, sort: Option<Sort>, cx: &mut Context<Self>) {
        let route = self.route().clone();
        match sort {
            Some(sort) => self.list_sorts.insert(route, sort),
            None => self.list_sorts.remove(&route),
        };
        self.load_rest(cx);
        cx.notify();
    }

    fn new_list_search(&mut self, cx: &mut Context<Self>) {
        let hint = match self.route() {
            Route::Saved | Route::Playlist(_) => Some("list.search"),
            Route::Album(id) if id.is_show() => Some("list.search_episodes"),
            Route::Library => Some("library.search"),
            _ => None,
        };
        self.list_search = hint.map(|hint| {
            let field = cx.new(|cx| TextField::new(cx, duckify_i18n::t(hint)));
            let changed = cx.observe(&field, |vm, _, cx| {
                vm.load_rest(cx);
                cx.notify();
            });
            (field, changed)
        });
    }

    /// Long lists load while they are scrolled. The rest comes quietly, for the length of
    /// the list; a search or a sort needs all songs at once.
    fn load_rest(&self, cx: &gpui::App) {
        let Some(open) = self.state.library.open.as_ref() else {
            return;
        };
        let OpenPage::List(shown) = open_page(self.route()) else {
            return;
        };
        if open.source != shown || open.complete {
            return;
        }
        if self.list_view(cx).is_plain() && self.duplicates.is_none() {
            // A podcast can have thousands of episodes, and its length is not shown.
            if !matches!(self.route(), Route::Album(id) if id.is_show()) {
                self.app.load_quietly(shown);
            }
        } else {
            self.app.load_whole(shown);
        }
    }

    pub fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        if self.history.push(route) {
            self.enter_current(cx);
            cx.notify();
        }
    }

    /// A name was clicked somewhere on screen: its page opens, also from a menu or
    /// from the lyrics that fill the window.
    pub fn follow(&mut self, route: Route, cx: &mut Context<Self>) {
        self.menu = None;
        self.navigate(route, cx);
        cx.notify();
    }

    pub fn back(&mut self, cx: &mut Context<Self>) {
        if self.history.back() {
            self.enter_current(cx);
            cx.notify();
        }
    }

    pub fn forward(&mut self, cx: &mut Context<Self>) {
        if self.history.forward() {
            self.enter_current(cx);
            cx.notify();
        }
    }

    /// Reads the page on screen and the playlists from Spotify again.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.app.reload(open_page(self.route()));
        self.retry_lyrics();
        self.ensure_lyrics(cx);
        cx.notify();
    }

    /// Učitava podatke za ekran na koji smo upravo stigli.
    fn enter_current(&mut self, cx: &mut Context<Self>) {
        // Lyrics that fill the window would hide the new screen.
        self.lyrics_full = false;
        self.eq_naming = None;
        self.connect_naming = None;
        self.duplicates = None;
        self.playlist_edit = None;
        self.selection.forget();
        self.retry_lyrics();
        self.ensure_lyrics(cx);
        self.new_list_search(cx);
        self.app.leave_list();
        match self.history.current() {
            Route::Saved => self.app.open_saved_tracks(),
            Route::Playlist(id) => self.app.open_playlist(id.clone()),
            Route::Album(id) => {
                self.app.open_album(id.clone());
                self.app.load_collection();
            }
            Route::Artist(id) => {
                self.app.open_artist(id.clone());
                self.app.load_collection();
            }
            Route::Home | Route::Library => {
                if *self.history.current() == Route::Library {
                    self.library_shown = LIBRARY_STEP;
                    self.app.load_collection();
                }
                if self.state.library.playlists.loaded().is_none() {
                    self.app.load_playlists();
                }
            }
            Route::Settings => self.measure_cache(cx),
            Route::Search
            | Route::SettingsEqualizer
            | Route::SettingsCrossfade
            | Route::SettingsProxy
            | Route::SettingsHome
            | Route::SettingsShortcuts
            | Route::Lyrics => {}
        }
    }

    pub fn play(&self, tracks: &[Track], index: usize, context: PlayContext) {
        if let Some(track) = tracks.get(index).filter(|t| t.playable) {
            if self.route() == &Route::Search {
                let found = RecentSearch::Track(Box::new(track.clone()));
                self.app.remember_search(found);
            }
            self.app.play(tracks, index, context);
        }
    }

    /// Opens what was found, now or lately; a song plays by itself.
    pub fn open_found(&mut self, found: RecentSearch, cx: &mut Context<Self>) {
        self.app.remember_search(found.clone());
        if let Some(route) = page_of(&found) {
            return self.navigate(route, cx);
        }
        match found {
            RecentSearch::Query(q) => self.search(q, cx),
            RecentSearch::Track(t) => self.play(&[*t], 0, PlayContext::None),
            _ => {}
        }
    }

    /// Opens what a pasted link leads to, unless the user has left the search meanwhile.
    fn open_link(&mut self, found: RecentSearch, cx: &mut Context<Self>) {
        if self.route() != &Route::Search {
            return;
        }
        let Some(route) = page_of(&found) else {
            return;
        };
        self.app.remember_search(found);
        self.history.replace(route);
        self.enter_current(cx);
        cx.emit(LinkOpened);
        cx.notify();
    }

    /// Plays a list from its beginning, or shuffled if shuffle is on.
    pub fn play_from_start(&self, tracks: &[Track], context: PlayContext) {
        self.app.play_from_start(tracks, context);
    }

    pub fn selection(&self) -> &TrackSelection {
        &self.selection
    }

    /// A row was clicked, without playing it.
    pub fn pick_song(&mut self, list: &ListId, index: usize, pick: Pick, cx: &mut Context<Self>) {
        if self.selection.pick(list, index, pick) {
            cx.notify();
        }
    }

    pub fn select_all_songs(&mut self, cx: &mut Context<Self>) {
        // The lyrics lie over the list.
        if !self.lyrics_visible() && self.selection.select_all() {
            cx.notify();
        }
    }

    /// Escape: closes the menu, or else clears the selection. `false` = neither was there.
    pub fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        let done = self.menu.take().is_some() || self.selection.clear();
        if done {
            cx.notify();
        }
        done
    }

    /// The held song was let go: it moves to where its silhouette is.
    pub fn drop_in_playlist(&mut self, cx: &mut Context<Self>) {
        let song = self.track_drag.release();
        if let (Some(song), Route::Playlist(id)) = (song, self.route()) {
            self.app.move_in_playlist(id.clone(), song);
        }
        cx.notify();
    }

    pub fn search(&mut self, query: String, cx: &mut Context<Self>) {
        if !query.trim().is_empty() && self.route() != &Route::Search {
            self.navigate(Route::Search, cx);
        } else if query.is_empty() && self.route() == &Route::Search {
            // Search cleared: back to the page the user came from.
            if self.history.can_back() {
                self.back(cx);
            } else {
                self.navigate(Route::Home, cx);
            }
        }
        self.app.search(query);
    }

    /// Enter: only whole searches are remembered, not every pause
    /// in typing. A link is remembered as what it leads to.
    pub fn search_submitted(&mut self, query: String, cx: &mut Context<Self>) {
        let whole = query.trim();
        if !whole.is_empty() && SpotifyLink::parse(whole).is_none() {
            self.app
                .remember_search(RecentSearch::Query(whole.to_string()));
        }
        self.search(query, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The stream stays on `current`: the switch has not happened yet.
    struct SlowSwitch {
        default: Mutex<&'static str>,
        selected: Mutex<Option<String>>,
    }

    impl OutputSelector for SlowSwitch {
        fn devices(&self) -> Vec<String> {
            vec!["Speakers".into(), "Headphones".into(), "DAC".into()]
        }
        fn current(&self) -> Option<String> {
            Some("DAC".into())
        }
        fn system_default(&self) -> Option<String> {
            Some(self.default.lock().unwrap().to_string())
        }
        fn selected(&self) -> Option<String> {
            self.selected.lock().unwrap().clone()
        }
        fn select(&self, device: Option<String>) {
            *self.selected.lock().unwrap() = device;
        }
    }

    #[test]
    fn system_default_names_the_default_and_not_the_previous_choice() {
        let o = SlowSwitch {
            default: Mutex::new("Speakers"),
            selected: Mutex::new(Some("DAC".into())),
        };
        let detail = || DevicesMenu::read(&o, DevicesTab::Local).default_detail();
        assert_eq!(detail(), None);

        o.select(None);
        assert_eq!(detail().as_deref(), Some("Speakers"));

        *o.default.lock().unwrap() = "Headphones";
        assert_eq!(detail().as_deref(), Some("Headphones"));
    }

    #[test]
    fn panel_opens_where_the_music_plays() {
        assert_eq!(DevicesTab::opening(false), DevicesTab::Local);
        assert_eq!(DevicesTab::opening(true), DevicesTab::Connect);
    }

    #[test]
    fn active_device_is_named_only_while_it_plays() {
        let device = |name: &str, own, active| duckify_domain::ConnectDevice {
            id: Some(name.into()),
            name: name.into(),
            kind: "Smartphone".into(),
            active,
            restricted: false,
            volume: None,
            own,
        };
        let mut menu = DevicesMenu {
            connect: duckify_app::Loadable::Loaded(vec![
                device("Duckify", true, true),
                device("TV", false, false),
                device("iPhone", false, true),
            ]),
            ..DevicesMenu::default()
        };
        assert_eq!(menu.active_elsewhere(), None);
        menu.elsewhere = true;
        assert_eq!(menu.active_elsewhere(), Some("iPhone"));

        let mut s = AppState::default();
        s.library.connect = menu.connect;
        assert_eq!(playing_on(&s, Some("iPhone".into())), None);
        s.local = Some(Default::default());
        let name = playing_on(&s, None);
        assert_eq!(name.as_deref(), Some("iPhone"));
        // Reading the list again does not take the name off the bar.
        s.library.connect = duckify_app::Loadable::Loading;
        assert_eq!(playing_on(&s, name).as_deref(), Some("iPhone"));
    }
}
