//! Songs that go well with what is playing.

use crate::{AlbumId, ArtistId, CatalogError, PlaylistId, Track, TrackId};
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;

/// What the suggestions should go with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecommendationSource {
    Playlist(PlaylistId),
    Album(AlbumId),
    Artist(ArtistId),
    SavedTracks,
    /// No list behind it: only the seeds count.
    Tracks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecommendationRequest {
    pub source: RecommendationSource,
    /// Songs that set the direction, the most important first.
    pub seeds: Vec<TrackId>,
    /// Never suggested (already in the list or offered before).
    pub exclude: HashSet<TrackId>,
    pub limit: usize,
}

/// What a radio is made around.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RadioSeed {
    Track(TrackId),
    Album(AlbumId),
    Artist(ArtistId),
    Playlist(PlaylistId),
}

pub type RecommendationsFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<Track>, CatalogError>> + Send + 'a>>;

/// Boxed future, unlike the other async ports: the app keeps it as `dyn`, since not
/// every setup has a source of suggestions.
pub trait Recommendations: Send + Sync {
    /// At most `limit` different playable songs, none of them a seed or excluded.
    /// Empty when there is nothing to suggest.
    fn recommend(&self, request: RecommendationRequest) -> RecommendationsFuture<'_>;

    /// At most `limit` different playable songs similar to `seed`, in the order they
    /// should play; a seed that is a song is not among them. Empty when there are none.
    fn radio(&self, seed: RadioSeed, limit: usize) -> RecommendationsFuture<'_>;
}
