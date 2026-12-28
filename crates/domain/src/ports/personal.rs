//! What Spotify makes or picks for the account.

use crate::{Album, CatalogError, Playlist, PlaylistId, Track};
use std::future::Future;
use std::pin::Pin;

/// A row of such playlists, as on Spotify's own home page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shelf {
    /// "Made for you": Discover Weekly, Release Radar, Daily Mix...
    MadeForYou,
    /// "Your top mixes": by artist, genre, decade...
    TopMixes,
}

pub type PersonalFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<Vec<T>, CatalogError>> + Send + 'a>>;

/// Boxed futures: the app keeps it as `dyn`, since not every setup has one.
pub trait PersonalPlaylists: Send + Sync {
    /// In Spotify's order. The number of songs is not known (0).
    fn shelf(&self, shelf: Shelf) -> PersonalFuture<'_, Playlist>;
    /// New albums and singles of the artists the user follows, newest first. The number
    /// of songs is not known (0).
    fn new_releases(&self) -> PersonalFuture<'_, Album>;
    /// All songs of a playlist from a shelf. The Web API does not give these.
    fn songs(&self, id: PlaylistId) -> PersonalFuture<'_, Track>;
}
