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

/// Texts come as HTML, with links to artists.
pub(crate) fn plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find(['<', '&']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find(if rest.starts_with('<') { '>' } else { ';' });
        let known = end.and_then(|end| Some((markup(&rest[..=end])?, end + 1)));
        // A lone "<" or "&" is only text.
        let (text, len) = known.unwrap_or((rest.chars().next(), 1));
        out.extend(text);
        rest = &rest[len..];
    }
    out + rest
}

/// What a tag ("nothing", or a line break) or an entity like `&amp;` stands for.
/// `None` when it is neither.
fn markup(s: &str) -> Option<Option<char>> {
    if let Some(tag) = s.strip_prefix('<') {
        let tag = tag.to_ascii_lowercase();
        let named = tag.starts_with(|c: char| c == '/' || c.is_ascii_alphabetic());
        let line = tag.starts_with("br") || tag.starts_with("/p>");
        return named.then_some(line.then_some('\n'));
    }
    let name = s.strip_prefix('&')?.strip_suffix(';')?;
    let number = name
        .strip_prefix('#')
        .and_then(|n| match n.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => n.parse().ok(),
        });
    let c = match name {
        "quot" => '"',
        "apos" => '\'',
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "nbsp" => ' ',
        _ => char::from_u32(number?)?,
    };
    Some(Some(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_plain_text() {
        let html = "<a href=\"spotify:artist:x\">Ed&#39;s</a> &quot;R&amp;B&quot; &#x26; soul<br/>AT&T; 1 < 2 & 3 > 2";
        assert_eq!(plain_text(html), "Ed's \"R&B\" & soul\nAT&T; 1 < 2 & 3 > 2");
        assert_eq!(plain_text("čisto"), "čisto");
        assert_eq!(plain_text("a <"), "a <");
    }
}
