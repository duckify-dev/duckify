//! Short links to Spotify's pages.

use crate::CatalogError;
use std::future::Future;
use std::pin::Pin;

pub type LinkFuture<'a> = Pin<Box<dyn Future<Output = Result<String, CatalogError>> + Send + 'a>>;

/// Boxed future: the app keeps it as `dyn`, since not every setup has one.
pub trait ShortLinks: Send + Sync {
    /// The full link behind a [`SpotifyLink::Short`](crate::SpotifyLink::Short);
    /// `NotFound` when it leads nowhere.
    fn target<'a>(&'a self, url: &'a str) -> LinkFuture<'a>;
}
