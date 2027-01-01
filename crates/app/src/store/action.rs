//! Akcije: jedini način da se promeni `AppState`.

use super::state::{
    Access, AddQuestion, ArtistPage, CachedList, EpisodeProgress, HomeShelves, KeptPage, KeyCheck,
    LinkProblem, ListSource, Loadable, OpenPage, Played, RecentSearch, SearchFailure,
    SessionStatus, Sleep,
};
use duckify_domain::ports::{ApiKey, Permission};
use duckify_domain::{Album, Artist, CatalogError, Page, Playlist, SearchResults, Track, TrackId};
use duckify_player::PlayerEvent;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Player(PlayerEvent),
    /// The sleep timer was set, went on by a minute, or ended (`None`).
    Sleep(Option<Sleep>),
    /// The device that was playing elsewhere is not active any more.
    ElsewhereGone,
    Session(SessionStatus),
    /// The API key as a login left it, or a new one.
    ApiKey {
        key: ApiKey,
        redirect_uri: String,
    },
    KeyCheck(KeyCheck),
    /// The user logged out: everything that belongs to the account goes away.
    SignedOut,
    /// The user was told that the player plays nothing for this account.
    RefusalAnswered,
    /// The player has stopped after a logout and holds no track any more.
    PlaybackCleared,
    SearchStarted {
        query: String,
    },
    SearchFinished {
        query: String,
        result: Result<SearchResults, SearchFailure>,
    },
    /// The wait that a failed search asked for is over.
    SearchAllowed {
        query: String,
    },
    /// The query was a link; this is where it leads.
    LinkFollowed {
        query: String,
        result: Result<RecentSearch, LinkProblem>,
    },
    /// The recent searches as they stand now.
    RecentSearches(Arc<Vec<RecentSearch>>),
    PlaylistsLoading,
    /// The playlist list saved by the last run, shown until the fresh one arrives.
    PlaylistsCached(Vec<Playlist>),
    /// Another account logged in: the lists on screen are not its own.
    LibraryCleared,
    ConnectLoading,
    ConnectLoaded(Result<Vec<duckify_domain::ConnectDevice>, CatalogError>),
    PlaylistsLoaded(Result<Vec<Playlist>, CatalogError>),
    /// Tracks taken out of a list on the server (the open list drops them).
    TracksRemoved {
        source: ListSource,
        tracks: Vec<duckify_domain::TrackId>,
    },
    /// Songs of a list stand in another order (the open list takes it over).
    TracksReordered {
        source: ListSource,
        tracks: std::sync::Arc<Vec<Track>>,
    },
    /// Removed songs are in the list again (the open list takes it over).
    TracksRestored {
        source: ListSource,
        tracks: std::sync::Arc<Vec<Track>>,
        added: u32,
    },
    /// Songs were taken out by their places (the open list takes over what is left).
    PlacesRemoved {
        source: ListSource,
        tracks: std::sync::Arc<Vec<Track>>,
        gone: u32,
    },
    /// Songs were not added, because they are in the playlist already.
    AskToAdd(AddQuestion),
    /// The first of these questions was answered.
    AddAnswered,
    PlaylistChanged {
        id: duckify_domain::PlaylistId,
        details: duckify_domain::PlaylistDetails,
    },
    /// A playlist has another picture.
    PlaylistCover {
        id: duckify_domain::PlaylistId,
        images: Vec<duckify_domain::Image>,
    },
    /// A playlist the user just created (shown at the top of the library).
    PlaylistCreated(Playlist),
    /// A playlist taken out of the library (gone from the sidebar and Home).
    PlaylistDeleted(duckify_domain::PlaylistId),
    ListOpened {
        source: ListSource,
        title: Option<String>,
        /// Poslednja cela verzija liste: prikazuje se odmah.
        cached: Option<CachedList>,
        /// Da li sveža verzija stiže iza keširane (keš je stariji od roka).
        refresh: bool,
    },
    /// The server reports the list has not changed: the cached version stays.
    ListUnchanged(ListSource),
    /// Naslov liste (i podaci o albumu) stigao posle otvaranja.
    ListTitle {
        source: ListSource,
        title: String,
        album: Option<Album>,
    },
    /// The artist page as it stands now (opened, or another part of it arrived).
    ArtistPage(ArtistPage),
    SavedAlbums(Loadable<Arc<Vec<Album>>>),
    /// How far these podcast episodes were heard.
    EpisodesHeard(Vec<(TrackId, EpisodeProgress)>),
    /// Podcasts the user follows.
    SavedShows(Loadable<Arc<Vec<Album>>>),
    FollowedArtists(Loadable<Arc<Vec<Artist>>>),
    Access(Permission, Access),
    /// The artists the user listens to the most.
    TopArtists(Arc<Vec<Artist>>),
    /// The songs the user plays the most.
    TopSongs(Arc<Vec<Track>>),
    /// The playlists Spotify makes for the user.
    HomeShelves(Arc<HomeShelves>),
    /// New albums of the artists the user follows.
    NewReleases(Arc<Vec<Album>>),
    /// What the user listened to lately, the last first.
    RecentlyPlayed(Arc<Vec<Played>>),
    ListPage {
        source: ListSource,
        /// Starts the list over; the others go after what is there.
        first: bool,
        page: Result<Page<Track>, CatalogError>,
    },
    /// Prikazuje poslednju pesmu iz prošle sesije (ne pušta se dok korisnik ne pritisne).
    Restored {
        track: duckify_domain::TrackId,
        position: std::time::Duration,
        /// The rest of its queue.
        next: Vec<duckify_domain::TrackId>,
    },
    /// Da li su pesme omiljene: posle izmene (odmah, pre odgovora servera),
    /// provere na serveru ili vraćanja izmene koja nije uspela.
    LikedState(Vec<(duckify_domain::TrackId, bool)>),
    /// Ceo skup omiljenih (iz liste omiljenih); zamenjuje dosadašnji.
    LikedAll(Vec<duckify_domain::TrackId>),
    /// Novi metapodaci pesama (za keš u stanju).
    TracksKnown(Vec<Track>),
    Notice(String),
    /// Short confirmation shown as a small toast.
    Toast(String),
    /// Songs are gone from a playlist, or could not be put back (`failed`). They can
    /// be put back with this number (`LibraryRequest::UndoRemoval`).
    Undoable {
        text: String,
        undo: u64,
        failed: bool,
    },
    DismissNotice(u64),
    /// No window is open: what the closed screens showed is let go, except this page.
    ScreensClosed(Option<KeptPage>),
    /// The user wants this page and the playlists read from Spotify again, however new
    /// they are. Each service reads its part; what is on screen stays until then.
    Reload(OpenPage),
}
