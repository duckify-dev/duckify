//! Links to Spotify's pages, for sharing.

use duckify_app::{AppState, PlayContext};
use duckify_domain::{Album, AlbumId, ArtistId, PlaylistId, Track};

/// A page on open.spotify.com and what it is called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareLink {
    pub title: String,
    pub url: String,
}

impl ShareLink {
    /// `None` for what has no page: local files have an empty or a `spotify:local:` ID.
    fn new(kind: &str, id: &str, title: String) -> Option<Self> {
        let known = !id.is_empty() && !id.contains(':');
        known.then(|| Self {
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
        Self::new("track", t.id.as_str(), titled(&t.name, &t.artist_names()))
    }

    pub fn album(s: &AppState, id: &AlbumId) -> Option<Self> {
        let title = find_album(s, id).map_or_else(String::new, |a| {
            let artists: Vec<_> = a.artists.iter().map(|a| a.name.as_str()).collect();
            titled(&a.name, &artists.join(", "))
        });
        Self::new("album", id.as_str(), title)
    }

    pub fn artist(s: &AppState, id: &ArtistId) -> Option<Self> {
        let page = s.library.artist.as_ref().and_then(|p| p.artist.loaded());
        let found = s.search.results.iter().flat_map(|r| &r.artists.items);
        let mut known = page.into_iter().chain(found).chain(&*s.library.top_artists);
        let name = known.find(|a| a.id == *id).map(|a| a.name.clone());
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

/// An album of any page that is loaded.
fn find_album<'a>(s: &'a AppState, id: &AlbumId) -> Option<&'a Album> {
    let open = s.library.open.as_ref().and_then(|l| l.album.as_ref());
    let artist = s.library.artist.as_ref().and_then(|p| p.albums.loaded());
    let found = s.search.results.iter().flat_map(|r| &r.albums.items);
    let artist = artist.into_iter().flat_map(|a| a.iter());
    open.into_iter()
        .chain(artist)
        .chain(found)
        .find(|a| a.id == *id)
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
