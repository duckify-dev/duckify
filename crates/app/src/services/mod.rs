//! Servisi (Actor model): svaki je tokio task sa svojim `mpsc` inbox-om.
//! Nema deljenog `Mutex<State>`; rezultati idu na `EventBus` kao `Action`.

pub mod artist_service;
pub mod autoplay_service;
pub mod collection_service;
pub mod connect_service;
mod disk;
mod episodes;
pub mod home_service;
pub mod library;
pub mod player_service;
mod player_session;
pub mod radio_service;
pub mod recent_searches_service;
pub mod recently_played_service;
pub mod search_service;
pub mod session_service;
pub mod sleep_service;
mod smart_shuffle;
mod support;

pub use artist_service::{ArtistRequest, ArtistService};
pub use autoplay_service::AutoplayService;
pub use collection_service::{Change, CollectionRequest, CollectionService};
pub use connect_service::{ConnectRequest, ConnectService};
pub use home_service::HomeService;
pub use library::{LibraryRequest, LibraryService, ListCache, PlaylistMove};
pub use player_service::PlayerService;
pub use radio_service::{Radio, RadioService};
pub use recent_searches_service::{RecentRequest, RecentSearchesService};
pub use recently_played_service::RecentlyPlayedService;
pub use search_service::SearchService;
pub use session_service::{ClearHook, KeepApiKey, SessionRequest, SessionService};
pub use sleep_service::SleepService;
