//! Small things that more than one service needs.

use crate::store::Action;
use duckify_domain::ports::RecommendationSource;
use duckify_domain::{ArtistId, CatalogError, Track};
use duckify_player::PlayContext;
use tokio::time::Instant;

/// Waits for the moment; without one it waits forever.
pub(super) async fn wait_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// The message about something that did not work. `action` is the key of its name.
pub(super) fn failed(action: &str, error: &CatalogError) -> Action {
    Action::Notice(failed_text(action, error))
}

pub(super) fn failed_text(action: &str, error: &CatalogError) -> String {
    let action = duckify_i18n::t(action);
    duckify_i18n::tf("notice.failed", &[("action", &action), ("error", error)])
}

/// What songs similar to those that play are looked up by.
pub(super) fn source_of(context: &PlayContext) -> RecommendationSource {
    match context {
        PlayContext::None => RecommendationSource::Tracks,
        PlayContext::Album(id) => RecommendationSource::Album(id.clone()),
        PlayContext::Playlist(id) => RecommendationSource::Playlist(id.clone()),
        PlayContext::Artist(id) => RecommendationSource::Artist(id.clone()),
        PlayContext::SavedTracks => RecommendationSource::SavedTracks,
    }
}

/// The same for every release of a song, which each have an ID of their own.
pub(super) fn title_of(track: &Track) -> (String, Option<ArtistId>) {
    let artist = track.artists.first().map(|a| a.id.clone());
    (track.name.to_lowercase(), artist)
}
