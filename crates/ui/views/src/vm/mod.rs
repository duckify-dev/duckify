//! View modeli: čiste projekcije `AppState` + UI stanja u podatke za crtanje.
//!
//! Nemaju GPUI zavisnost, pa se testiraju bez prozora. `ShellVm` (Entity) ih pravi
//! pri svakom crtanju iz poslednjeg stanja.

mod api_key;
mod artist;
mod auth;
mod collection;
mod duplicates;
mod equalizer;
mod library;
mod list_view;
mod now_playing;
mod player_choice;
mod playlist_drag;
mod queue;
mod route;
mod search;
mod settings;
mod share;
mod sidebar;
mod soloist;
mod track_list;
mod update;
mod words;

pub use api_key::{key_line, ApiKeyPrompt, ApiKeyVm, KeyFormVm, KeyWaitVm, DASHBOARD};
pub use artist::{AlbumCard, ArtistCard, ArtistVm, Biography, MixCard, PartStatus, ReleasesVm};
pub use auth::{failure_title, retry_label, AuthAction, AuthDialog, AuthDialogVm, AuthTone};
pub use collection::{album_card, followed_artists, saved_albums, CollectionVm, LibraryTab};
pub use duplicates::{AddAgainVm, DuplicateRow, DuplicateSearch, DuplicatesVm, Fate};
pub use equalizer::{EqMatch, EqNameProblem, EqProfile, EqProfiles, EQ_PRESETS};
pub use library::{Folder, LibraryLayout, PlaylistPlace};
pub use list_view::{ListView, Sort, SortBy};
pub use now_playing::NowPlayingVm;
pub use player_choice::{PlayerCard, PlayerChoiceVm};
pub use playlist_drag::{DragOver, PlaylistDrag};
pub use queue::{QueueEntry, QueueVm};
pub use route::{History, Route};
pub use search::{SearchItem, SearchVm};
pub use settings::{AccountAction, SettingsVm};
pub use share::ShareLink;
pub use sidebar::{LibraryEntry, NavEntry, NavSection, PlaylistEntry, SidebarVm};
pub use soloist::{SetupAction, SetupDialog, SetupDialogVm, SoloistSetup};
pub use track_list::{track_row, TrackListVm};
pub use update::{update_line, UpdateAction, UpdateDialogVm, UpdateLine, UpdatePrompt};
pub use words::Words;

use duckify_domain::{best_image, Image, Track};

/// Mali omot (redovi, sidebar, traka): Spotify nudi 64 px.
pub const COVER_SMALL: u32 = 64;
/// Srednji (kartice na početnoj).
pub const COVER_MEDIUM: u32 = 300;
/// Veliki (zaglavlje liste, desni panel).
pub const COVER_LARGE: u32 = 600;

/// URL slike najbliže traženoj širini.
pub fn image_url(images: &[Image], min_width: u32) -> Option<String> {
    best_image(images, min_width).map(|i| i.url.clone())
}

/// The page of the song's album; local files have none (empty ID).
pub fn album_route(t: &Track) -> Option<Route> {
    let id = &t.album.as_ref()?.id;
    (!id.as_str().is_empty()).then(|| Route::Album(id.clone()))
}

/// What the drawn cover of a song is made from: its album, so that all its songs share one.
pub fn cover_seed(t: &Track) -> String {
    t.album
        .as_ref()
        .map_or_else(|| t.id.to_string(), |a| a.id.to_string())
}

/// URL omota albuma pesme.
pub fn track_cover(t: &Track, min_width: u32) -> Option<String> {
    t.album
        .as_ref()
        .and_then(|a| image_url(&a.images, min_width))
}
