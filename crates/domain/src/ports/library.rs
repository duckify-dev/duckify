//! Biblioteka korisnika: plejliste i omiljene pesme.

use crate::{
    Album, AlbumId, Artist, ArtistId, CatalogError, Image, Page, PageReq, Playlist,
    PlaylistDetails, PlaylistId, Track, TrackId,
};
use std::future::Future;

pub trait PlaylistReader: Send + Sync {
    fn my_playlists(
        &self,
        page: PageReq,
    ) -> impl Future<Output = Result<Page<Playlist>, CatalogError>> + Send;
    fn playlist(
        &self,
        id: &PlaylistId,
    ) -> impl Future<Output = Result<Playlist, CatalogError>> + Send;
    fn tracks(
        &self,
        id: &PlaylistId,
        page: PageReq,
    ) -> impl Future<Output = Result<Page<Track>, CatalogError>> + Send;
    /// What stands at `count` places from `offset` on, as the service counts them.
    /// `None` is an item that [`tracks`](Self::tracks) leaves out (one that is gone); fewer
    /// than `count` come back at the end of the playlist.
    fn places(
        &self,
        id: &PlaylistId,
        offset: u32,
        count: u32,
    ) -> impl Future<Output = Result<Vec<Option<TrackId>>, CatalogError>> + Send;
    /// The current version of the playlist.
    fn snapshot(
        &self,
        id: &PlaylistId,
    ) -> impl Future<Output = Result<Option<String>, CatalogError>> + Send;
    /// Its picture as it is on the server right now.
    fn cover(
        &self,
        id: &PlaylistId,
    ) -> impl Future<Output = Result<Vec<Image>, CatalogError>> + Send;
}

/// The most bytes [`PlaylistWriter::set_cover`] takes.
pub const COVER_MAX_BYTES: usize = 190_000;

pub trait PlaylistWriter: Send + Sync {
    /// Creates an empty private playlist owned by the user.
    fn create(&self, name: &str) -> impl Future<Output = Result<Playlist, CatalogError>> + Send;
    fn add(
        &self,
        id: &PlaylistId,
        tracks: &[TrackId],
    ) -> impl Future<Output = Result<(), CatalogError>> + Send;
    /// Puts the tracks in at `at`, counted from 0 over all items, also those that are
    /// not songs; what stands there and below moves down.
    fn insert(
        &self,
        id: &PlaylistId,
        at: u32,
        tracks: &[TrackId],
    ) -> impl Future<Output = Result<(), CatalogError>> + Send;
    fn remove(
        &self,
        id: &PlaylistId,
        tracks: &[TrackId],
    ) -> impl Future<Output = Result<(), CatalogError>> + Send;
    /// Takes out what stands at these places and leaves other copies of it. They count
    /// like in [`insert`](Self::insert), in the playlist as it is when the request
    /// arrives, so `snapshot` has to be its current version. Gives the new one.
    fn remove_places(
        &self,
        id: &PlaylistId,
        places: &[u32],
        snapshot: &str,
    ) -> impl Future<Output = Result<Option<String>, CatalogError>> + Send;
    /// Only for the user's own playlists, like [`set_cover`](Self::set_cover).
    fn change_details(
        &self,
        id: &PlaylistId,
        details: &PlaylistDetails,
    ) -> impl Future<Output = Result<(), CatalogError>> + Send;
    /// Gives the playlist this JPEG for a picture. It may take the service a moment to
    /// show it. `Forbidden` when the login does not allow it; see
    /// [`Permission::Covers`](super::Permission::Covers).
    fn set_cover(
        &self,
        id: &PlaylistId,
        jpeg: &[u8],
    ) -> impl Future<Output = Result<(), CatalogError>> + Send;
    /// Moves the item at `from` in front of the one at `before` (the number of items =
    /// to the end). Both count from 0 over all items of version `snapshot`, also those
    /// that are not songs. Gives the new version.
    fn reorder(
        &self,
        id: &PlaylistId,
        from: u32,
        before: u32,
        snapshot: Option<&str>,
    ) -> impl Future<Output = Result<Option<String>, CatalogError>> + Send;
    /// Takes the playlist out of the user's library (Spotify's "delete": the
    /// owner unfollows it; the server keeps it for its other followers).
    fn unfollow(&self, id: &PlaylistId) -> impl Future<Output = Result<(), CatalogError>> + Send;
}

/// Omiljene ("lajkovane") pesme.
pub trait SavedTracks: Send + Sync {
    fn saved(
        &self,
        page: PageReq,
    ) -> impl Future<Output = Result<Page<Track>, CatalogError>> + Send;
    fn save(&self, ids: &[TrackId]) -> impl Future<Output = Result<(), CatalogError>> + Send;
    fn unsave(&self, ids: &[TrackId]) -> impl Future<Output = Result<(), CatalogError>> + Send;
    /// Za svaki ID da li je sačuvan; redosled odgovara `ids`.
    fn contains(
        &self,
        ids: &[TrackId],
    ) -> impl Future<Output = Result<Vec<bool>, CatalogError>> + Send;
}

/// Some of the artists the user follows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FollowedArtists {
    pub items: Vec<Artist>,
    pub total: u32,
    /// The last artist here, to continue after (`None` = no more).
    pub next: Option<ArtistId>,
}

/// Albums in the user's library, and the podcasts and artists they follow.
///
/// What concerns artists answers `Forbidden` when the login does not allow it; see
/// [`Permission::Following`](super::Permission::Following).
pub trait Collection: Send + Sync {
    /// Saved last first.
    fn saved_albums(
        &self,
        page: PageReq,
    ) -> impl Future<Output = Result<Page<Album>, CatalogError>> + Send;
    /// Podcasts the user follows, followed last first.
    fn saved_shows(
        &self,
        page: PageReq,
    ) -> impl Future<Output = Result<Page<Album>, CatalogError>> + Send;
    /// Also follows a podcast, or stops following it.
    fn set_album_saved(
        &self,
        id: &AlbumId,
        saved: bool,
    ) -> impl Future<Output = Result<(), CatalogError>> + Send;
    fn followed_artists(
        &self,
        after: Option<&ArtistId>,
    ) -> impl Future<Output = Result<FollowedArtists, CatalogError>> + Send;
    fn set_followed(
        &self,
        id: &ArtistId,
        followed: bool,
    ) -> impl Future<Output = Result<(), CatalogError>> + Send;
}

/// What the user listens to the most.
pub trait TopItems: Send + Sync {
    /// Most played first, over about the last six months.
    fn my_top_artists(
        &self,
        page: PageReq,
    ) -> impl Future<Output = Result<Page<Artist>, CatalogError>> + Send;

    /// Most played first, over about the last four weeks.
    fn my_top_songs(
        &self,
        page: PageReq,
    ) -> impl Future<Output = Result<Page<Track>, CatalogError>> + Send;
}

/// A list songs are played from.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PlayedFrom {
    Album(AlbumId),
    Playlist(PlaylistId),
    Artist(ArtistId),
    SavedTracks,
}

/// A song the account heard, on any of its devices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeardTrack {
    pub track: TrackId,
    /// `None` = by itself, or from something Duckify has no page for.
    pub from: Option<PlayedFrom>,
    /// As the service returns it: "2026-12-01T19:00:00.000Z".
    pub played_at: String,
}

/// What was played lately, as the service remembers it.
pub trait PlayHistory: Send + Sync {
    /// The last one first, without podcasts.
    fn heard_lately(&self) -> impl Future<Output = Result<Vec<HeardTrack>, CatalogError>> + Send;
}

/// What the account's active Connect device should do.
#[derive(Clone, Debug, PartialEq)]
pub enum ConnectCommand {
    Play,
    Pause,
    Next,
    Previous,
    Seek(std::time::Duration),
    /// 0.0 ..= 1.0
    SetVolume(f32),
    /// Plays these in place of what it has, from the start of the first one.
    PlayTracks(Vec<TrackId>),
    /// Plays this one after the current one.
    Enqueue(TrackId),
}

impl ConnectCommand {
    /// Whether sending it twice does the same as once.
    pub fn is_idempotent(&self) -> bool {
        !matches!(self, Self::Next | Self::Previous | Self::Enqueue(_))
    }
}

/// What the account's active device plays.
#[derive(Clone, Debug, PartialEq)]
pub struct DevicePlayback {
    pub device: Option<String>,
    pub track: TrackId,
    pub duration: Option<std::time::Duration>,
    pub playing: bool,
    pub position: std::time::Duration,
}

/// Spotify Connect: the account's other devices, moving playback to them and
/// controlling it there.
pub trait ConnectDevices: Send + Sync {
    fn devices(
        &self,
    ) -> impl Future<Output = Result<Vec<crate::ConnectDevice>, CatalogError>> + Send;
    /// `None` when no device is active, or it plays something Duckify cannot show.
    fn playback(&self)
        -> impl Future<Output = Result<Option<DevicePlayback>, CatalogError>> + Send;
    /// The track on the active device and what follows it there. Spotify gives only the
    /// next 20 or so, and does not say which of them were queued by hand.
    fn device_queue(
        &self,
    ) -> impl Future<Output = Result<Option<(TrackId, Vec<TrackId>)>, CatalogError>> + Send;
    /// Starts playing on `device_id`: `tracks`, the first one from `position`
    /// (continues what Duckify was playing). Without any, moves the account's current
    /// playback there.
    fn play_on(
        &self,
        device_id: &str,
        tracks: &[crate::TrackId],
        position: std::time::Duration,
    ) -> impl Future<Output = Result<(), CatalogError>> + Send;
    /// `NotFound` when no device is active any more.
    fn control(
        &self,
        command: &ConnectCommand,
    ) -> impl Future<Output = Result<(), CatalogError>> + Send;
}
