//! What Spotify's own web player asks for its pages.
//!
//! It is not documented and can stop working at any time, so only extras come from here.

use crate::recommendations::spotify_error;
use duckify_domain::{CatalogError, Image};
use librespot_core::Session;
use serde_json::Value;
use std::time::Duration;

const ENDPOINT: &str = "https://api-partner.spotify.com/pathfinder/v2/query";

/// `hash` names the query on Spotify's side; the server keeps its text.
pub(crate) async fn query(
    http: &reqwest::Client,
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
    let answer = http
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

/// An answer without the expected part: Spotify's reason, or else `otherwise`.
pub(crate) fn refused(answer: &Value, otherwise: &str) -> CatalogError {
    let reason = answer.pointer("/errors/0/message").and_then(Value::as_str);
    CatalogError::Decode(reason.unwrap_or(otherwise).to_owned())
}

pub(crate) fn images(sources: Option<&Value>) -> Vec<Image> {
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
