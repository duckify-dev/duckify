//! Aplikacioni sloj: use-case-ovi, koordinacija i jedinstveno stanje aplikacije.
//!
//! Tok podataka je jednosmeran:
//! ```text
//! UI → AppHandle (Facade) → servis (actor, mpsc inbox) → Player / katalog
//!    → Action na EventBus (Observer) → reduce(AppState, Action) → watch<AppState> → UI
//! ```
//! Stanje se menja samo kroz `store::reduce`.
//!
//! NE radi: crtanje, rad sa uređajem, mrežu direktno (sve ide kroz portove iz
//! `duckify-domain`), izbor konkretnih adaptera (to radi `bin/duckify`).

pub mod app;
pub mod bus;
pub mod error;
pub mod handle;
pub mod services;
pub mod store;

pub use app::{App, AppBuilder, Catalog, DeviceName};
pub use bus::EventBus;
pub use error::AppError;
pub use handle::{AddAnswer, AppHandle};
pub use services::{PlaylistMove, Radio};
pub use store::{
    reduce, Access, Action, AddQuestion, ApiKeyState, AppState, ArtistPage, EpisodeProgress,
    KeptPage, KeyCheck, LinkProblem, ListSource, Loadable, Notice, OpenPage, PlaybackState,
    PlaybackStatus, Played, PlayedList, RecentSearch, Refusal, Releases, SearchAgain,
    SearchFailure, SearchState, SessionStatus, Sleep, SleepTimer, TrackList,
};

pub use duckify_player::{
    PlayContext, PlayerCommand, PlayerConfig, QueueItem, QueueLocation, QueueSection, QueueSlot,
    QueueSnapshot, RepeatMode, ShuffleMode,
};
