//! Dekoratori: svaki implementira iste portove kao ono što omotava, pa se slažu
//! po želji: `Cached::new(RateLimited::new(Retrying::new(WebApiCatalog::new(auth)?)))`.

mod cached;
mod rate_limited;
mod retrying;

pub use cached::{CacheConfig, Cached};
pub use rate_limited::{RateLimitConfig, RateLimited};
pub use retrying::{RetryPolicy, Retrying};

/// Implementira sve portove kataloga i biblioteke za dekorator koji ima metodu
/// `async fn run(&self, name: &'static str, idempotent: bool, f: impl Fn() -> Fut) -> Result<R, CatalogError>`
/// i polje `inner`.
macro_rules! delegate_ports {
    ($ty:ident) => {
        impl<T: duckify_domain::ports::CatalogSearch> duckify_domain::ports::CatalogSearch
            for $ty<T>
        {
            async fn search(
                &self,
                query: &str,
                kinds: duckify_domain::SearchKinds,
                page: duckify_domain::PageReq,
            ) -> Result<duckify_domain::SearchResults, duckify_domain::CatalogError> {
                self.run("search", true, || self.inner.search(query, kinds, page)).await
            }
        }

        impl<T: duckify_domain::ports::TrackReader> duckify_domain::ports::TrackReader for $ty<T> {
            async fn tracks(
                &self,
                ids: &[duckify_domain::TrackId],
            ) -> Result<Vec<duckify_domain::Track>, duckify_domain::CatalogError> {
                self.run("tracks", true, || self.inner.tracks(ids)).await
            }
        }

        impl<T: duckify_domain::ports::AlbumReader> duckify_domain::ports::AlbumReader for $ty<T> {
            async fn album(
                &self,
                id: &duckify_domain::AlbumId,
            ) -> Result<duckify_domain::AlbumDetails, duckify_domain::CatalogError> {
                self.run("album", true, || self.inner.album(id)).await
            }

            async fn album_tracks(
                &self,
                album: &duckify_domain::AlbumRef,
                page: duckify_domain::PageReq,
            ) -> Result<duckify_domain::Page<duckify_domain::Track>, duckify_domain::CatalogError>
            {
                self.run("album_tracks", true, || self.inner.album_tracks(album, page)).await
            }
        }

        impl<T: duckify_domain::ports::ArtistReader> duckify_domain::ports::ArtistReader
            for $ty<T>
        {
            async fn artist(
                &self,
                id: &duckify_domain::ArtistId,
            ) -> Result<duckify_domain::Artist, duckify_domain::CatalogError> {
                self.run("artist", true, || self.inner.artist(id)).await
            }

            async fn top_tracks(
                &self,
                artist: &duckify_domain::Artist,
                page: duckify_domain::PageReq,
            ) -> Result<duckify_domain::ArtistSongs, duckify_domain::CatalogError> {
                self.run("top_tracks", true, || self.inner.top_tracks(artist, page)).await
            }

            async fn artist_albums(
                &self,
                id: &duckify_domain::ArtistId,
                kind: duckify_domain::ports::ReleaseKind,
                page: duckify_domain::PageReq,
            ) -> Result<duckify_domain::Page<duckify_domain::Album>, duckify_domain::CatalogError>
            {
                self.run("artist_albums", true, || self.inner.artist_albums(id, kind, page)).await
            }
        }

        impl<T: duckify_domain::ports::PlaylistReader> duckify_domain::ports::PlaylistReader
            for $ty<T>
        {
            async fn my_playlists(
                &self,
                page: duckify_domain::PageReq,
            ) -> Result<
                duckify_domain::Page<duckify_domain::Playlist>,
                duckify_domain::CatalogError,
            > {
                self.run("my_playlists", true, || self.inner.my_playlists(page)).await
            }

            async fn playlist(
                &self,
                id: &duckify_domain::PlaylistId,
            ) -> Result<duckify_domain::Playlist, duckify_domain::CatalogError> {
                self.run("playlist", true, || self.inner.playlist(id)).await
            }

            async fn tracks(
                &self,
                id: &duckify_domain::PlaylistId,
                page: duckify_domain::PageReq,
            ) -> Result<duckify_domain::Page<duckify_domain::Track>, duckify_domain::CatalogError>
            {
                self.run("playlist_tracks", true, || {
                    duckify_domain::ports::PlaylistReader::tracks(&self.inner, id, page)
                })
                .await
            }

            async fn places(
                &self,
                id: &duckify_domain::PlaylistId,
                offset: u32,
                count: u32,
            ) -> Result<Vec<Option<duckify_domain::TrackId>>, duckify_domain::CatalogError> {
                self.run("places", true, || self.inner.places(id, offset, count))
                    .await
            }

            async fn snapshot(
                &self,
                id: &duckify_domain::PlaylistId,
            ) -> Result<Option<String>, duckify_domain::CatalogError> {
                self.run("snapshot", true, || self.inner.snapshot(id)).await
            }

            async fn cover(
                &self,
                id: &duckify_domain::PlaylistId,
            ) -> Result<Vec<duckify_domain::Image>, duckify_domain::CatalogError> {
                self.run("cover", true, || self.inner.cover(id)).await
            }
        }

        impl<T: duckify_domain::ports::PlaylistWriter> duckify_domain::ports::PlaylistWriter
            for $ty<T>
        {
            /// Not idempotent either: a retry could create two playlists.
            async fn create(
                &self,
                name: &str,
            ) -> Result<duckify_domain::Playlist, duckify_domain::CatalogError> {
                self.run("create", false, || self.inner.create(name)).await
            }

            /// Dodavanje nije idempotentno (ponavljanje bi dodalo duplikate).
            async fn add(
                &self,
                id: &duckify_domain::PlaylistId,
                tracks: &[duckify_domain::TrackId],
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("add", false, || self.inner.add(id, tracks)).await
            }

            /// Not idempotent, like `add`.
            async fn insert(
                &self,
                id: &duckify_domain::PlaylistId,
                at: u32,
                tracks: &[duckify_domain::TrackId],
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("insert", false, || self.inner.insert(id, at, tracks)).await
            }

            async fn remove(
                &self,
                id: &duckify_domain::PlaylistId,
                tracks: &[duckify_domain::TrackId],
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("remove", true, || self.inner.remove(id, tracks)).await
            }

            /// Not idempotent: other songs stand at those places afterwards.
            async fn remove_places(
                &self,
                id: &duckify_domain::PlaylistId,
                places: &[u32],
                snapshot: &str,
            ) -> Result<Option<String>, duckify_domain::CatalogError> {
                self.run("remove_places", false, || self.inner.remove_places(id, places, snapshot))
                    .await
            }

            async fn change_details(
                &self,
                id: &duckify_domain::PlaylistId,
                details: &duckify_domain::PlaylistDetails,
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("change_details", true, || self.inner.change_details(id, details))
                    .await
            }

            async fn set_cover(
                &self,
                id: &duckify_domain::PlaylistId,
                jpeg: &[u8],
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("set_cover", true, || self.inner.set_cover(id, jpeg)).await
            }

            /// Not idempotent: a repeated move would take the song now at that place.
            async fn reorder(
                &self,
                id: &duckify_domain::PlaylistId,
                from: u32,
                before: u32,
                snapshot: Option<&str>,
            ) -> Result<Option<String>, duckify_domain::CatalogError> {
                self.run("reorder", false, || self.inner.reorder(id, from, before, snapshot))
                    .await
            }

            async fn unfollow(
                &self,
                id: &duckify_domain::PlaylistId,
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("unfollow", true, || self.inner.unfollow(id)).await
            }
        }

        impl<T: duckify_domain::ports::TopItems> duckify_domain::ports::TopItems for $ty<T> {
            async fn my_top_artists(
                &self,
                page: duckify_domain::PageReq,
            ) -> Result<duckify_domain::Page<duckify_domain::Artist>, duckify_domain::CatalogError>
            {
                self.run("my_top_artists", true, || self.inner.my_top_artists(page)).await
            }

            async fn my_top_songs(
                &self,
                page: duckify_domain::PageReq,
            ) -> Result<duckify_domain::Page<duckify_domain::Track>, duckify_domain::CatalogError>
            {
                self.run("my_top_songs", true, || self.inner.my_top_songs(page)).await
            }
        }

        impl<T: duckify_domain::ports::PlayHistory> duckify_domain::ports::PlayHistory for $ty<T> {
            async fn heard_lately(
                &self,
            ) -> Result<Vec<duckify_domain::ports::HeardTrack>, duckify_domain::CatalogError>
            {
                self.run("heard_lately", true, || self.inner.heard_lately()).await
            }
        }

        impl<T: duckify_domain::ports::Collection> duckify_domain::ports::Collection for $ty<T> {
            async fn saved_albums(
                &self,
                page: duckify_domain::PageReq,
            ) -> Result<duckify_domain::Page<duckify_domain::Album>, duckify_domain::CatalogError>
            {
                self.run("saved_albums", true, || self.inner.saved_albums(page)).await
            }

            async fn saved_shows(
                &self,
                page: duckify_domain::PageReq,
            ) -> Result<duckify_domain::Page<duckify_domain::Album>, duckify_domain::CatalogError>
            {
                self.run("saved_shows", true, || self.inner.saved_shows(page)).await
            }

            async fn set_album_saved(
                &self,
                id: &duckify_domain::AlbumId,
                saved: bool,
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("set_album_saved", true, || self.inner.set_album_saved(id, saved))
                    .await
            }

            async fn followed_artists(
                &self,
                after: Option<&duckify_domain::ArtistId>,
            ) -> Result<duckify_domain::ports::FollowedArtists, duckify_domain::CatalogError> {
                self.run("followed_artists", true, || self.inner.followed_artists(after)).await
            }

            async fn set_followed(
                &self,
                id: &duckify_domain::ArtistId,
                followed: bool,
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("set_followed", true, || self.inner.set_followed(id, followed))
                    .await
            }
        }

        impl<T: duckify_domain::ports::SavedTracks> duckify_domain::ports::SavedTracks for $ty<T> {
            async fn saved(
                &self,
                page: duckify_domain::PageReq,
            ) -> Result<duckify_domain::Page<duckify_domain::Track>, duckify_domain::CatalogError>
            {
                self.run("saved", true, || self.inner.saved(page)).await
            }

            async fn save(
                &self,
                ids: &[duckify_domain::TrackId],
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("save", true, || self.inner.save(ids)).await
            }

            async fn unsave(
                &self,
                ids: &[duckify_domain::TrackId],
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("unsave", true, || self.inner.unsave(ids)).await
            }

            async fn contains(
                &self,
                ids: &[duckify_domain::TrackId],
            ) -> Result<Vec<bool>, duckify_domain::CatalogError> {
                self.run("contains", true, || self.inner.contains(ids)).await
            }
        }

        impl<T: duckify_domain::ports::ConnectDevices> duckify_domain::ports::ConnectDevices
            for $ty<T>
        {
            async fn devices(
                &self,
            ) -> Result<Vec<duckify_domain::ConnectDevice>, duckify_domain::CatalogError> {
                self.run("devices", true, || self.inner.devices()).await
            }

            async fn playback(
                &self,
            ) -> Result<Option<duckify_domain::ports::DevicePlayback>, duckify_domain::CatalogError>
            {
                self.run("playback", true, || self.inner.playback()).await
            }

            async fn device_queue(
                &self,
            ) -> Result<
                Option<(duckify_domain::TrackId, Vec<duckify_domain::TrackId>)>,
                duckify_domain::CatalogError,
            > {
                self.run("device_queue", true, || self.inner.device_queue()).await
            }

            async fn play_on(
                &self,
                device_id: &str,
                tracks: &[duckify_domain::TrackId],
                position: std::time::Duration,
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("play_on", true, || self.inner.play_on(device_id, tracks, position))
                    .await
            }

            async fn control(
                &self,
                command: &duckify_domain::ports::ConnectCommand,
            ) -> Result<(), duckify_domain::CatalogError> {
                self.run("control", command.is_idempotent(), || self.inner.control(command))
                    .await
            }
        }
    };
}

pub(crate) use delegate_ports;
