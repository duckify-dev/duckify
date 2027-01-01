//! `ArtistProfiles`: the biography and "Fans also like" from an artist's page in Spotify.
//!
//! The Web API has no biography, and gives similar artists only to apps older than
//! November 2024 (see `pathfinder`). Without this the page shows only the music.

use crate::pathfinder::{self, images, refused};
use crate::recommendations::session_error;
use crate::session::SessionManager;
use duckify_domain::plain_text;
use duckify_domain::ports::{ArtistProfiles, ProfileFuture};
use duckify_domain::{Artist, ArtistId, ArtistProfile, CatalogError};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

const QUERY_HASH: &str = "9f8134ef565e78621f1e1793555bd6633c5ac144ae0f89604ed3ae3f80b3c8e6";
const TIMEOUT: Duration = Duration::from_secs(15);

pub struct LibrespotArtistProfiles {
    sessions: Arc<SessionManager>,
    http: reqwest::Client,
}

impl LibrespotArtistProfiles {
    pub(crate) fn new(sessions: Arc<SessionManager>, http: reqwest::Client) -> Self {
        Self { sessions, http }
    }

    async fn read(&self, id: &ArtistId) -> Result<ArtistProfile, CatalogError> {
        let session = self.sessions.get().await.map_err(session_error)?;
        let variables = serde_json::json!({
            "uri": format!("spotify:artist:{id}"),
            "locale": "",
            "includePrerelease": false,
        });
        let answer = pathfinder::query(
            &self.http,
            &session,
            "queryArtistOverview",
            QUERY_HASH,
            variables,
        )
        .await?;
        let profile = parse(&answer)?;
        tracing::info!(
            %id,
            biography = profile.biography.is_some(),
            similar = profile.similar.len(),
            "artist profile"
        );
        Ok(profile)
    }
}

impl ArtistProfiles for LibrespotArtistProfiles {
    fn profile(&self, id: ArtistId) -> ProfileFuture<'_> {
        Box::pin(async move {
            tokio::time::timeout(TIMEOUT, self.read(&id))
                .await
                .unwrap_or_else(|_| Err(CatalogError::Network("no answer from Spotify".into())))
        })
    }
}

fn parse(answer: &Value) -> Result<ArtistProfile, CatalogError> {
    let artist = answer.pointer("/data/artistUnion");
    let Some(artist) = artist.filter(|a| a.get("profile").is_some()) else {
        return Err(refused(answer, "no artist in the answer"));
    };
    let biography = artist.pointer("/profile/biography/text");
    let similar = artist.pointer("/relatedContent/relatedArtists/items");
    Ok(ArtistProfile {
        biography: biography
            .and_then(Value::as_str)
            .map(paragraphs)
            .filter(|b| !b.is_empty()),
        similar: similar
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(similar_artist)
            .collect(),
    })
}

/// Plain text without empty lines.
fn paragraphs(html: &str) -> String {
    let text = plain_text(html);
    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    lines.collect::<Vec<_>>().join("\n")
}

fn similar_artist(item: &Value) -> Option<Artist> {
    let id = item.get("uri")?.as_str()?.strip_prefix("spotify:artist:")?;
    Some(Artist {
        id: ArtistId::new(id),
        name: item.pointer("/profile/name")?.as_str()?.to_owned(),
        images: images(item.pointer("/visuals/avatarImage/sources")),
        genres: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_gives_the_biography_and_similar_artists() {
        let answer = serde_json::json!({ "data": { "artistUnion": {
            "__typename": "Artist",
            "profile": {
                "name": "Muse",
                "biography": { "text": "The <a href=\"spotify:album:x\">album</a> &amp; more.\r\n\r\n Out now. " },
            },
            "relatedContent": { "relatedArtists": { "totalCount": 40, "items": [
                {
                    "uri": "spotify:artist:r1",
                    "profile": { "name": "Franz Ferdinand" },
                    "visuals": { "avatarImage": { "sources": [
                        { "url": "https://i.scdn.co/image/a", "width": 640, "height": 640 }
                    ] } },
                },
                { "uri": "spotify:artist:r2", "profile": { "name": "Placebo" },
                  "visuals": { "avatarImage": null } },
                { "uri": "", "profile": { "name": "Broken" } },
            ] } },
        } } });
        let p = parse(&answer).unwrap();
        assert_eq!(p.biography.as_deref(), Some("The album & more.\nOut now."));
        let names: Vec<_> = p.similar.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Franz Ferdinand", "Placebo"]);
        assert_eq!(p.similar[0].id.as_str(), "r1");
        assert_eq!(p.similar[0].images[0].width, Some(640));
    }

    #[test]
    fn a_new_artist_has_neither_and_that_is_not_an_error() {
        let answer = serde_json::json!({ "data": { "artistUnion": {
            "profile": { "name": "New", "biography": { "text": "" } },
        } } });
        assert_eq!(parse(&answer), Ok(ArtistProfile::default()));
    }

    #[test]
    fn a_refused_query_is_an_error() {
        let refused = serde_json::json!({ "errors": [{ "message": "PersistedQueryNotFound" }] });
        assert_eq!(
            parse(&refused),
            Err(CatalogError::Decode("PersistedQueryNotFound".into()))
        );
        let nobody = serde_json::json!({ "data": { "artistUnion": { "__typename": "NotFound" } } });
        assert!(parse(&nobody).is_err());
    }
}
