//! Jedinstveno stanje aplikacije. UI ga samo čita.

use duckify_domain::ports::{ApiKey, BrowserPrompt, ReleaseKind};
use duckify_domain::{
    Album, AlbumId, Artist, ArtistId, ArtistProfile, AudioQuality, AuthError, CatalogError,
    PageReq, Playlist, PlaylistId, SearchResults, Track, TrackId, UserId, UserProfile,
};
use duckify_player::{QueueSnapshot, RepeatMode, ShuffleMode};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// Most tracks of the last session's queue sent to another device.
const MAX_RESTORED: usize = 100;

/// UI dobija kopiju posle svake promene (dok pesma svira i 4 puta u sekundi), pa su
/// velike kolekcije u `Arc`: kopija je tada jeftina bez obzira na broj pesama.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppState {
    pub session: SessionStatus,
    pub api_key: ApiKeyState,
    /// What plays now, here or on another device of the account.
    pub playback: PlaybackState,
    pub refusal: Refusal,
    /// This computer's own playback while `playback` shows another device's.
    pub local: Option<Box<PlaybackState>>,
    /// `None` = the sleep timer is off, as it always is at startup.
    pub sleep: Option<Sleep>,
    pub queue: QueueSnapshot,
    /// What follows the track of the last session, until the player gets a queue.
    pub restored_next: Vec<TrackId>,
    pub search: SearchState,
    /// Newest first.
    pub recent_searches: Arc<Vec<RecentSearch>>,
    pub library: LibraryState,
    /// Poznati metapodaci pesama (za prikaz reda i "now playing").
    pub tracks: Arc<HashMap<TrackId, Track>>,
    /// How far podcast episodes were heard.
    pub episodes: Arc<HashMap<TrackId, EpisodeProgress>>,
    /// Poruke za korisnika (najnovije na kraju, najviše `MAX_NOTICES`).
    pub notices: Vec<Notice>,
    /// Brojač za ID poruka (raste stalno, i kad se sve poruke uklone).
    pub notice_seq: u64,
}

impl AppState {
    /// `playback` is that of another device of the account.
    pub fn plays_elsewhere(&self) -> bool {
        self.local.is_some()
    }

    /// `track` and what follows it in Duckify's queue, for another device.
    pub(crate) fn queue_from(&self, track: TrackId) -> Vec<TrackId> {
        let mut tracks = self.queue.from_track(track);
        if self.queue.current.is_none() {
            tracks.extend(self.restored_next.iter().cloned());
            tracks.truncate(MAX_RESTORED);
        }
        tracks
    }

    /// An album that is somewhere on screen.
    pub fn album(&self, id: &AlbumId) -> Option<&Album> {
        let l = &self.library;
        let saved = [&l.saved_albums, &l.saved_shows].into_iter();
        let saved = saved.filter_map(|l| l.loaded()).flat_map(|a| a.iter());
        let open = l.open.iter().filter_map(|o| o.album.as_ref());
        let of_artist = l.artist.iter().flat_map(|p| [&p.albums, &p.singles]);
        let of_artist = of_artist.filter_map(|r| r.list.loaded());
        let found = self.search.results.iter();
        let found = found.flat_map(|r| r.albums.items.iter().chain(&r.shows.items));
        saved
            .chain(open)
            .chain(of_artist.flat_map(|a| a.iter()))
            .chain(l.new_releases.iter())
            .chain(l.recently_played.iter().filter_map(|p| match &p.list {
                PlayedList::Album(a) => Some(a),
                _ => None,
            }))
            .chain(found)
            .find(|a| a.id == *id)
    }

    /// An artist that is somewhere on screen.
    pub fn artist(&self, id: &ArtistId) -> Option<&Artist> {
        let l = &self.library;
        let followed = l.followed.loaded().into_iter().flat_map(|a| a.iter());
        let open = l.artist.iter().filter_map(|p| p.artist.loaded());
        let profiles = l.artist.iter().filter_map(|p| p.profile.as_ref());
        let found = self.search.results.iter().flat_map(|r| &r.artists.items);
        followed
            .chain(open)
            .chain(profiles.flat_map(|p| &p.similar))
            .chain(l.top_artists.iter())
            .chain(l.recently_played.iter().filter_map(|p| match &p.list {
                PlayedList::Artist(a) => Some(a),
                _ => None,
            }))
            .chain(found)
            .find(|a| a.id == *id)
    }

    /// Playback of the player on this computer.
    pub(crate) fn local_mut(&mut self) -> &mut PlaybackState {
        self.local.as_deref_mut().unwrap_or(&mut self.playback)
    }

    /// Metapodaci trenutne pesme, ako su poznati.
    pub fn current_track(&self) -> Option<&Track> {
        self.playback
            .track
            .as_ref()
            .and_then(|id| self.tracks.get(id))
    }
}

/// Whether the player turned out to play nothing for this account.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Refusal {
    #[default]
    No,
    /// The user has not been asked about another player yet.
    Unanswered,
    Answered,
}

/// When the sleep timer pauses the music.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepTimer {
    /// This long after it is set.
    Minutes(u32),
    /// When the track that plays ends.
    EndOfTrack,
}

/// The sleep timer that runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sleep {
    pub timer: SleepTimer,
    /// Rounded up; `None` for `EndOfTrack`.
    pub minutes_left: Option<u32>,
}

pub const MAX_NOTICES: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub id: u64,
    pub text: String,
    /// Short confirmation (liked, added to playlist): a small toast that leaves quickly.
    pub brief: bool,
    /// The message has an "Undo" button, for this change (`AppHandle::undo_removal`).
    pub undo: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SessionStatus {
    #[default]
    LoggedOut,
    /// `Some` while the login waits for the user in the browser.
    LoggingIn(Option<BrowserPrompt>),
    LoggedIn(UserProfile),
    /// Logged out because the login failed or expired.
    Failed(AuthError),
    LoggingOut,
    /// Logged out here, but the saved login could not be removed: the next start
    /// would log in again.
    LogoutFailed(String),
}

/// The user's own API key for the Web API.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApiKeyState {
    /// `None` until a login ends.
    pub key: Option<ApiKey>,
    /// Address to be entered on Spotify's page when the key is created.
    pub redirect_uri: String,
    pub check: KeyCheck,
}

/// A new API key on its way to being used.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum KeyCheck {
    #[default]
    Idle,
    /// Being checked; `Some` while that waits for the user in the browser.
    Waiting(Option<BrowserPrompt>),
    Failed(AuthError),
    /// It works and is in use.
    Done,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PlaybackStatus {
    #[default]
    Idle,
    Loading,
    Playing,
    Paused,
    Buffering,
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackState {
    pub status: PlaybackStatus,
    pub track: Option<TrackId>,
    pub position: Duration,
    pub duration: Option<Duration>,
    pub volume: f32,
    pub shuffle: ShuffleMode,
    pub repeat: RepeatMode,
    pub device: Option<String>,
    /// Kvalitet trenutne pesme (format i protok), ako je poznat.
    pub quality: Option<AudioQuality>,
}

impl Default for PlaybackState {
    fn default() -> Self {
        Self {
            status: PlaybackStatus::Idle,
            track: None,
            position: Duration::ZERO,
            duration: None,
            volume: 1.0,
            shuffle: ShuffleMode::Off,
            repeat: RepeatMode::Off,
            device: None,
            quality: None,
        }
    }
}

impl PlaybackState {
    pub fn is_playing(&self) -> bool {
        matches!(
            self.status,
            PlaybackStatus::Playing | PlaybackStatus::Buffering | PlaybackStatus::Loading
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchState {
    pub query: String,
    pub loading: bool,
    pub results: Option<SearchResults>,
    pub error: Option<SearchFailure>,
    /// The query is a link and leads to this page. `results` hold it too.
    pub opens: Option<RecentSearch>,
    /// The query is a link that cannot be opened.
    pub link_problem: Option<LinkProblem>,
}

/// Why there are no results, and when it makes sense to search again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchFailure {
    pub error: CatalogError,
    pub again: SearchAgain,
}

/// When a failed search may be repeated. Before that Spotify would refuse it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchAgain {
    /// As soon as the user wants.
    Now,
    /// The user may repeat it from then on.
    After(SystemTime),
    /// It repeats by itself then.
    ByItself(SystemTime),
}

/// Why a link to Spotify does not open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkProblem {
    /// It is not there, or not for this account.
    Missing,
    /// One of Spotify's own playlists: the Web API does not give them.
    SpotifysPlaylist,
    /// Not a page that Duckify has.
    Unsupported,
}

/// How far a podcast episode was heard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EpisodeProgress {
    pub position: Duration,
    /// To its end; it starts from the beginning the next time.
    pub finished: bool,
}

/// Something the user searched for, or opened from the results.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RecentSearch {
    Query(String),
    Track(Box<Track>),
    Album(Album),
    Artist(Artist),
    Playlist(Playlist),
}

impl RecentSearch {
    /// The same thing, whatever else is known about it.
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Query(a), Self::Query(b)) => a.to_lowercase() == b.to_lowercase(),
            (Self::Track(a), Self::Track(b)) => a.id == b.id,
            (Self::Album(a), Self::Album(b)) => a.id == b.id,
            (Self::Artist(a), Self::Artist(b)) => a.id == b.id,
            (Self::Playlist(a), Self::Playlist(b)) => a.id == b.id,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Loadable<T> {
    #[default]
    NotLoaded,
    Loading,
    Loaded(T),
    Failed(String),
}

impl<T> Loadable<T> {
    pub fn loaded(&self) -> Option<&T> {
        match self {
            Self::Loaded(t) => Some(t),
            _ => None,
        }
    }
}

/// Odakle dolazi otvorena lista pesama.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListSource {
    Playlist(PlaylistId),
    Album(AlbumId),
    Saved,
}

/// The page a closed window showed. Its data stays when memory is freed, so the window
/// opens again as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeptPage {
    List(ListSource),
    Artist(ArtistId),
    Search,
}

/// The page on screen when the user asks for everything on it again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenPage {
    Home,
    Library,
    List(ListSource),
    Artist(ArtistId),
    Search,
    /// Nothing on it comes from Spotify.
    Other,
}

/// Lista pesama otvorena na ekranu (plejlista, album, omiljene). Puni se po stranicama.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackList {
    pub source: ListSource,
    pub title: Option<String>,
    /// The album itself, when the list is one (known once it is read from the server).
    pub album: Option<Album>,
    pub tracks: Arc<Vec<Track>>,
    pub total: u32,
    pub complete: bool,
    pub error: Option<String>,
    /// Prikazuje se keširana verzija dok se sveža učitava u pozadini.
    pub refreshing: bool,
}

impl TrackList {
    /// Prazna lista koja se tek učitava.
    pub fn empty(source: ListSource, title: Option<String>) -> Self {
        Self {
            source,
            title,
            album: None,
            tracks: Arc::default(),
            total: 0,
            complete: false,
            error: None,
            refreshing: false,
        }
    }
}

/// An artist's page. Its parts load separately, so each has its own state.
#[derive(Clone, Debug, PartialEq)]
pub struct ArtistPage {
    pub id: ArtistId,
    pub artist: Loadable<Artist>,
    /// Songs loaded so far.
    pub songs: Loadable<Arc<Vec<Track>>>,
    /// Where to look for more songs (`None` = all are here).
    pub more_songs: Option<PageReq>,
    pub loading_songs: bool,
    pub albums: Releases,
    pub singles: Releases,
    /// `None` until known, and when it can't be had: it is only an extra.
    pub profile: Option<Arc<ArtistProfile>>,
}

/// One list of an artist's releases, loaded page by page.
#[derive(Clone, Debug, PartialEq)]
pub struct Releases {
    /// Those loaded so far.
    pub list: Loadable<Arc<Vec<Album>>>,
    /// How many there are on the server.
    pub total: u32,
    /// Where the next page starts (`None` = all are here).
    pub more: Option<PageReq>,
    pub loading_more: bool,
}

impl Releases {
    pub fn loading() -> Self {
        Self {
            list: Loadable::Loading,
            total: 0,
            more: None,
            loading_more: false,
        }
    }
}

impl ArtistPage {
    /// Nothing is known yet; everything is being loaded.
    pub fn loading(id: ArtistId) -> Self {
        Self {
            id,
            artist: Loadable::Loading,
            songs: Loadable::Loading,
            more_songs: None,
            loading_songs: false,
            albums: Releases::loading(),
            singles: Releases::loading(),
            profile: None,
        }
    }

    pub fn releases(&self, kind: ReleaseKind) -> &Releases {
        match kind {
            ReleaseKind::Albums => &self.albums,
            ReleaseKind::Singles => &self.singles,
        }
    }

    pub(crate) fn releases_mut(&mut self, kind: ReleaseKind) -> &mut Releases {
        match kind {
            ReleaseKind::Albums => &mut self.albums,
            ReleaseKind::Singles => &mut self.singles,
        }
    }
}

/// Poslednja cela verzija liste (u memoriji i na disku), za trenutni prikaz.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CachedList {
    pub title: Option<String>,
    #[serde(default)]
    pub album: Option<Album>,
    pub tracks: Arc<Vec<Track>>,
    pub total: u32,
    /// Dokle je lista pročitana na serveru. Više od `tracks.len()` kad je servis
    /// preskočio stavke koje ne postoje.
    #[serde(default)]
    pub scanned: u32,
    /// Kad je lista poslednji put cela preuzeta (ms od UNIX epohe); 0 = zastarela.
    #[serde(default)]
    pub fetched_at_ms: u64,
    /// Server version of the list when it was fetched (playlist `snapshot_id`,
    /// or total + newest track for liked songs). Same version = no refetch.
    #[serde(default)]
    pub version: Option<String>,
    /// Its songs say when they were added. Those saved by older versions do not.
    #[serde(default)]
    pub dated: bool,
    /// Episodes are in it too. Older versions left them out.
    #[serde(default)]
    pub episodes: bool,
}

/// The playlist list as saved on disk.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CachedPlaylists {
    /// Account it belongs to, if known.
    pub owner: Option<UserId>,
    pub list: Vec<Playlist>,
}

impl CachedList {
    /// Odakle kreće sledeća stranica.
    pub fn next_offset(&self) -> u32 {
        self.scanned.max(self.tracks.len() as u32)
    }

    pub fn is_complete(&self) -> bool {
        self.next_offset() >= self.total
    }
}

/// Playlists Spotify makes for the user; empty until known.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HomeShelves {
    pub made_for_you: Vec<Playlist>,
    pub top_mixes: Vec<Playlist>,
}

impl HomeShelves {
    pub fn iter(&self) -> impl Iterator<Item = &Playlist> {
        self.made_for_you.iter().chain(&self.top_mixes)
    }
}

/// An album, podcast, artist or playlist, or Liked Songs, with what its card shows.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PlayedList {
    Album(Album),
    Artist(Artist),
    Playlist(Playlist),
    Saved,
}

/// Something the user listened to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Played {
    pub list: PlayedList,
    /// The last song heard from it, if it is known.
    pub track: Option<TrackId>,
}

/// Whether the login allows something that not every login does
/// ([`Permission`](duckify_domain::ports::Permission)).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Access {
    #[default]
    Unknown,
    Allowed,
    Needed,
    /// The user wants to do something that needs it: ask whether to open the browser.
    Asking,
    /// Waiting for the user in the browser, once its page is known.
    Waiting(Option<BrowserPrompt>),
    Failed(AuthError),
}

/// Some of the songs to be added to a playlist are in it already: add them again?
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddQuestion {
    pub playlist: PlaylistId,
    /// Of the playlist.
    pub name: String,
    /// All that were to be added; none is yet.
    pub tracks: Vec<TrackId>,
    /// Those of them that are in the playlist.
    pub there: Vec<TrackId>,
    /// `false` = they are there only on other releases, so they may be other songs.
    pub certain: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LibraryState {
    pub playlists: Loadable<Vec<Playlist>>,
    pub open: Option<TrackList>,
    /// The artist opened last.
    pub artist: Option<ArtistPage>,
    /// Most listened first; empty until known.
    pub top_artists: Arc<Vec<Artist>>,
    /// Most played first; empty until known.
    pub top_songs: Arc<Vec<Track>>,
    pub shelves: Arc<HomeShelves>,
    /// Of the artists the user follows, newest first; empty until known.
    pub new_releases: Arc<Vec<Album>>,
    /// The last one first; empty until known.
    pub recently_played: Arc<Vec<Played>>,
    /// Albums in the library, saved last first.
    pub saved_albums: Loadable<Arc<Vec<Album>>>,
    /// Podcasts the user follows, followed last first.
    pub saved_shows: Loadable<Arc<Vec<Album>>>,
    /// Artists the user follows, by name.
    pub followed: Loadable<Arc<Vec<Artist>>>,
    pub follow_access: Access,
    /// The same for changing the covers of playlists.
    pub cover_access: Access,
    /// Omiljene pesme za koje znamo (iz liste omiljenih, provere ili izmene).
    pub liked: Arc<HashSet<TrackId>>,
    /// Songs wait for the answer whether to add them again, the oldest first.
    pub add_questions: Vec<AddQuestion>,
    /// Spotify Connect devices on the account (read when the device picker opens).
    pub connect: Loadable<Vec<duckify_domain::ConnectDevice>>,
}

impl LibraryState {
    /// One of the user's playlists, of those Spotify makes for them, or of those played
    /// lately.
    pub fn playlist(&self, id: &PlaylistId) -> Option<&Playlist> {
        let own = self.playlists.loaded().into_iter().flatten();
        let played = self.recently_played.iter().filter_map(|p| match &p.list {
            PlayedList::Playlist(p) => Some(p),
            _ => None,
        });
        own.chain(self.shelves.iter())
            .chain(played)
            .find(|p| p.id == *id)
    }

    /// The album is saved, or the podcast followed.
    pub fn has_album(&self, id: &AlbumId) -> bool {
        let list = if id.is_show() {
            &self.saved_shows
        } else {
            &self.saved_albums
        };
        let saved = list.loaded();
        saved.is_some_and(|all| all.iter().any(|a| a.id == *id))
    }

    pub fn follows(&self, id: &ArtistId) -> bool {
        let followed = self.followed.loaded();
        followed.is_some_and(|all| all.iter().any(|a| a.id == *id))
    }
}
