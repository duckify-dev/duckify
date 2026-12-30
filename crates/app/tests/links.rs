//! Links to Spotify pasted into the search.

use duckify_app::{App, AppHandle, LinkProblem, RecentSearch, SearchState};
use duckify_domain::ports::{LinkFuture, ShortLinks};
use duckify_domain::testing::{
    fake_playlist, fake_track, FakeAuth, FakeCatalog, FakePersonalPlaylists, FakeSink,
    FakeTrackSource,
};
use duckify_domain::{Album, AlbumId, AlbumKind, Artist, AudioFormat, CatalogError, TrackId};
use std::sync::Arc;
use std::time::Duration;

/// The fakes stand for pages with these IDs.
const SONG: &str = "1111111111111111111111";
const ALBUM: &str = "2222222222222222222222";
const ARTIST: &str = "3333333333333333333333";
const PLAYLIST: &str = "4444444444444444444444";
const MIX: &str = "37i9dQZF1E4444444444mx";
const EDITORIAL: &str = "37i9dQZF1DX44444444444";
const SHOW: &str = "6666666666666666666666";
const EPISODE: &str = "7777777777777777777777";
const NOTHING: &str = "5555555555555555555555";

struct Short;
impl ShortLinks for Short {
    fn target<'a>(&'a self, url: &'a str) -> LinkFuture<'a> {
        let to = match url {
            "https://spotify.link/album" => {
                Ok(format!("https://open.spotify.com/album/{ALBUM}?si=x"))
            }
            "https://spotify.link/down" => Err(CatalogError::Network("down".into())),
            _ => Err(CatalogError::NotFound),
        };
        Box::pin(std::future::ready(to))
    }
}

fn app() -> App {
    let song = fake_track(SONG, "Song", "Duck", ALBUM);
    let show = AlbumId::show(SHOW);
    let episode = TrackId::episode(EPISODE);
    let episode = fake_track(episode.as_str(), "Episode", "Quack", show.as_str());
    let mut c = FakeCatalog::with_tracks(vec![song.clone(), episode]);
    c.albums = vec![Album {
        id: ALBUM.into(),
        name: "Album".into(),
        kind: AlbumKind::Album,
        artists: song.artists.clone(),
        images: vec![],
        release_date: None,
        total_tracks: 1,
    }];
    c.albums.push(Album {
        id: show,
        name: "Podcast".into(),
        kind: AlbumKind::Show,
        ..c.albums[0].clone()
    });
    c.artists = vec![Artist {
        id: ARTIST.into(),
        name: "Duck".into(),
        images: vec![],
        genres: vec![],
    }];
    c.add_playlist(fake_playlist(PLAYLIST, "List"), vec![song.id]);
    let personal = FakePersonalPlaylists {
        playlists: vec![fake_playlist(MIX, "Daily Mix 1")],
        ..Default::default()
    };
    App::builder(
        FakeTrackSource::new(),
        FakeSink::new(AudioFormat::CD),
        Arc::new(c),
        Arc::new(FakeAuth::default()),
    )
    .search_debounce(Duration::from_millis(1))
    .personal_playlists(Arc::new(personal))
    .short_links(Arc::new(Short))
    .build()
    .unwrap()
}

/// The search once it is done with `text`.
async fn paste(h: &AppHandle, text: &str) -> SearchState {
    let mut rx = h.subscribe();
    h.search(text);
    let done = async {
        let done = rx.wait_for(|s| s.search.query == text && !s.search.loading);
        done.await.unwrap().search.clone()
    };
    let search = tokio::time::timeout(Duration::from_secs(5), done).await;
    search.expect("no answer")
}

fn name(found: &RecentSearch) -> &str {
    match found {
        RecentSearch::Query(q) => q,
        RecentSearch::Track(t) => &t.name,
        RecentSearch::Album(a) => &a.name,
        RecentSearch::Artist(a) => &a.name,
        RecentSearch::Playlist(p) => &p.name,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_open_and_a_song_is_the_only_result() {
    let app = app();
    let h = app.handle();
    for (link, expected) in [
        (format!("spotify:album:{ALBUM}"), "Album"),
        ("https://spotify.link/album".into(), "Album"),
        (format!("https://open.spotify.com/artist/{ARTIST}"), "Duck"),
        (
            format!("https://open.spotify.com/intl-de/playlist/{PLAYLIST}?si=x"),
            "List",
        ),
        (
            format!("https://open.spotify.com/show/{SHOW}?si=x"),
            "Podcast",
        ),
    ] {
        let s = paste(&h, &link).await;
        assert_eq!(s.opens.as_ref().map(name), Some(expected), "{link}");
        assert_eq!(s.link_problem, None);
    }
    for (page, expected) in [
        (format!("track/{SONG}"), "Song"),
        (format!("episode/{EPISODE}"), "Episode"),
    ] {
        let s = paste(&h, &format!("https://open.spotify.com/{page}")).await;
        assert_eq!(s.opens, None);
        let results = s.results.unwrap();
        assert_eq!(results.tracks.items.len(), 1);
        assert_eq!(results.tracks.items[0].name, expected);
        assert!(results.albums.items.is_empty() && results.playlists.items.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_that_does_not_open_says_why() {
    let app = app();
    let h = app.handle();
    paste(&h, "Song").await;
    for (link, problem) in [
        (format!("spotify:track:{NOTHING}"), LinkProblem::Missing),
        (format!("spotify:album:{NOTHING}"), LinkProblem::Missing),
        (format!("spotify:artist:{NOTHING}"), LinkProblem::Missing),
        (format!("spotify:playlist:{NOTHING}"), LinkProblem::Missing),
        ("https://spotify.link/gone".into(), LinkProblem::Missing),
        (
            format!("spotify:playlist:{EDITORIAL}"),
            LinkProblem::SpotifysPlaylist,
        ),
        (format!("spotify:episode:{NOTHING}"), LinkProblem::Missing),
        (format!("spotify:show:{NOTHING}"), LinkProblem::Missing),
        (
            "https://open.spotify.com/genre/x".into(),
            LinkProblem::Unsupported,
        ),
    ] {
        let s = paste(&h, &link).await;
        assert_eq!(s.link_problem, Some(problem), "{link}");
        assert_eq!((s.opens, s.results, s.error), (None, None, None));
    }
    // Something passing: not said to be missing.
    let s = paste(&h, "https://spotify.link/down").await;
    assert_eq!(s.link_problem, None);
    assert!(s.error.is_some());
    // The next search starts clean.
    let s = paste(&h, "Song").await;
    assert_eq!((s.link_problem, s.error), (None, None));
    assert_eq!(s.results.unwrap().tracks.items.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mix_from_home_opens_although_the_web_api_does_not_know_it() {
    let app = app();
    let h = app.handle();
    h.login();
    let mut rx = h.subscribe();
    let known = rx.wait_for(|s| s.library.playlist(&MIX.into()).is_some());
    let known = tokio::time::timeout(Duration::from_secs(5), known).await;
    drop(known.expect("no mixes").unwrap());
    let s = paste(&h, &format!("https://open.spotify.com/playlist/{MIX}")).await;
    assert_eq!(s.opens.as_ref().map(name), Some("Daily Mix 1"));
}
