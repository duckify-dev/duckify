//! Servisi (Actor model): svaki je tokio task sa svojim `mpsc` inbox-om.
//! Nema deljenog `Mutex<State>`; rezultati idu na `EventBus` kao `Action`.

pub mod artist_service;
pub mod autoplay_service;
pub mod collection_service;
pub mod home_service;
mod library_edits;
pub mod library_service;
pub mod player_service;
mod playlist_order;
mod playlist_undo;
pub mod radio_service;
pub mod recent_searches_service;
pub mod search_service;
pub mod session_service;
pub mod sleep_service;
mod smart_shuffle;

pub use artist_service::{ArtistRequest, ArtistService};
pub use autoplay_service::AutoplayService;
pub use collection_service::{Change, CollectionRequest, CollectionService};
pub use home_service::HomeService;
pub use library_service::{LibraryRequest, LibraryService, ListCache, PlaylistMove};
pub use player_service::PlayerService;
pub use radio_service::{Radio, RadioService};
pub use recent_searches_service::{RecentRequest, RecentSearchesService};
pub use search_service::SearchService;
pub use session_service::{ClearHook, SessionRequest, SessionService};
pub use sleep_service::SleepService;
