//! Where short links from Spotify's phone app (`spotify.link`) lead.
//!
//! The Web API does not know them. The link redirects, or answers with a page that has
//! the full link in it. No login goes along.

use duckify_domain::ports::{LinkFuture, ShortLinks};
use duckify_domain::{CatalogError, SpotifyLink};
use reqwest::header::LOCATION;
use reqwest::redirect::Policy;
use std::time::Duration;

/// To a browser the link offers the app to download, and to a tool its target.
const USER_AGENT: &str = "curl/8.7.1";
const MAX_STEPS: usize = 5;

pub struct SpotifyShortLinks {
    client: reqwest::Client,
}

impl SpotifyShortLinks {
    /// Through this proxy; `None` = the system's, if it has one.
    pub fn through(proxy: Option<reqwest::Proxy>) -> Result<Self, CatalogError> {
        let mut builder = reqwest::Client::builder();
        if let Some(proxy) = proxy {
            builder = builder.proxy(proxy);
        }
        let client = builder
            .timeout(Duration::from_secs(15))
            .user_agent(USER_AGENT)
            // Followed by hand, to go no further than Spotify's short links.
            .redirect(Policy::none())
            .build()
            .map_err(|e| CatalogError::Other(format!("HTTP client: {e}")))?;
        Ok(Self { client })
    }

    async fn follow(&self, url: &str) -> Result<String, CatalogError> {
        let network = |e: reqwest::Error| CatalogError::Network(e.without_url().to_string());
        let mut url = url.to_owned();
        for _ in 0..MAX_STEPS {
            let answer = self.client.get(&url).send().await.map_err(network)?;
            let status = answer.status();
            let next = match answer.headers().get(LOCATION) {
                Some(to) if status.is_redirection() => to.to_str().ok().map(str::to_owned),
                _ if status.is_server_error() => {
                    let status = status.as_u16();
                    return Err(CatalogError::Server { status });
                }
                _ => link_in(&answer.text().await.map_err(network)?),
            };
            let next = next.ok_or(CatalogError::NotFound)?;
            match SpotifyLink::parse(&next) {
                Some(SpotifyLink::Short(short)) => url = short,
                Some(_) => return Ok(next),
                None => return Err(CatalogError::NotFound),
            }
        }
        Err(CatalogError::NotFound)
    }
}

impl ShortLinks for SpotifyShortLinks {
    fn target<'a>(&'a self, url: &'a str) -> LinkFuture<'a> {
        Box::pin(self.follow(url))
    }
}

/// The first link in a page that Duckify can open, or else the first to a podcast.
fn link_in(page: &str) -> Option<String> {
    const START: &str = "https://open.spotify.com/";
    let links = page.match_indices(START).map(|(at, _)| {
        let rest = &page[at..];
        let end = rest.find(|c: char| c.is_whitespace() || "\"'<>\\&?#)".contains(c));
        &rest[..end.unwrap_or(rest.len())]
    });
    let mut podcast = None;
    for link in links {
        match SpotifyLink::parse(link) {
            Some(SpotifyLink::Podcast) => podcast = podcast.or(Some(link)),
            None | Some(SpotifyLink::Other | SpotifyLink::Short(_)) => {}
            Some(_) => return Some(link.to_owned()),
        }
    }
    podcast.map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_link_is_found_in_the_page() {
        let song = "https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC";
        let page = format!(
            r#"<link href="https://open.spotify.com/"><a href="{song}?si=1&amp;x=2">Open</a>"#
        );
        assert_eq!(link_in(&page).as_deref(), Some(song));
        let script = format!("window.top.location.replace('{song}')");
        assert_eq!(link_in(&script).as_deref(), Some(song));
        let show = song.replace("track", "show");
        assert_eq!(link_in(&show), Some(show.clone()));
        assert_eq!(
            link_in("<a href=\"https://www.spotify.com/download\">"),
            None
        );
    }
}
