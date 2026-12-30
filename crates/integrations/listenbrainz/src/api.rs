//! Calls to the ListenBrainz API (<https://listenbrainz.readthedocs.io>).

use crate::{Play, Song};
use reqwest::{Method, StatusCode};
use serde_json::{json, Map, Value};
use std::time::Duration;

pub(crate) const API: &str = "https://api.listenbrainz.org";

/// Plays sent at once. ListenBrainz takes up to 1000.
pub(crate) const BATCH: usize = 100;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum ApiError {
    /// No network, or ListenBrainz has a problem of its own: worth trying again.
    #[error("{0}")]
    Temporary(String),
    /// The token is wrong, or the user made a new one since.
    #[error("the token is not valid")]
    BadToken,
    /// What was sent is wrong, and would be the next time too.
    #[error("bad request: {0}")]
    BadRequest(String),
}

#[derive(Clone)]
pub(crate) struct Api {
    http: reqwest::Client,
    url: String,
}

impl Api {
    pub fn new(url: String, proxy: Option<reqwest::Proxy>) -> Self {
        let mut builder = reqwest::Client::builder();
        if let Some(proxy) = proxy {
            builder = builder.proxy(proxy);
        }
        let http = builder
            .user_agent(concat!("Duckify/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        Self { http, url }
    }

    /// The name of the user the token belongs to.
    pub async fn user(&self, token: &str) -> Result<String, ApiError> {
        let answer = self
            .call(Method::GET, "/1/validate-token", token, None)
            .await?;
        if answer["valid"].as_bool() == Some(false) {
            return Err(ApiError::BadToken);
        }
        let name = answer["user_name"].as_str().filter(|n| !n.is_empty());
        name.map(str::to_owned)
            .ok_or_else(|| ApiError::Temporary("unreadable answer".into()))
    }

    pub async fn now_playing(&self, token: &str, song: &Song) -> Result<(), ApiError> {
        let listen = json!({ "track_metadata": metadata(song) });
        self.submit(token, "playing_now", vec![listen]).await
    }

    pub async fn listened(&self, token: &str, plays: &[Play]) -> Result<(), ApiError> {
        let listens: Vec<_> = plays
            .iter()
            .map(|p| json!({ "listened_at": p.at, "track_metadata": metadata(&p.song) }))
            .collect();
        // "single" takes exactly one.
        let kind = if listens.len() == 1 {
            "single"
        } else {
            "import"
        };
        self.submit(token, kind, listens).await
    }

    async fn submit(&self, token: &str, kind: &str, listens: Vec<Value>) -> Result<(), ApiError> {
        let body = json!({ "listen_type": kind, "payload": listens });
        self.call(Method::POST, "/1/submit-listens", token, Some(body))
            .await?;
        Ok(())
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        token: &str,
        body: Option<Value>,
    ) -> Result<Value, ApiError> {
        tracing::debug!(target: "api", "{method} ListenBrainz {path}");
        let network = |e: reqwest::Error| ApiError::Temporary(e.to_string());
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.url))
            .header("Authorization", format!("Token {token}"));
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().await.map_err(network)?;
        let status = response.status();
        let body = response.text().await.map_err(network)?;
        let answer = serde_json::from_str::<Value>(&body);
        match status {
            StatusCode::UNAUTHORIZED => Err(ApiError::BadToken),
            StatusCode::BAD_REQUEST => {
                let answer = answer.unwrap_or_default();
                let message = answer["error"].as_str().unwrap_or("no reason given");
                Err(ApiError::BadRequest(message.to_owned()))
            }
            // Without a readable body it is not ListenBrainz that answers, but something
            // in front of it.
            s if s.is_success() => {
                answer.map_err(|_| ApiError::Temporary("unreadable answer".into()))
            }
            // Too many calls, or a failure on their side.
            s => Err(ApiError::Temporary(format!("server answered {s}"))),
        }
    }
}

/// What is not known is left out, as ListenBrainz asks.
fn metadata(song: &Song) -> Value {
    let mut info = Map::new();
    info.insert("media_player".into(), "Duckify".into());
    info.insert("submission_client".into(), "Duckify".into());
    let version = env!("CARGO_PKG_VERSION");
    info.insert("submission_client_version".into(), version.into());
    info.insert("music_service".into(), "spotify.com".into());
    let page = format!("https://open.spotify.com/track/{}", song.id);
    info.insert("origin_url".into(), page.clone().into());
    info.insert("spotify_id".into(), page.into());
    info.insert("duration_ms".into(), (song.seconds * 1000).into());
    if song.number > 0 {
        info.insert("tracknumber".into(), song.number.into());
    }
    let mut metadata = json!({
        "artist_name": song.artist,
        "track_name": song.title,
        "additional_info": info,
    });
    if let Some(album) = &song.album {
        metadata["release_name"] = album.as_str().into();
    }
    metadata
}
