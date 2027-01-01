//! `App` i `AppBuilder`: sastavljanje servisa (Dependency Injection preko konstruktora).

use crate::bus::EventBus;
use crate::error::AppError;
use crate::handle::AppHandle;
use crate::services::{
    ArtistService, AutoplayService, ClearHook, CollectionService, ConnectService, HomeService,
    KeepApiKey, LibraryService, ListCache, PlayerService, RadioService, RecentSearchesService,
    RecentlyPlayedService, SearchService, SessionService, SleepService,
};
use crate::store::spawn_store;
use duckify_domain::ports::{
    AlbumReader, ArtistProfiles, ArtistReader, AudioCapture, AudioSink, AuthProvider,
    CatalogSearch, Collection, ConnectDevices, KeyValueStore, PersonalPlaylists, PlayHistory,
    PlaylistReader, PlaylistWriter, Recommendations, RemotePlayer, SavedTracks, ShortLinks,
    TopItems, TrackReader, TrackSource,
};
use duckify_player::{Player, PlayerConfig};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Svi portovi kataloga zajedno. Svaki servis ipak traži samo ono što mu treba.
pub trait Catalog:
    CatalogSearch
    + TrackReader
    + AlbumReader
    + ArtistReader
    + PlaylistReader
    + PlaylistWriter
    + SavedTracks
    + Collection
    + TopItems
    + PlayHistory
    + ConnectDevices
    + 'static
{
}

impl<T> Catalog for T where
    T: CatalogSearch
        + TrackReader
        + AlbumReader
        + ArtistReader
        + PlaylistReader
        + PlaylistWriter
        + SavedTracks
        + Collection
        + TopItems
        + PlayHistory
        + ConnectDevices
        + 'static
{
}

pub struct AppBuilder<S, O, C, A> {
    source: S,
    output: O,
    catalog: Arc<C>,
    auth: Arc<A>,
    player: PlayerConfig,
    search_debounce: Duration,
    store: Option<Arc<dyn KeyValueStore>>,
    remote: Option<Remote>,
    recommendations: Option<Arc<dyn Recommendations>>,
    personal: Option<Arc<dyn PersonalPlaylists>>,
    profiles: Option<Arc<dyn ArtistProfiles>>,
    short_links: Option<Arc<dyn ShortLinks>>,
    clear_api_cache: Option<ClearHook>,
    keep_api_key: Option<KeepApiKey>,
}

/// Gives the current name of a player in Spotify Connect; the user may change it.
pub type DeviceName = Arc<dyn Fn() -> String + Send + Sync>;

/// Another program that plays instead of the `TrackSource`.
struct Remote {
    player: Box<dyn RemotePlayer>,
    capture: Option<Box<dyn AudioCapture>>,
    device_name: DeviceName,
}

impl<S, O, C, A> AppBuilder<S, O, C, A>
where
    S: TrackSource + 'static,
    O: AudioSink + 'static,
    C: Catalog,
    A: AuthProvider + 'static,
{
    pub fn player_config(mut self, cfg: PlayerConfig) -> Self {
        self.player = cfg;
        self
    }

    pub fn search_debounce(mut self, d: Duration) -> Self {
        self.search_debounce = d;
        self
    }

    /// Trajni keš (disk): liste za trenutni prikaz i sesija plejera.
    pub fn store(mut self, store: Arc<dyn KeyValueStore>) -> Self {
        self.store = Some(store);
        self
    }

    /// Plays through another program; the source is then not used. `device_name` is
    /// its name in Spotify Connect, by which it is marked as this computer in the list
    /// of devices.
    pub fn remote_player(
        mut self,
        player: Box<dyn RemotePlayer>,
        capture: Option<Box<dyn AudioCapture>>,
        device_name: DeviceName,
    ) -> Self {
        self.remote = Some(Remote {
            player,
            capture,
            device_name,
        });
        self
    }

    /// Where suggested songs come from; without it nothing is suggested.
    pub fn recommendations(mut self, source: Arc<dyn Recommendations>) -> Self {
        self.recommendations = Some(source);
        self
    }

    /// Where the playlists Spotify makes for the user come from; without it Home has none.
    pub fn personal_playlists(mut self, source: Arc<dyn PersonalPlaylists>) -> Self {
        self.personal = Some(source);
        self
    }

    /// Where biographies and similar artists come from; without it artists have none.
    pub fn artist_profiles(mut self, source: Arc<dyn ArtistProfiles>) -> Self {
        self.profiles = Some(source);
        self
    }

    /// Finds where short links lead; without it they do not open.
    pub fn short_links(mut self, links: Arc<dyn ShortLinks>) -> Self {
        self.short_links = Some(links);
        self
    }

    /// Clears the Web API cache, which the app can't see: after a logout, and when
    /// memory is freed.
    pub fn clear_api_cache(mut self, f: ClearHook) -> Self {
        self.clear_api_cache = Some(f);
        self
    }

    /// Saves an API key that turned out to work.
    pub fn keep_api_key(mut self, f: KeepApiKey) -> Self {
        self.keep_api_key = Some(f);
        self
    }

    /// Pokreće plejer i servise. Mora se zvati unutar tokio runtime-a.
    pub fn build(self) -> Result<App, AppError> {
        tokio::runtime::Handle::try_current().map_err(|_| AppError::NoRuntime)?;
        let bus = EventBus::new();
        let (state, store_task) = spawn_store(&bus);

        let own_device = self.remote.as_ref().map(|r| r.device_name.clone());
        let (player, player_events) = match self.remote {
            Some(r) => Player::spawn_remote(r.player, r.capture, self.output, self.player)?,
            None => Player::spawn(self.source, self.output, self.player)?,
        };
        let (player_tx, player_rx) = mpsc::unbounded_channel();
        let (search_tx, search_rx) = mpsc::unbounded_channel();
        let (radio_tx, radio_rx) = mpsc::unbounded_channel();
        let (recent_tx, recent_rx) = mpsc::unbounded_channel();
        let (library_tx, library_rx) = mpsc::unbounded_channel();
        let (connect_tx, connect_rx) = mpsc::unbounded_channel();
        let (artist_tx, artist_rx) = mpsc::unbounded_channel();
        let (collection_tx, collection_rx) = mpsc::unbounded_channel();
        let (session_tx, session_rx) = mpsc::unbounded_channel();
        let (sleep_tx, sleep_rx) = mpsc::unbounded_channel();

        let player_service = PlayerService::new(
            player_rx,
            player.handle(),
            player_events,
            self.catalog.clone(),
            bus.clone(),
            self.store.clone(),
        )?
        .recommendations(self.recommendations.clone());
        // Before the player's events start to flow.
        let autoplay = AutoplayService::new(
            player_tx.clone(),
            state.clone(),
            bus.clone(),
            self.catalog.clone(),
            self.recommendations.clone(),
            own_device.is_some(),
        );
        let tasks = vec![
            store_task,
            tokio::spawn(autoplay.run()),
            tokio::spawn(player_service.run()),
            tokio::spawn(
                RadioService::new(
                    radio_rx,
                    player_tx.clone(),
                    bus.clone(),
                    self.recommendations.clone(),
                )
                .run(),
            ),
            tokio::spawn(SleepService::new(sleep_rx, player_tx.clone(), bus.clone()).run()),
            tokio::spawn(
                SearchService::new(
                    search_rx,
                    self.catalog.clone(),
                    bus.clone(),
                    self.search_debounce,
                    state.clone(),
                )
                .short_links(self.short_links)
                .run(),
            ),
            tokio::spawn(
                RecentSearchesService::new(recent_rx, bus.clone(), self.store.clone()).run(),
            ),
            tokio::spawn(
                LibraryService::new(
                    library_rx,
                    self.catalog.clone(),
                    bus.clone(),
                    ListCache::new(self.store.clone()),
                )
                .personal_playlists(self.personal.clone())
                .run(),
            ),
            tokio::spawn(
                ConnectService::new(
                    connect_rx,
                    self.catalog.clone(),
                    bus.clone(),
                    player_tx.clone(),
                    own_device,
                )
                .run(),
            ),
            tokio::spawn(
                ArtistService::new(
                    artist_rx,
                    self.catalog.clone(),
                    bus.clone(),
                    self.store.clone(),
                )
                .profiles(self.profiles)
                .run(),
            ),
            tokio::spawn(
                CollectionService::new(
                    collection_rx,
                    self.catalog.clone(),
                    bus.clone(),
                    self.store.clone(),
                )
                .run(),
            ),
            tokio::spawn(
                HomeService::new(
                    self.catalog.clone(),
                    self.personal,
                    bus.clone(),
                    self.store.clone(),
                )
                .run(),
            ),
            tokio::spawn(
                RecentlyPlayedService::new(
                    self.catalog.clone(),
                    state.clone(),
                    bus.clone(),
                    self.store.clone(),
                )
                .run(),
            ),
            tokio::spawn(
                SessionService::new(
                    session_rx,
                    self.auth,
                    bus.clone(),
                    self.clear_api_cache.clone(),
                    self.keep_api_key,
                )
                .run(),
            ),
        ];

        let handle = AppHandle {
            player: player_tx,
            search: search_tx,
            radio: radio_tx,
            recent: recent_tx,
            library: library_tx,
            connect: connect_tx,
            artist: artist_tx,
            collection: collection_tx,
            session: session_tx,
            sleep: sleep_tx,
            state,
            bus,
            suggests: self.recommendations.is_some(),
            clear_api_cache: self.clear_api_cache,
            mute_volume: Arc::default(),
            reloaded: Arc::default(),
        };
        Ok(App {
            handle,
            player: Some(player),
            tasks,
        })
    }
}

/// Pokrenuta aplikacija. Kad se ispusti, gase se servisi i plejer.
pub struct App {
    handle: AppHandle,
    player: Option<Player>,
    tasks: Vec<JoinHandle<()>>,
}

impl App {
    pub fn builder<S, O, C, A>(
        source: S,
        output: O,
        catalog: Arc<C>,
        auth: Arc<A>,
    ) -> AppBuilder<S, O, C, A> {
        AppBuilder {
            source,
            output,
            catalog,
            auth,
            player: PlayerConfig::default(),
            search_debounce: Duration::from_millis(250),
            store: None,
            remote: None,
            recommendations: None,
            personal: None,
            profiles: None,
            short_links: None,
            clear_api_cache: None,
            keep_api_key: None,
        }
    }

    pub fn handle(&self) -> AppHandle {
        self.handle.clone()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
        drop(self.player.take());
    }
}
