//! Reading the page on screen from Spotify again.

use duckify_app::{
    Action, App, AppHandle, AppState, ListSource, OpenPage, PlayContext, PlaybackStatus,
    SessionStatus,
};
use duckify_domain::testing::{
    fake_playlist, fake_track, FakeAuth, FakeCatalog, FakeSink, FakeTrackSource,
};
use duckify_domain::{AudioFormat, CatalogError, TrackId};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;

/// 80 songs, all of them liked; the first two are in the playlist "p".
struct Setup {
    catalog: Arc<FakeCatalog>,
    app: App,
    cleared: Arc<AtomicUsize>,
}

async fn setup() -> Setup {
    let all: Vec<_> = (0..80)
        .map(|i| fake_track(&format!("t{i}"), &format!("t{i}"), "ar", "al"))
        .collect();
    let ids: Vec<TrackId> = all.iter().map(|t| t.id.clone()).collect();
    let mut catalog = FakeCatalog::with_tracks(all);
    catalog.saved = std::sync::Mutex::new(ids.clone());
    let mut p = fake_playlist("p", "Moja lista");
    p.snapshot_id = Some("v1".into());
    catalog.add_playlist(p, ids[..2].to_vec());
    let catalog = Arc::new(catalog);
    let mut sink = FakeSink::new(AudioFormat::CD);
    sink.capacity = Some(AudioFormat::CD.samples_for(Duration::from_millis(300)));
    let source = FakeTrackSource::new().with_track("t0", 440.0, Duration::from_secs(30));
    let cleared = Arc::new(AtomicUsize::new(0));
    let count = cleared.clone();
    let app = App::builder(source, sink, catalog.clone(), Arc::new(FakeAuth::default()))
        .clear_api_cache(Arc::new(move || {
            count.fetch_add(1, SeqCst);
        }))
        .build()
        .unwrap();
    let h = app.handle();
    h.login();
    until(&h, |s| {
        matches!(s.session, SessionStatus::LoggedIn(_)) && s.library.playlists.loaded().is_some()
    })
    .await;
    cleared.store(0, SeqCst);
    Setup {
        catalog,
        app,
        cleared,
    }
}

async fn until(h: &AppHandle, pred: impl Fn(&AppState) -> bool) -> AppState {
    let mut rx = h.subscribe();
    let wait = async {
        loop {
            let state = rx.borrow_and_update().clone();
            if pred(&state) {
                return state;
            }
            rx.changed().await.unwrap();
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("state not reached")
}

fn shown(s: &AppState) -> usize {
    s.library.open.as_ref().map_or(0, |l| l.tracks.len())
}

fn playlist() -> ListSource {
    ListSource::Playlist("p".into())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_playlist_changed_on_the_phone_shows_and_the_music_plays_on() {
    let Setup {
        catalog,
        app,
        cleared,
    } = setup().await;
    let h = app.handle();
    h.open_playlist("p".into());
    let s = until(&h, |s| shown(s) == 2).await;
    let tracks = s.library.open.unwrap().tracks;
    h.play(&tracks, 0, PlayContext::Playlist("p".into()));
    until(&h, |s| s.playback.status == PlaybackStatus::Playing).await;

    {
        let mut all = catalog.playlists.lock().unwrap();
        all[0].0.snapshot_id = Some("v2".into());
        all[0].1.push("t2".into());
    }
    catalog.add_playlist(fake_playlist("q", "Nova"), vec![]);
    // Opening it again is not enough: it was read a moment ago.
    h.open_playlist("p".into());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(shown(&h.state()), 2);

    h.reload(OpenPage::List(playlist()));
    h.reload(OpenPage::List(playlist()));
    let s = until(&h, |s| {
        shown(s) == 3 && s.library.playlists.loaded().is_some_and(|l| l.len() == 2)
    })
    .await;
    assert_eq!(s.playback.status, PlaybackStatus::Playing);
    assert_eq!(s.playback.track, Some("t0".into()));
    assert_eq!(cleared.load(SeqCst), 1, "the second one came too soon");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_that_did_not_change_stays_whole() {
    let Setup { app, .. } = setup().await;
    let h = app.handle();
    h.open_saved_tracks();
    until(&h, |s| shown(s) == 50).await;
    h.load_whole(ListSource::Saved);
    until(&h, |s| shown(s) == 80).await;

    let mut actions = h.actions();
    h.reload(OpenPage::List(ListSource::Saved));
    let unchanged = async {
        while actions.recv().await.unwrap() != Action::ListUnchanged(ListSource::Saved) {}
    };
    tokio::time::timeout(Duration::from_secs(5), unchanged)
        .await
        .expect("asked what changed");
    let s = until(&h, |s| !s.library.open.as_ref().unwrap().refreshing).await;
    assert_eq!(shown(&s), 80);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_on_screen_stays_when_the_reload_fails() {
    let Setup { catalog, app, .. } = setup().await;
    let h = app.handle();
    h.open_playlist("p".into());
    until(&h, |s| shown(s) == 2).await;

    *catalog.playlists_fail.lock().unwrap() = Some(CatalogError::Network("offline".into()));
    catalog.playlists.lock().unwrap().clear();
    h.reload(OpenPage::List(playlist()));
    // One message for the playlists and one for the list, which fail differently here.
    let s = until(&h, |s| {
        s.notices.iter().filter(|n| !n.brief).count() == 2
            && !s.library.open.as_ref().unwrap().refreshing
    })
    .await;
    assert_eq!(shown(&s), 2);
    assert!(s.library.open.unwrap().error.is_none());
    assert_eq!(s.library.playlists.loaded().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn library_and_home_read_their_own_lists_again() {
    let Setup { catalog, app, .. } = setup().await;
    let h = app.handle();
    h.load_collection();
    until(&h, |s| s.library.saved_albums.loaded().is_some()).await;
    let reads = catalog.album_reads.load(SeqCst);
    h.load_collection();
    h.reload(OpenPage::Home);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(catalog.album_reads.load(SeqCst), reads);
    h.reload(OpenPage::Library);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(catalog.album_reads.load(SeqCst), reads + 1);

    // Home: what the phone played in the meantime.
    let Setup { catalog, app, .. } = setup().await;
    let h = app.handle();
    assert!(h.state().library.recently_played.is_empty());
    *catalog.heard.lock().unwrap() = vec![duckify_domain::ports::HeardTrack {
        track: "t1".into(),
        played_at: "2027-01-01T00:00:00Z".into(),
        from: Some(duckify_domain::ports::PlayedFrom::Playlist("p".into())),
    }];
    h.reload(OpenPage::Home);
    until(&h, |s| !s.library.recently_played.is_empty()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_is_repeated() {
    let Setup { catalog, app, .. } = setup().await;
    let h = app.handle();
    h.search("t1");
    until(&h, |s| s.search.results.is_some() && !s.search.loading).await;
    h.reload(OpenPage::Search);
    let wait = async {
        while catalog.searches.load(SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("searched again");
}
