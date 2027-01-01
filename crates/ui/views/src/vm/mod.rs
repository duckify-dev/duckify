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
mod home_layout;
mod library;
mod list_view;
mod now_playing;
mod played;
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
pub use collection::{
    album_card, followed_artists, saved_albums, saved_shows, CollectionVm, LibraryTab,
};
pub use duplicates::{AddAgainVm, DuplicateRow, DuplicateSearch, DuplicatesVm, Fate};
pub use equalizer::{EqMatch, EqNameProblem, EqProfile, EqProfiles, EQ_PRESETS};
pub use home_layout::{HomeLayout, HomeSection, SectionDrag};
pub use library::{Folder, LibraryLayout, PlaylistPlace};
pub use list_view::{ListView, Sort, SortBy};
pub use now_playing::NowPlayingVm;
pub use played::{recently_played, PlayedCard, PlayedItem};
pub use player_choice::{PlayerCard, PlayerChoiceVm};
pub use playlist_drag::{DragOver, PlaylistDrag};
pub use queue::{QueueEntry, QueueVm};
pub use route::{History, Route};
pub use search::{FailureText, SearchItem, SearchVm};
pub use settings::{AccountAction, SettingsVm};
pub use share::ShareLink;
pub use sidebar::{LibraryEntry, NavEntry, NavSection, PinDrag, PlaylistEntry, SidebarVm};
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

/// The page of the song's album or of the episode's podcast; local files (empty ID) have
/// none.
pub fn album_route(t: &Track) -> Option<Route> {
    let id = &t.album.as_ref()?.id;
    (!id.as_str().is_empty()).then(|| Route::Album(id.clone()))
}

/// "2026-12-01" as people write it: "1 Dec 2026". `None` if it is not a whole date.
pub fn date(iso: &str) -> Option<String> {
    let mut parts = iso.get(..10)?.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    let months = duckify_i18n::t("date.months");
    let month = months
        .split_whitespace()
        .nth(month.parse::<usize>().ok()?.checked_sub(1)?)?;
    let day = day.trim_start_matches('0');
    Some(duckify_i18n::tf(
        "date.day",
        &[("day", &day), ("month", &month), ("year", &year)],
    ))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_dates_are_written_out() {
        let first = date("2026-12-01").unwrap();
        assert!(first.starts_with('1') && first.contains("2026"), "{first}");
        for other in ["", "2026", "2026-12", "2026-13-01", "2026-00-01"] {
            assert_eq!(date(other), None);
        }
    }
}
