//! What there is to say about an artist besides their music.

use crate::{ArtistId, ArtistProfile, CatalogError};
use std::future::Future;
use std::pin::Pin;

pub type ProfileFuture<'a> =
    Pin<Box<dyn Future<Output = Result<ArtistProfile, CatalogError>> + Send + 'a>>;

/// Boxed future: the app keeps it as `dyn`, since not every setup has one.
pub trait ArtistProfiles: Send + Sync {
    fn profile(&self, id: ArtistId) -> ProfileFuture<'_>;
}
