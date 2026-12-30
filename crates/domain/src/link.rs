//! Links to Spotify's pages, in the shapes in which people copy them.

use crate::{AlbumId, ArtistId, PlaylistId, TrackId};

/// Every Spotify ID is this many letters and digits.
const ID_CHARS: usize = 22;

/// What a link leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpotifyLink {
    /// A song, or an episode of a podcast.
    Track(TrackId),
    /// An album, or a podcast.
    Album(AlbumId),
    Artist(ArtistId),
    Playlist(PlaylistId),
    /// A short link from the phone app. Only Spotify knows where it leads.
    Short(String),
    /// Some other page of Spotify, or a link that is cut off.
    Other,
}

impl SpotifyLink {
    /// `None` when the text is not a link to Spotify, so it is something to search for.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.contains(char::is_whitespace) {
            return None;
        }
        if let Some(uri) = strip_prefix(text, "spotify:") {
            // "spotify:" alone is still being typed.
            let uri = uri.split(['?', '#']).next().unwrap_or_default();
            return (!uri.is_empty()).then(|| Self::page(uri.split(':')));
        }
        let address = strip_prefix(text, "https://")
            .or_else(|| strip_prefix(text, "http://"))
            .unwrap_or(text);
        let address = address.split(['?', '#']).next().unwrap_or_default();
        let (host, path) = address.split_once('/').unwrap_or((address, ""));
        let path = path.trim_end_matches('/');
        match host.to_ascii_lowercase().as_str() {
            "open.spotify.com" | "play.spotify.com" => Some(Self::page(path.split('/'))),
            host @ ("spotify.link" | "spotify.app.link") => Some(if is_code(path) {
                Self::Short(format!("https://{host}/{path}"))
            } else {
                Self::Other
            }),
            _ => None,
        }
    }

    fn page<'a>(parts: impl Iterator<Item = &'a str>) -> Self {
        // The language of the page and the player for other sites change nothing.
        let mut parts = parts
            .skip_while(|p| p.is_empty() || p.starts_with("intl-") || *p == "embed")
            .peekable();
        // Playlists used to be under their owner: "user/<name>/playlist/<id>".
        if parts.peek() == Some(&"user") {
            parts.nth(1);
        }
        let (kind, id) = (parts.next(), parts.next());
        let id = id.filter(|id| id.len() == ID_CHARS && is_code(id));
        match (kind, id) {
            (Some("track"), Some(id)) => Self::Track(id.into()),
            (Some("album"), Some(id)) => Self::Album(id.into()),
            (Some("artist"), Some(id)) => Self::Artist(id.into()),
            (Some("playlist"), Some(id)) => Self::Playlist(id.into()),
            (Some("episode"), Some(id)) => Self::Track(TrackId::episode(id)),
            (Some("show"), Some(id)) => Self::Album(AlbumId::show(id)),
            _ => Self::Other,
        }
    }
}

fn strip_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let start = text.get(..prefix.len())?;
    start
        .eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

fn is_code(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "4uLU6hMCjMI75M1A2tKUQC";

    fn parse(text: &str) -> Option<SpotifyLink> {
        SpotifyLink::parse(&text.replace("ID", ID))
    }

    #[test]
    fn a_song_in_every_shape() {
        for text in [
            "https://open.spotify.com/track/ID",
            "  https://open.spotify.com/track/ID?si=0a1b2c3d&utm_source=copy-link \n",
            "https://open.spotify.com/intl-de/track/ID?si=x",
            "https://open.spotify.com/intl-pt-BR/track/ID/",
            "https://open.spotify.com/embed/track/ID?utm_source=generator",
            "HTTPS://Open.Spotify.com/track/ID#1:02",
            "http://play.spotify.com/track/ID",
            "open.spotify.com/track/ID",
            "spotify:track:ID",
            "spotify:track:ID?si=x",
            "Spotify:track:ID#0:30",
        ] {
            assert_eq!(parse(text), Some(SpotifyLink::Track(ID.into())), "{text}");
        }
    }

    #[test]
    fn other_kinds() {
        for (text, link) in [
            ("open.spotify.com/album/ID", SpotifyLink::Album(ID.into())),
            (
                "https://open.spotify.com/album/ID?highlight=spotify:track:ID",
                SpotifyLink::Album(ID.into()),
            ),
            ("spotify:artist:ID", SpotifyLink::Artist(ID.into())),
            ("spotify:playlist:ID", SpotifyLink::Playlist(ID.into())),
            (
                "spotify:user:some.one:playlist:ID",
                SpotifyLink::Playlist(ID.into()),
            ),
            (
                "https://open.spotify.com/user/some.one/playlist/ID?si=x",
                SpotifyLink::Playlist(ID.into()),
            ),
            (
                "https://open.spotify.com/episode/ID?si=x",
                SpotifyLink::Track(TrackId::episode(ID)),
            ),
            ("spotify:show:ID", SpotifyLink::Album(AlbumId::show(ID))),
            (
                "https://spotify.link/hRkBrwub9xb?_p=x",
                SpotifyLink::Short("https://spotify.link/hRkBrwub9xb".into()),
            ),
        ] {
            assert_eq!(parse(text), Some(link), "{text}");
        }
    }

    #[test]
    fn what_cannot_be_opened_is_still_a_link() {
        for text in [
            "https://open.spotify.com",
            "https://open.spotify.com/track/",
            "https://open.spotify.com/track/4uLU6hMCjM",
            "https://open.spotify.com/track/../ID",
            "https://open.spotify.com/user/some.one",
            "https://open.spotify.com/concert/ID",
            "spotify:local:artist:album:title:200",
            "https://spotify.link/",
            "https://spotify.link/a/b",
        ] {
            assert_eq!(parse(text), Some(SpotifyLink::Other), "{text}");
        }
    }

    #[test]
    fn anything_else_is_searched_for() {
        for text in [
            "",
            "daft punk",
            "spotify",
            "spotify:",
            "Spotify: Sessions",
            "https://example.com/track/ID",
            "https://open.spotify.com.example.com/track/ID",
            "https://example.com/?u=https://open.spotify.com/track/ID",
            "listen open.spotify.com/track/ID",
            "š:track:ID",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }
}
