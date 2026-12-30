//! Links to Spotify's pages, for sharing.

use duckify_app::{AppState, PlayContext};
use duckify_domain::{AlbumId, ArtistId, PlaylistId, Track};

/// A page on open.spotify.com and what it is called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareLink {
    pub title: String,
    pub url: String,
}

impl ShareLink {
    /// Local files have an empty or a `spotify:local:` ID.
    fn has_page(id: &str) -> bool {
        !id.is_empty() && !id.contains(':')
    }

    /// Whether Spotify knows the song, so it can be liked or added to a playlist.
    pub fn on_spotify(t: &Track) -> bool {
        t.id.is_episode() || Self::has_page(t.id.as_str())
    }

    /// `None` for what has no page.
    fn new(kind: &str, id: &str, title: String) -> Option<Self> {
        Self::has_page(id).then(|| Self {
            // The share window of Windows does not open without a title.
            title: if title.is_empty() {
                "Spotify".into()
            } else {
                title
            },
            url: format!("https://open.spotify.com/{kind}/{id}"),
        })
    }

    pub fn track(t: &Track) -> Option<Self> {
        let (kind, id) = match t.id.episode_id() {
            Some(id) => ("episode", id),
            None => ("track", t.id.as_str()),
        };
        Self::new(kind, id, titled(&t.name, &t.artist_names()))
    }

    pub fn album(s: &AppState, id: &AlbumId) -> Option<Self> {
        let title = s.album(id).map_or_else(String::new, |a| {
            let artists: Vec<_> = a.artists.iter().map(|a| a.name.as_str()).collect();
            titled(&a.name, &artists.join(", "))
        });
        let (kind, id) = match id.show_id() {
            Some(id) => ("show", id),
            None => ("album", id.as_str()),
        };
        Self::new(kind, id, title)
    }

    pub fn artist(s: &AppState, id: &ArtistId) -> Option<Self> {
        let name = s.artist(id).map(|a| a.name.clone());
        Self::new("artist", id.as_str(), name.unwrap_or_default())
    }

    pub fn playlist(s: &AppState, id: &PlaylistId) -> Option<Self> {
        let found = s.search.results.iter().flat_map(|r| &r.playlists.items);
        let name = s
            .library
            .playlist(id)
            .or_else(|| found.into_iter().find(|p| p.id == *id))
            .map(|p| p.name.clone());
        Self::new("playlist", id.as_str(), name.unwrap_or_default())
    }

    /// The page of an open list; Liked Songs have none that others can open.
    pub fn list(s: &AppState, list: &PlayContext) -> Option<Self> {
        match list {
            PlayContext::Album(id) => Self::album(s, id),
            PlayContext::Artist(id) => Self::artist(s, id),
            PlayContext::Playlist(id) => Self::playlist(s, id),
            _ => None,
        }
    }
}

fn titled(name: &str, artists: &str) -> String {
    if artists.is_empty() {
        name.to_owned()
    } else {
        format!("{name} · {artists}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::testing::fake_track;

    #[test]
    fn a_song_links_to_its_page() {
        let link = ShareLink::track(&fake_track("t1", "Prva", "A", "al1")).unwrap();
        assert_eq!(link.title, "Prva · A");
        assert_eq!(link.url, "https://open.spotify.com/track/t1");
        let episode = fake_track("spotify:episode:e1", "Prva", "A", "");
        assert!(ShareLink::on_spotify(&episode));
        let link = ShareLink::track(&episode).unwrap();
        assert_eq!(link.url, "https://open.spotify.com/episode/e1");
    }

    #[test]
    fn a_podcast_links_to_its_page() {
        let show = PlayContext::Album(AlbumId::show("s1"));
        let link = ShareLink::list(&AppState::default(), &show).unwrap();
        assert_eq!(link.url, "https://open.spotify.com/show/s1");
    }

    #[test]
    fn local_files_and_liked_songs_have_no_link() {
        for id in ["", "spotify:local:x:y:z:1"] {
            assert_eq!(ShareLink::track(&fake_track(id, "Prva", "A", "")), None);
        }
        let s = AppState::default();
        assert_eq!(ShareLink::list(&s, &PlayContext::SavedTracks), None);
        assert_eq!(ShareLink::list(&s, &PlayContext::Album("".into())), None);
    }

    #[test]
    fn a_page_that_is_not_loaded_still_has_a_link_with_a_title() {
        let link = ShareLink::list(&AppState::default(), &PlayContext::Playlist("p1".into()));
        assert_eq!(
            link,
            Some(ShareLink {
                title: "Spotify".into(),
                url: "https://open.spotify.com/playlist/p1".into(),
            })
        );
    }
}
