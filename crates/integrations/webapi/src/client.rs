//! `WebApiCatalog`: adapter koji implementira portove kataloga i biblioteke
//! nad Spotify Web API-jem.
//!
//! Prati izmene API-ja iz februara i decembra 2026 (Personal tier):
//! - pretraga vraća najviše 10 stavki po vrsti, pa se `limit` seče na 10;
//! - pesme plejliste su na `/playlists/{id}/items` (polje `item`);
//! - čuvanje u biblioteku ide preko `/me/library` sa URI-jima (najviše 40);
//! - albumi izvođača idu po najviše 10;
//! - `GET /artists/{id}/top-tracks` više ne postoji, pa `top_tracks` koristi
//!   pretragu po imenu izvođača (vidi [`ArtistReader::top_tracks`]).

use crate::http::{Body, HttpRequest, HttpResponse, HttpTransport, Method, ReqwestTransport};
use crate::mapping;
use base64::prelude::{Engine, BASE64_STANDARD};
use duckify_domain::ports::{
    AlbumReader, ArtistReader, AuthProvider, CatalogSearch, Collection, ConnectCommand,
    FollowedArtists, HeardTrack, PlayHistory, PlaylistReader, PlaylistWriter, ReleaseKind,
    SavedTracks, TopItems, TrackReader,
};
use duckify_domain::{
    Album, AlbumDetails, AlbumId, AlbumRef, Artist, ArtistId, ArtistSongs, AuthError, CatalogError,
    Image, Page, PageReq, Playlist, PlaylistDetails, PlaylistId, SearchKinds, SearchResults, Track,
    TrackId,
};
use url::Url;

/// Podrazumevana adresa Web API-ja.
pub const DEFAULT_BASE_URL: &str = "https://api.spotify.com/v1/";

// Ograničenja servisa (po zahtevu).
const SEARCH_MAX_LIMIT: u32 = 10;
/// Search results past this one cannot be read.
const SEARCH_MAX_RESULTS: u32 = 1000;
const PAGE_MAX_LIMIT: u32 = 50;
const ARTIST_ALBUMS_MAX_LIMIT: u32 = 10;
const PLAYLIST_ITEMS_MAX_LIMIT: u32 = 100;
const SEVERAL_MAX: usize = 50;
const PLAYLIST_WRITE_MAX: usize = 100;
const LIBRARY_URIS_MAX: usize = 40;

const NO_BODY: Option<Body> = None;

/// Adapter Web API-ja, generički nad izvorom tokena i HTTP prenosom.
pub struct WebApiCatalog<A, H = ReqwestTransport> {
    auth: A,
    http: H,
    base: Url,
}

impl<A: AuthProvider> WebApiCatalog<A, ReqwestTransport> {
    /// Adapter sa pravim HTTP klijentom.
    pub fn new(auth: A) -> Result<Self, CatalogError> {
        Ok(Self::with_transport(auth, ReqwestTransport::new()?))
    }
}

impl<A: AuthProvider, H: HttpTransport> WebApiCatalog<A, H> {
    pub fn with_transport(auth: A, http: H) -> Self {
        #[allow(clippy::expect_used)]
        let base = Url::parse(DEFAULT_BASE_URL).expect("konstantan URL je ispravan");
        Self { auth, http, base }
    }

    /// Druga adresa servisa (npr. lokalni mock). Mora da se završava sa `/`.
    pub fn with_base_url(mut self, base: &str) -> Result<Self, CatalogError> {
        self.base =
            Url::parse(base).map_err(|e| CatalogError::Other(format!("neispravan URL: {e}")))?;
        Ok(self)
    }

    fn url(&self, path: &str, query: &[(&str, String)]) -> Result<String, CatalogError> {
        let mut url = self
            .base
            .join(path)
            .map_err(|e| CatalogError::Other(format!("neispravna putanja: {e}")))?;
        if !query.is_empty() {
            let mut q = url.query_pairs_mut();
            for (k, v) in query {
                q.append_pair(k, v);
            }
        }
        Ok(url.into())
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<impl Into<Body>>,
    ) -> Result<HttpResponse, CatalogError> {
        let token = self.auth.access_token().await.map_err(auth_error)?;
        let req = HttpRequest {
            method,
            url: self.url(path, query)?,
            bearer: token.value,
            body: body.map(Into::into),
        };
        // Every call is one line on the `api` log target (`DUCKIFY_API_LOG`).
        let method = format!("{:?}", req.method).to_uppercase();
        let url = req.url.clone();
        tracing::info!(target: "api", "{method} {url}");
        let resp = self.http.send(req).await?;
        tracing::trace!(target: "api", body = %resp.body, "{method} {url} response");
        mapping::check_status(&resp)?;
        Ok(resp)
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<String, CatalogError> {
        Ok(self.call(Method::Get, path, query, NO_BODY).await?.body)
    }

    async fn library_write(&self, method: Method, ids: &[TrackId]) -> Result<(), CatalogError> {
        for chunk in ids.chunks(LIBRARY_URIS_MAX) {
            self.call(method, "me/library", &[uris(chunk)], NO_BODY)
                .await?;
        }
        Ok(())
    }

    /// Puts one item (album, artist, playlist) into the user's library or takes it out.
    async fn set_in_library(&self, uri: String, on: bool) -> Result<(), CatalogError> {
        let method = if on { Method::Put } else { Method::Delete };
        self.call(method, "me/library", &[("uris", uri)], NO_BODY)
            .await?;
        Ok(())
    }
}

fn auth_error(e: AuthError) -> CatalogError {
    match e {
        AuthError::Network(m) => CatalogError::Network(m),
        AuthError::NeedsApiKey => CatalogError::NeedsApiKey,
        _ => CatalogError::Unauthorized,
    }
}

/// ID kao segment putanje: Spotify ID-jevi su base62, sve drugo se odbija
/// (da `../` ili `?` ne bi promenili putanju).
fn seg(id: &str) -> Result<&str, CatalogError> {
    if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Ok(id)
    } else {
        Err(CatalogError::NotFound)
    }
}

fn market() -> (&'static str, String) {
    // Sa `from_token` Spotify vraća `is_playable` za zemlju korisnika.
    ("market", "from_token".to_owned())
}

fn paging(page: PageReq, max: u32) -> [(&'static str, String); 2] {
    [
        ("limit", page.limit.clamp(1, max).to_string()),
        ("offset", page.offset.to_string()),
    ]
}

fn uris(ids: &[TrackId]) -> (&'static str, String) {
    let list: Vec<String> = ids.iter().map(mapping::track_uri).collect();
    ("uris", list.join(","))
}

impl<A: AuthProvider, H: HttpTransport> CatalogSearch for WebApiCatalog<A, H> {
    async fn search(
        &self,
        query: &str,
        kinds: SearchKinds,
        page: PageReq,
    ) -> Result<SearchResults, CatalogError> {
        let types = mapping::search_types(kinds);
        if types.is_empty() || query.trim().is_empty() {
            return Ok(SearchResults::default());
        }
        let [limit, offset] = paging(page, SEARCH_MAX_LIMIT);
        let body = self
            .get(
                "search",
                &[
                    ("q", query.to_owned()),
                    ("type", types),
                    limit,
                    offset,
                    market(),
                ],
            )
            .await?;
        mapping::search(&body, page)
    }
}

impl<A: AuthProvider, H: HttpTransport> TrackReader for WebApiCatalog<A, H> {
    async fn tracks(&self, ids: &[TrackId]) -> Result<Vec<Track>, CatalogError> {
        // ID koji Spotify ne može da ima (lokalni fajl) isto je što i nepostojeća
        // pesma: ne sme da obori upit za ostale.
        let songs: Vec<&str> = ids.iter().filter_map(|id| seg(id.as_str()).ok()).collect();
        let mut out = Vec::with_capacity(ids.len());
        for chunk in songs.chunks(SEVERAL_MAX) {
            let query = [("ids", chunk.join(",")), market()];
            let body = self.get("tracks", &query).await?;
            out.extend(mapping::several_tracks(&body)?);
        }
        let episodes: Vec<&str> = ids
            .iter()
            .filter_map(|id| seg(id.episode_id()?).ok())
            .collect();
        for chunk in episodes.chunks(SEVERAL_MAX) {
            let query = [("ids", chunk.join(",")), market()];
            let body = self.get("episodes", &query).await?;
            out.extend(mapping::several_episodes(&body)?);
        }
        Ok(out)
    }
}

impl<A: AuthProvider, H: HttpTransport> AlbumReader for WebApiCatalog<A, H> {
    async fn album(&self, id: &AlbumId) -> Result<AlbumDetails, CatalogError> {
        if let Some(show) = id.show_id() {
            let path = format!("shows/{}", seg(show)?);
            let (album, episodes) = mapping::show(&self.get(&path, &[market()]).await?)?;
            let tracks = match episodes {
                Some(first) => first,
                None => {
                    self.album_tracks(&album.to_ref(), PageReq::default())
                        .await?
                }
            };
            return Ok(AlbumDetails { album, tracks });
        }
        let body = self
            .get(&format!("albums/{}", seg(id.as_str())?), &[market()])
            .await?;
        mapping::album(&body)
    }

    async fn album_tracks(
        &self,
        album: &AlbumRef,
        page: PageReq,
    ) -> Result<Page<Track>, CatalogError> {
        let [limit, offset] = paging(page, PAGE_MAX_LIMIT);
        let query = [limit, offset, market()];
        if let Some(show) = album.id.show_id() {
            let path = format!("shows/{}/episodes", seg(show)?);
            return mapping::show_episodes(&self.get(&path, &query).await?, page, album);
        }
        let path = format!("albums/{}/tracks", seg(album.id.as_str())?);
        let body = self.get(&path, &query).await?;
        mapping::album_tracks(&body, page, album)
    }
}

impl<A: AuthProvider, H: HttpTransport> ArtistReader for WebApiCatalog<A, H> {
    async fn artist(&self, id: &ArtistId) -> Result<Artist, CatalogError> {
        let body = self
            .get(&format!("artists/{}", seg(id.as_str())?), &[])
            .await?;
        mapping::artist(&body)
    }

    /// `GET /artists/{id}/top-tracks` je uklonjen u februaru 2026. Zamena:
    /// pretraga `artist:"<ime>"` (najbolji rezultati po Spotify rangiranju),
    /// zadržavaju se samo pesme na kojima izvođač zaista učestvuje.
    async fn top_tracks(
        &self,
        artist: &Artist,
        page: PageReq,
    ) -> Result<ArtistSongs, CatalogError> {
        let page = PageReq::new(page.offset, page.limit.clamp(1, SEARCH_MAX_LIMIT));
        let name = artist.name.replace('"', "");
        let results = self
            .search(&format!("artist:\"{name}\""), SearchKinds::TRACKS, page)
            .await?;
        let found = results.tracks;
        let next = page.offset + page.limit;
        let more = !found.items.is_empty() && next < found.total.min(SEARCH_MAX_RESULTS);
        let mut items = found.items;
        items.retain(|t| t.artists.iter().any(|a| a.id == artist.id));
        Ok(ArtistSongs {
            items,
            next: more.then(|| PageReq::new(next, page.limit)),
        })
    }

    async fn artist_albums(
        &self,
        id: &ArtistId,
        kind: ReleaseKind,
        page: PageReq,
    ) -> Result<Page<Album>, CatalogError> {
        let groups = match kind {
            ReleaseKind::Albums => "album,compilation",
            ReleaseKind::Singles => "single",
        };
        let [limit, offset] = paging(page, ARTIST_ALBUMS_MAX_LIMIT);
        let body = self
            .get(
                &format!("artists/{}/albums", seg(id.as_str())?),
                &[
                    ("include_groups", groups.to_owned()),
                    limit,
                    offset,
                    market(),
                ],
            )
            .await?;
        mapping::album_page(&body, page)
    }
}

impl<A: AuthProvider, H: HttpTransport> PlaylistReader for WebApiCatalog<A, H> {
    async fn my_playlists(&self, page: PageReq) -> Result<Page<Playlist>, CatalogError> {
        let [limit, offset] = paging(page, PAGE_MAX_LIMIT);
        let body = self.get("me/playlists", &[limit, offset]).await?;
        mapping::playlist_page(&body, page)
    }

    async fn playlist(&self, id: &PlaylistId) -> Result<Playlist, CatalogError> {
        let body = self
            .get(&format!("playlists/{}", seg(id.as_str())?), &[market()])
            .await?;
        mapping::playlist(&body)
    }

    async fn tracks(&self, id: &PlaylistId, page: PageReq) -> Result<Page<Track>, CatalogError> {
        let [limit, offset] = paging(page, PLAYLIST_ITEMS_MAX_LIMIT);
        let body = self
            .get(
                &format!("playlists/{}/items", seg(id.as_str())?),
                &[
                    limit,
                    offset,
                    market(),
                    ("additional_types", "track,episode".to_owned()),
                ],
            )
            .await?;
        mapping::playlist_items(&body, page)
    }

    async fn places(
        &self,
        id: &PlaylistId,
        offset: u32,
        count: u32,
    ) -> Result<Vec<Option<TrackId>>, CatalogError> {
        let path = format!("playlists/{}/items", seg(id.as_str())?);
        let end = offset + count;
        let mut out = Vec::with_capacity(count as usize);
        for start in (offset..end).step_by(PLAYLIST_ITEMS_MAX_LIMIT as usize) {
            let page = PageReq::new(start, (end - start).min(PLAYLIST_ITEMS_MAX_LIMIT));
            let [limit, from] = paging(page, PLAYLIST_ITEMS_MAX_LIMIT);
            // Asked like `tracks`, so that every song has the same ID in both.
            let query = [
                limit,
                from,
                market(),
                ("additional_types", "track,episode".to_owned()),
            ];
            let items = mapping::playlist_places(&self.get(&path, &query).await?)?;
            let last = items.len() < page.limit as usize;
            out.extend(items);
            if last {
                break;
            }
        }
        Ok(out)
    }

    async fn snapshot(&self, id: &PlaylistId) -> Result<Option<String>, CatalogError> {
        let path = format!("playlists/{}", seg(id.as_str())?);
        let fields = ("fields", "snapshot_id".to_owned());
        mapping::snapshot(&self.get(&path, &[fields]).await?)
    }

    async fn cover(&self, id: &PlaylistId) -> Result<Vec<Image>, CatalogError> {
        let path = format!("playlists/{}/images", seg(id.as_str())?);
        mapping::playlist_cover(&self.get(&path, &[]).await?)
    }
}

impl<A: AuthProvider, H: HttpTransport> PlaylistWriter for WebApiCatalog<A, H> {
    /// `POST /me/playlists` (the per-user endpoint was removed in February 2026).
    async fn create(&self, name: &str) -> Result<Playlist, CatalogError> {
        let body = serde_json::json!({ "name": name, "public": false }).to_string();
        let r = self
            .call(Method::Post, "me/playlists", &[], Some(body))
            .await?;
        mapping::playlist(&r.body)
    }

    async fn add(&self, id: &PlaylistId, tracks: &[TrackId]) -> Result<(), CatalogError> {
        let path = format!("playlists/{}/items", seg(id.as_str())?);
        for chunk in tracks.chunks(PLAYLIST_WRITE_MAX) {
            self.call(
                Method::Post,
                &path,
                &[],
                Some(mapping::add_items_body(chunk, None)),
            )
            .await?;
        }
        Ok(())
    }

    async fn insert(
        &self,
        id: &PlaylistId,
        at: u32,
        tracks: &[TrackId],
    ) -> Result<(), CatalogError> {
        let path = format!("playlists/{}/items", seg(id.as_str())?);
        for (i, chunk) in tracks.chunks(PLAYLIST_WRITE_MAX).enumerate() {
            let at = at + (i * PLAYLIST_WRITE_MAX) as u32;
            let body = mapping::add_items_body(chunk, Some(at));
            self.call(Method::Post, &path, &[], Some(body)).await?;
        }
        Ok(())
    }

    async fn remove(&self, id: &PlaylistId, tracks: &[TrackId]) -> Result<(), CatalogError> {
        let path = format!("playlists/{}/items", seg(id.as_str())?);
        for chunk in tracks.chunks(PLAYLIST_WRITE_MAX) {
            self.call(
                Method::Delete,
                &path,
                &[],
                Some(mapping::remove_items_body(chunk)),
            )
            .await?;
        }
        Ok(())
    }

    /// The reference page of this request lists only URIs, which take out every copy.
    /// Places are described in Spotify's guide to playlists.
    async fn remove_places(
        &self,
        id: &PlaylistId,
        places: &[u32],
        snapshot: &str,
    ) -> Result<Option<String>, CatalogError> {
        let path = format!("playlists/{}/items", seg(id.as_str())?);
        let body = serde_json::json!({ "positions": places, "snapshot_id": snapshot });
        let r = self
            .call(Method::Delete, &path, &[], Some(body.to_string()))
            .await?;
        // They are gone: an unreadable answer only leaves the new version unknown.
        Ok(mapping::snapshot(&r.body).unwrap_or_default())
    }

    async fn change_details(
        &self,
        id: &PlaylistId,
        details: &PlaylistDetails,
    ) -> Result<(), CatalogError> {
        let path = format!("playlists/{}", seg(id.as_str())?);
        let none = |d: &&PlaylistDetails| d.description.as_deref() == Some("");
        let (rest, clear) = match Some(details).filter(none) {
            // On its own, so that the rest is saved even if Spotify refuses it.
            Some(_) => {
                let only = PlaylistDetails {
                    description: Some(String::new()),
                    ..Default::default()
                };
                let rest = PlaylistDetails {
                    description: None,
                    ..details.clone()
                };
                (rest, Some(only))
            }
            None => (details.clone(), None),
        };
        for part in Some(rest).into_iter().chain(clear) {
            if part != PlaylistDetails::default() {
                let body = mapping::details_body(&part);
                self.call(Method::Put, &path, &[], Some(body)).await?;
            }
        }
        Ok(())
    }

    async fn set_cover(&self, id: &PlaylistId, jpeg: &[u8]) -> Result<(), CatalogError> {
        let path = format!("playlists/{}/images", seg(id.as_str())?);
        let body = Body::Jpeg(BASE64_STANDARD.encode(jpeg));
        self.call(Method::Put, &path, &[], Some(body)).await?;
        Ok(())
    }

    async fn reorder(
        &self,
        id: &PlaylistId,
        from: u32,
        before: u32,
        snapshot: Option<&str>,
    ) -> Result<Option<String>, CatalogError> {
        let path = format!("playlists/{}/items", seg(id.as_str())?);
        let mut body = serde_json::json!({
            "range_start": from,
            "insert_before": before,
            "range_length": 1,
        });
        if let Some(snapshot) = snapshot {
            body["snapshot_id"] = snapshot.into();
        }
        let r = self
            .call(Method::Put, &path, &[], Some(body.to_string()))
            .await?;
        // The move is made: an unreadable answer only leaves the new version unknown.
        Ok(mapping::snapshot(&r.body).unwrap_or_default())
    }

    /// `DELETE /me/library` with the playlist's URI (replaced
    /// `DELETE /playlists/{id}/followers` in February 2026).
    async fn unfollow(&self, id: &PlaylistId) -> Result<(), CatalogError> {
        let uri = format!("spotify:playlist:{}", seg(id.as_str())?);
        self.set_in_library(uri, false).await
    }
}

impl<A: AuthProvider, H: HttpTransport> duckify_domain::ports::ConnectDevices
    for WebApiCatalog<A, H>
{
    async fn devices(&self) -> Result<Vec<duckify_domain::ConnectDevice>, CatalogError> {
        let body = self.get("me/player/devices", &[]).await?;
        mapping::devices(&body)
    }

    async fn playback(
        &self,
    ) -> Result<Option<duckify_domain::ports::DevicePlayback>, CatalogError> {
        let episodes = ("additional_types", "track,episode".to_owned());
        mapping::playback(&self.get("me/player", &[episodes]).await?)
    }

    async fn device_queue(&self) -> Result<Option<(TrackId, Vec<TrackId>)>, CatalogError> {
        mapping::device_queue(&self.get("me/player/queue", &[]).await?)
    }

    async fn play_on(
        &self,
        device_id: &str,
        tracks: &[TrackId],
        position: std::time::Duration,
    ) -> Result<(), CatalogError> {
        if tracks.is_empty() {
            let body = serde_json::json!({ "device_ids": [device_id], "play": true }).to_string();
            self.call(Method::Put, "me/player", &[], Some(body)).await?;
            return Ok(());
        }
        let uris: Vec<_> = tracks.iter().map(mapping::track_uri).collect();
        let body = serde_json::json!({
            "uris": uris,
            "position_ms": position.as_millis() as u64,
        })
        .to_string();
        let q = [("device_id", device_id.to_string())];
        self.call(Method::Put, "me/player/play", &q, Some(body))
            .await?;
        Ok(())
    }

    async fn control(&self, command: &ConnectCommand) -> Result<(), CatalogError> {
        let (method, path, query) = match command {
            ConnectCommand::PlayTracks(tracks) => {
                let uris: Vec<_> = tracks.iter().map(mapping::track_uri).collect();
                let body = serde_json::json!({ "uris": uris }).to_string();
                self.call(Method::Put, "me/player/play", &[], Some(body))
                    .await?;
                return Ok(());
            }
            ConnectCommand::Enqueue(track) => (
                Method::Post,
                "me/player/queue",
                Some(("uri", mapping::track_uri(track))),
            ),
            ConnectCommand::Play => (Method::Put, "me/player/play", None),
            ConnectCommand::Pause => (Method::Put, "me/player/pause", None),
            ConnectCommand::Next => (Method::Post, "me/player/next", None),
            ConnectCommand::Previous => (Method::Post, "me/player/previous", None),
            ConnectCommand::Seek(p) => (
                Method::Put,
                "me/player/seek",
                Some(("position_ms", p.as_millis().to_string())),
            ),
            ConnectCommand::SetVolume(v) => {
                let percent = duckify_domain::connect_percent_from_gain(*v);
                let query = ("volume_percent", percent.to_string());
                (Method::Put, "me/player/volume", Some(query))
            }
        };
        self.call(method, path, query.as_slice(), NO_BODY).await?;
        Ok(())
    }
}

impl<A: AuthProvider, H: HttpTransport> TopItems for WebApiCatalog<A, H> {
    async fn my_top_artists(&self, page: PageReq) -> Result<Page<Artist>, CatalogError> {
        let [limit, offset] = paging(page, PAGE_MAX_LIMIT);
        let range = ("time_range", "medium_term".to_owned());
        let body = self.get("me/top/artists", &[range, limit, offset]).await?;
        mapping::artist_page(&body, page)
    }

    async fn my_top_songs(&self, page: PageReq) -> Result<Page<Track>, CatalogError> {
        let [limit, offset] = paging(page, PAGE_MAX_LIMIT);
        let range = ("time_range", "short_term".to_owned());
        let body = self.get("me/top/tracks", &[range, limit, offset]).await?;
        mapping::track_page(&body, page)
    }
}

impl<A: AuthProvider, H: HttpTransport> PlayHistory for WebApiCatalog<A, H> {
    async fn heard_lately(&self) -> Result<Vec<HeardTrack>, CatalogError> {
        // Spotify keeps no more than these.
        let limit = ("limit", PAGE_MAX_LIMIT.to_string());
        let body = self.get("me/player/recently-played", &[limit]).await?;
        mapping::heard_tracks(&body)
    }
}

impl<A: AuthProvider, H: HttpTransport> SavedTracks for WebApiCatalog<A, H> {
    async fn saved(&self, page: PageReq) -> Result<Page<Track>, CatalogError> {
        let [limit, offset] = paging(page, PAGE_MAX_LIMIT);
        let body = self.get("me/tracks", &[limit, offset, market()]).await?;
        mapping::saved_tracks(&body, page)
    }

    async fn save(&self, ids: &[TrackId]) -> Result<(), CatalogError> {
        self.library_write(Method::Put, ids).await
    }

    async fn unsave(&self, ids: &[TrackId]) -> Result<(), CatalogError> {
        self.library_write(Method::Delete, ids).await
    }

    async fn contains(&self, ids: &[TrackId]) -> Result<Vec<bool>, CatalogError> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(LIBRARY_URIS_MAX) {
            let body = self.get("me/library/contains", &[uris(chunk)]).await?;
            out.extend(mapping::contains(&body, chunk.len())?);
        }
        Ok(out)
    }
}

/// Saving and following both go through `/me/library` since February 2026; only the
/// lists are still read from `/me/albums`, `/me/shows` and `/me/following`.
impl<A: AuthProvider, H: HttpTransport> Collection for WebApiCatalog<A, H> {
    async fn saved_albums(&self, page: PageReq) -> Result<Page<Album>, CatalogError> {
        let [limit, offset] = paging(page, PAGE_MAX_LIMIT);
        let body = self.get("me/albums", &[limit, offset, market()]).await?;
        mapping::saved_albums(&body, page)
    }

    async fn saved_shows(&self, page: PageReq) -> Result<Page<Album>, CatalogError> {
        let [limit, offset] = paging(page, PAGE_MAX_LIMIT);
        let body = self.get("me/shows", &[limit, offset]).await?;
        mapping::saved_shows(&body, page)
    }

    async fn set_album_saved(&self, id: &AlbumId, saved: bool) -> Result<(), CatalogError> {
        let uri = match id.show_id() {
            Some(show) => format!("spotify:show:{}", seg(show)?),
            None => format!("spotify:album:{}", seg(id.as_str())?),
        };
        self.set_in_library(uri, saved).await
    }

    async fn followed_artists(
        &self,
        after: Option<&ArtistId>,
    ) -> Result<FollowedArtists, CatalogError> {
        let mut query = vec![
            ("type", "artist".to_owned()),
            ("limit", PAGE_MAX_LIMIT.to_string()),
        ];
        query.extend(after.map(|id| ("after", id.to_string())));
        let body = self.get("me/following", &query).await?;
        mapping::followed_artists(&body)
    }

    async fn set_followed(&self, id: &ArtistId, followed: bool) -> Result<(), CatalogError> {
        let uri = format!("spotify:artist:{}", seg(id.as_str())?);
        self.set_in_library(uri, followed).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seg_rejects_path_tricks() {
        assert!(seg("4uLU6hMCjMI75M1A2tKUQC").is_ok());
        assert!(seg("../me").is_err());
        assert!(seg("a?b").is_err());
        assert!(seg("").is_err());
    }
}
