//! `PersonalPlaylists`: "Made for you" and "Your top mixes" from Spotify's home page.
//!
//! The public Web API does not have them. This is what Spotify's own web player asks;
//! it is not documented and can stop working at any time. Then Home goes without them.

use crate::recommendations::{metadata, session_error, songs_of_context, spotify_error};
use crate::session::SessionManager;
use duckify_domain::ports::{PersonalFuture, PersonalPlaylists, Shelf};
use duckify_domain::{CatalogError, Image, Playlist, PlaylistId, Track, UserId, UserRef};
use librespot_core::Session;
use serde_json::Value;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

const ENDPOINT: &str = "https://api-partner.spotify.com/pathfinder/v2/query";
/// Names the query on Spotify's side; the server keeps its text.
const QUERY_HASH: &str = "eb3fba2d388cf4fc4d696b1757a58584e9538a3b515ea742e9cc9465807340be";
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
        let client_token = session
            .spclient()
            .client_token()
            .await
            .map_err(spotify_error)?;
        let time_zone = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into());
        let body = serde_json::json!({
            "operationName": "homeSection",
            "variables": {
                "uri": section(shelf),
                "country": session.country(),
                "timeZone": time_zone,
                "sp_t": token.access_token,
                "sectionItemsLimit": PAGE,
                "sectionItemsOffset": offset,
            },
            "extensions": { "persistedQuery": { "version": 1, "sha256Hash": QUERY_HASH } },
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
        let reason = answer.pointer("/errors/0/message").and_then(Value::as_str);
        let reason = reason.unwrap_or("no section in the answer");
        return Err(CatalogError::Decode(reason.to_owned()));
    };
    let total = first.and_then(|s| s.get("totalCount")?.as_u64());
    Ok(ShelfPage {
        playlists: items.iter().filter_map(playlist).collect(),
        cards: items.len(),
        total: total.map_or(0, |n| n as usize),
    })
}

fn playlist(card: &Value) -> Option<Playlist> {
    let data = card.pointer("/content/data")?;
    let text = |path: &str| data.pointer(path).and_then(Value::as_str);
    let id = text("/uri")?.strip_prefix("spotify:playlist:")?;
    if id.is_empty() || id == DJ {
        return None;
    }
    let sources = data.pointer("/images/items/0/sources");
    let size = |s: &Value, key: &str| s.get(key)?.as_u64()?.try_into().ok();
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
        images: sources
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
            .collect(),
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
    fn a_refused_query_is_an_error() {
        let answer = serde_json::json!({ "errors": [{ "message": "PersistedQueryNotFound" }] });
        assert_eq!(
            parse(&answer).err(),
            Some(CatalogError::Decode("PersistedQueryNotFound".into()))
        );
        assert!(parse(&serde_json::json!({ "data": null })).is_err());
    }
}
