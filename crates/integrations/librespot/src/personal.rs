//! `PersonalPlaylists`: "Made for you" and "Your top mixes" from Spotify's home page, and
//! the new releases behind its "What's New" bell.
//!
//! The public Web API does not have them. This is what Spotify's own web player asks;
//! it is not documented and can stop working at any time. Then Home goes without them.

use crate::recommendations::{metadata, session_error, songs_of_context, spotify_error};
use crate::session::SessionManager;
use duckify_domain::ports::{PersonalFuture, PersonalPlaylists, Shelf};
use duckify_domain::{
    Album, AlbumId, AlbumKind, ArtistId, ArtistRef, CatalogError, Image, Playlist, PlaylistId,
    Track, UserId, UserRef,
};
use librespot_core::Session;
use serde_json::Value;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

const ENDPOINT: &str = "https://api-partner.spotify.com/pathfinder/v2/query";
/// These name the queries on Spotify's side; the server keeps their text.
const SECTION_HASH: &str = "eb3fba2d388cf4fc4d696b1757a58584e9538a3b515ea742e9cc9465807340be";
const WHATS_NEW_HASH: &str = "d889c8c936ab192af8ced595427f5ba2acdf63478fdc0a181c8d477f8322630e";
/// As many as Spotify's own apps ask for, and how many of the newest are kept.
const RELEASES_PAGE: usize = 50;
const MAX_RELEASES: usize = 30;
const PAGE: usize = 20;
const MAX_PAGES: usize = 3;
const TIMEOUT: Duration = Duration::from_secs(30);
/// Spotify's DJ is not a playlist: nothing but Spotify's own apps can play it.
const DJ: &str = "37i9dQZF1EYkqdzj48dyYq";
/// More than any of these playlists has.
const MAX_SONGS: usize = 200;
/// Songs whose names are looked up in one request.
const METADATA_BATCH: usize = 50;

pub struct LibrespotPersonalPlaylists {
    sessions: Arc<SessionManager>,
    http: reqwest::Client,
}

impl LibrespotPersonalPlaylists {
    pub(crate) fn new(sessions: Arc<SessionManager>, http: reqwest::Client) -> Self {
        Self { sessions, http }
    }

    async fn read_shelf(&self, shelf: Shelf) -> Result<Vec<Playlist>, CatalogError> {
        let session = self.sessions.get().await.map_err(session_error)?;
        let mut all: Vec<Playlist> = Vec::new();
        let mut offset = 0;
        for _ in 0..MAX_PAGES {
            let page = parse(&self.ask(&session, shelf, offset).await?)?;
            offset += page.cards;
            for p in page.playlists {
                if all.iter().all(|known| known.id != p.id) {
                    all.push(p);
                }
            }
            if page.cards == 0 || offset >= page.total {
                break;
            }
        }
        tracing::info!(?shelf, found = all.len(), "Spotify's playlists");
        Ok(all)
    }

    async fn ask(
        &self,
        session: &Session,
        shelf: Shelf,
        offset: usize,
    ) -> Result<Value, CatalogError> {
        let token = session.login5().auth_token().await.map_err(spotify_error)?;
        let time_zone = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into());
        let variables = serde_json::json!({
            "uri": section(shelf),
            "country": session.country(),
            "timeZone": time_zone,
            "sp_t": token.access_token,
            "sectionItemsLimit": PAGE,
            "sectionItemsOffset": offset,
        });
        self.query(session, "homeSection", SECTION_HASH, variables)
            .await
    }

    /// Only reads: the releases stay marked as new in Spotify's own apps.
    async fn read_releases(&self) -> Result<Vec<Album>, CatalogError> {
        let session = self.sessions.get().await.map_err(session_error)?;
        let variables = serde_json::json!({
            "offset": 0,
            "limit": RELEASES_PAGE,
            "onlyUnPlayedItems": false,
            "includedContentTypes": ["ALBUM"],
            "includeEpisodeContentRatingsV2": false,
        });
        let answer = self
            .query(&session, "queryWhatsNewFeed", WHATS_NEW_HASH, variables)
            .await?;
        let albums = parse_releases(&answer)?;
        tracing::info!(found = albums.len(), "new releases");
        Ok(albums)
    }

    async fn query(
        &self,
        session: &Session,
        name: &str,
        hash: &str,
        variables: Value,
    ) -> Result<Value, CatalogError> {
        let token = session.login5().auth_token().await.map_err(spotify_error)?;
        let client_token = session
            .spclient()
            .client_token()
            .await
            .map_err(spotify_error)?;
        let body = serde_json::json!({
            "operationName": name,
            "variables": variables,
            "extensions": { "persistedQuery": { "version": 1, "sha256Hash": hash } },
        });
        let answer = self
            .http
            .post(ENDPOINT)
            .bearer_auth(&token.access_token)
            .header("client-token", client_token)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(network_error)?;
        check(&answer)?;
        let bytes = answer.bytes().await.map_err(network_error)?;
        serde_json::from_slice(&bytes).map_err(|e| CatalogError::Decode(e.to_string()))
    }

    async fn read_songs(&self, id: &PlaylistId) -> Result<Vec<Track>, CatalogError> {
        let session = self.sessions.get().await.map_err(session_error)?;
        let uri = format!("spotify:playlist:{id}");
        let ids = songs_of_context(&session, &uri, MAX_SONGS).await?;
        let mut songs = Vec::with_capacity(ids.len());
        for ids in ids.chunks(METADATA_BATCH) {
            songs.extend(metadata(&session, ids).await?);
        }
        Ok(songs)
    }
}

impl PersonalPlaylists for LibrespotPersonalPlaylists {
    fn shelf(&self, shelf: Shelf) -> PersonalFuture<'_, Playlist> {
        Box::pin(in_time(self.read_shelf(shelf)))
    }

    fn new_releases(&self) -> PersonalFuture<'_, Album> {
        Box::pin(in_time(self.read_releases()))
    }

    fn songs(&self, id: PlaylistId) -> PersonalFuture<'_, Track> {
        Box::pin(in_time(async move { self.read_songs(&id).await }))
    }
}

async fn in_time<T>(f: impl Future<Output = Result<T, CatalogError>>) -> Result<T, CatalogError> {
    tokio::time::timeout(TIMEOUT, f)
        .await
        .unwrap_or_else(|_| Err(CatalogError::Network("no answer from Spotify".into())))
}

/// Spotify's name of the row on its home page.
fn section(shelf: Shelf) -> &'static str {
    match shelf {
        Shelf::MadeForYou => "spotify:section:0JQ5DAUnp4wcj0bCb3wh3S",
        Shelf::TopMixes => "spotify:section:0JQ5DAnM3wGh0gz1MXnu89",
    }
}

fn network_error(e: reqwest::Error) -> CatalogError {
    CatalogError::Network(e.without_url().to_string())
}

fn check(answer: &reqwest::Response) -> Result<(), CatalogError> {
    match answer.status().as_u16() {
        200..=299 => Ok(()),
        401 => Err(CatalogError::Unauthorized),
        403 => Err(CatalogError::Forbidden),
        404 => Err(CatalogError::NotFound),
        429 => {
            let wait = answer.headers().get("retry-after");
            let wait = wait.and_then(|v| v.to_str().ok()?.parse().ok());
            Err(CatalogError::RateLimited {
                retry_after: wait.map(Duration::from_secs),
            })
        }
        status @ 500..=599 => Err(CatalogError::Server { status }),
        status => Err(CatalogError::Other(format!("HTTP {status}"))),
    }
}

/// One answer. Cards that are not playlists count too, since the next page starts
/// after them.
struct ShelfPage {
    playlists: Vec<Playlist>,
    cards: usize,
    total: usize,
}

fn parse(answer: &Value) -> Result<ShelfPage, CatalogError> {
    let first = answer.pointer("/data/homeSections/sections/0/sectionItems");
    let Some(items) = first.and_then(|s| s.get("items")?.as_array()) else {
        return Err(refused(answer, "no section in the answer"));
    };
    let total = first.and_then(|s| s.get("totalCount")?.as_u64());
    Ok(ShelfPage {
        playlists: items.iter().filter_map(playlist).collect(),
        cards: items.len(),
        total: total.map_or(0, |n| n as usize),
    })
}

fn refused(answer: &Value, otherwise: &str) -> CatalogError {
    let reason = answer.pointer("/errors/0/message").and_then(Value::as_str);
    CatalogError::Decode(reason.unwrap_or(otherwise).to_owned())
}

/// Newest first, each once.
fn parse_releases(answer: &Value) -> Result<Vec<Album>, CatalogError> {
    let items = answer.pointer("/data/whatsNewFeedItems/items");
    let Some(items) = items.and_then(Value::as_array) else {
        return Err(refused(answer, "no releases in the answer"));
    };
    let mut albums: Vec<Album> = Vec::new();
    for a in items.iter().filter_map(album) {
        if albums.iter().all(|known| known.id != a.id) {
            albums.push(a);
        }
    }
    // Dates like "2026-12-25" sort as text; the ones without a date go last.
    albums.sort_by(|a, b| b.release_date.cmp(&a.release_date));
    albums.truncate(MAX_RELEASES);
    Ok(albums)
}

fn album(item: &Value) -> Option<Album> {
    let data = item.pointer("/content/data")?;
    let text = |path: &str| data.pointer(path).and_then(Value::as_str);
    let id = text("/uri")?.strip_prefix("spotify:album:")?;
    if id.is_empty() {
        return None;
    }
    let kind = text("/albumType").unwrap_or_default().to_lowercase();
    let precision = match text("/date/precision") {
        Some("YEAR") => 4,
        Some("MONTH") => 7,
        _ => 10,
    };
    let artists = data.pointer("/artists/items").and_then(Value::as_array);
    Some(Album {
        id: AlbumId::new(id),
        name: text("/name")?.to_owned(),
        kind: match kind.as_str() {
            "single" | "ep" => AlbumKind::Single,
            "compilation" => AlbumKind::Compilation,
            _ => AlbumKind::Album,
        },
        artists: artists
            .into_iter()
            .flatten()
            .filter_map(|a| {
                let uri = a.get("uri")?.as_str()?;
                Some(ArtistRef {
                    id: ArtistId::new(uri.strip_prefix("spotify:artist:")?),
                    name: a.pointer("/profile/name")?.as_str()?.to_owned(),
                })
            })
            .collect(),
        images: images(data.pointer("/coverArt/sources")),
        release_date: text("/date/isoString").map(|d| d.get(..precision).unwrap_or(d).to_owned()),
        total_tracks: 0,
    })
}

fn images(sources: Option<&Value>) -> Vec<Image> {
    let size = |s: &Value, key: &str| s.get(key)?.as_u64()?.try_into().ok();
    sources
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| {
            Some(Image {
                url: s.get("url")?.as_str()?.to_owned(),
                width: size(s, "width"),
                height: size(s, "height"),
            })
        })
        .collect()
}

fn playlist(card: &Value) -> Option<Playlist> {
    let data = card.pointer("/content/data")?;
    let text = |path: &str| data.pointer(path).and_then(Value::as_str);
    let id = text("/uri")?.strip_prefix("spotify:playlist:")?;
    if id.is_empty() || id == DJ {
        return None;
    }
    Some(Playlist {
        id: PlaylistId::new(id),
        name: text("/name")?.to_owned(),
        description: text("/description").map(plain_text),
        owner: UserRef {
            id: UserId::new(
                text("/ownerV2/data/uri")
                    .and_then(|u| u.strip_prefix("spotify:user:"))
                    .unwrap_or("spotify"),
            ),
            display_name: text("/ownerV2/data/name").map(str::to_owned),
        },
        images: images(data.pointer("/images/items/0/sources")),
        total_tracks: 0,
        collaborative: false,
        snapshot_id: None,
    })
}

/// Descriptions come with links to artists, as HTML.
fn plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shelf_gives_its_playlists_in_order() {
        let card = |uri: &str, name: &str| {
            serde_json::json!({ "content": { "data": {
                "__typename": "Playlist",
                "uri": uri,
                "name": name,
                "description": "<a href=spotify:artist:x>Drake</a>, Tyler &amp; more",
                "images": { "items": [{ "sources": [
                    { "url": "https://i.scdn.co/image/a", "width": null, "height": null }
                ] }] },
                "ownerV2": { "data": { "name": "Spotify", "uri": "spotify:user:spotify" } },
            } } })
        };
        let answer = serde_json::json!({ "data": { "homeSections": { "sections": [{
            "sectionItems": { "totalCount": 25, "items": [
                card("spotify:playlist:37i9dQZF1E1", "Daily Mix 1"),
                card(&format!("spotify:playlist:{DJ}"), "DJ"),
                card("spotify:album:x", "Album"),
                { "content": { "__typename": "UnknownType" } },
                card("spotify:playlist:37i9dQZF1E2", "Daily Mix 2"),
            ] }
        }] } } });
        let page = parse(&answer).unwrap();
        assert_eq!((page.cards, page.total), (5, 25));
        let names: Vec<_> = page.playlists.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Daily Mix 1", "Daily Mix 2"]);
        let p = &page.playlists[0];
        assert_eq!(p.id.as_str(), "37i9dQZF1E1");
        assert_eq!(p.description.as_deref(), Some("Drake, Tyler & more"));
        assert_eq!(p.images[0].url, "https://i.scdn.co/image/a");
        assert_eq!(p.owner.id.as_str(), "spotify");
    }

    #[test]
    fn new_releases_come_newest_first_and_once() {
        let item = |id: &str, kind: &str, date: &str, precision: &str| {
            serde_json::json!({ "content": {
                "__typename": "AlbumResponseWrapper",
                "data": {
                    "__typename": "Album",
                    "uri": format!("spotify:album:{id}"),
                    "name": id,
                    "albumType": kind,
                    "date": { "isoString": date, "precision": precision },
                    "artists": { "items": [
                        { "uri": "spotify:artist:ar", "profile": { "name": "Artist" } }
                    ] },
                    "coverArt": { "sources": [
                        { "url": "https://i.scdn.co/image/a", "width": 300, "height": 300 }
                    ] },
                },
            } })
        };
        let answer = serde_json::json!({ "data": { "whatsNewFeedItems": { "items": [
            item("old", "ALBUM", "2026-01-01T00:00:00Z", "YEAR"),
            item("new", "EP", "2026-12-25T00:00:00Z", "DAY"),
            { "content": { "data": { "__typename": "Episode", "uri": "spotify:episode:x" } } },
            { "content": { "__typename": "UnknownType" } },
            item("new", "EP", "2026-12-25T00:00:00Z", "DAY"),
        ] } } });
        let albums = parse_releases(&answer).unwrap();
        let seen: Vec<_> = albums
            .iter()
            .map(|a| (a.id.as_str(), a.kind, a.release_date.as_deref()))
            .collect();
        assert_eq!(
            seen,
            [
                ("new", AlbumKind::Single, Some("2026-12-25")),
                ("old", AlbumKind::Album, Some("2026")),
            ]
        );
        assert_eq!(albums[0].artists[0].id.as_str(), "ar");
        assert_eq!(albums[0].artists[0].name, "Artist");
        assert_eq!(albums[0].images[0].width, Some(300));

        let none = serde_json::json!({ "data": { "whatsNewFeedItems": { "items": [] } } });
        assert_eq!(parse_releases(&none), Ok(vec![]));
        let error = serde_json::json!({ "errors": [{ "message": "PersistedQueryNotFound" }] });
        assert_eq!(
            parse_releases(&error),
            Err(CatalogError::Decode("PersistedQueryNotFound".into()))
        );
    }

    #[test]
    fn a_refused_query_is_an_error() {
        let answer = serde_json::json!({ "errors": [{ "message": "PersistedQueryNotFound" }] });
        assert_eq!(
            parse(&answer).err(),
            Some(CatalogError::Decode("PersistedQueryNotFound".into()))
        );
        assert!(parse(&serde_json::json!({ "data": null })).is_err());
    }
}
