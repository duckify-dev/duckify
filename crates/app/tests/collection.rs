//! Saved albums and followed artists, with fake adapters.

use duckify_app::{Access, App, AppHandle, AppState, SessionStatus};
use duckify_domain::ports::{
    AccessToken, AuthEvent, AuthObserver, AuthProvider, AuthState, BrowserPrompt, KeyValueStore,
    Permission,
};
use duckify_domain::testing::{fake_track, FakeAuth, FakeCatalog, FakeSink, FakeTrackSource};
use duckify_domain::{
    Album, AlbumKind, Artist, AudioFormat, AuthError, CatalogError, StorageError, UserProfile,
};
use std::collections::HashMap;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn album(id: &str) -> Album {
    Album {
        id: id.into(),
        name: id.into(),
        kind: AlbumKind::Album,
        artists: vec![],
        images: vec![],
        release_date: None,
        total_tracks: 1,
    }
}

fn artist(id: &str) -> Artist {
    Artist {
        id: id.into(),
        name: id.into(),
        images: vec![],
        genres: vec![],
    }
}

/// `al0`..`al119`, of which all but the first are saved, and three artists, two followed.
fn catalog() -> Arc<FakeCatalog> {
    let mut c = FakeCatalog::with_tracks(vec![fake_track("t1", "Pesma", "a", "al0")]);
    c.albums = (0..120).map(|i| album(&format!("al{i}"))).collect();
    c.artists = ["a", "B", "c"].map(artist).into();
    *c.saved_albums.lock().unwrap() = c.albums[1..].iter().map(|a| a.id.clone()).collect();
    *c.followed.lock().unwrap() = vec!["c".into(), "B".into()];
    Arc::new(c)
}

#[derive(Default)]
struct MemKv(Mutex<HashMap<String, Vec<u8>>>);

impl KeyValueStore for MemKv {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn put(&self, key: &str, value: &[u8], _: Option<Duration>) -> Result<(), StorageError> {
        self.0.lock().unwrap().insert(key.into(), value.to_vec());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), StorageError> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

/// The browser asks for the extra permission until `answer` gets something.
#[derive(Default)]
struct Auth {
    inner: FakeAuth,
    observer: Mutex<Option<AuthObserver>>,
    answer: Mutex<Option<Result<(), AuthError>>>,
    answered: tokio::sync::Notify,
    /// Gets the permission when the user gives it.
    catalog: Option<Arc<FakeCatalog>>,
}

impl Auth {
    fn answer(&self, r: Result<(), AuthError>) {
        *self.answer.lock().unwrap() = Some(r);
        self.answered.notify_one();
    }
}

impl AuthProvider for Auth {
    fn state(&self) -> AuthState {
        self.inner.state()
    }
    fn observe(&self, o: AuthObserver) {
        *self.observer.lock().unwrap() = Some(o);
    }
    async fn login(&self) -> Result<UserProfile, AuthError> {
        self.inner.login().await
    }
    async fn allow(&self, _: Permission) -> Result<(), AuthError> {
        self.observer.lock().unwrap().as_ref().unwrap()(AuthEvent::Browser(BrowserPrompt {
            url: "http://allow".into(),
            open_failed: false,
            second_step: false,
        }));
        self.answered.notified().await;
        let r = self.answer.lock().unwrap().take().unwrap();
        if let (Ok(()), Some(c)) = (&r, &self.catalog) {
            c.no_following.store(false, SeqCst);
        }
        r
    }
    async fn logout(&self) -> Result<(), AuthError> {
        self.inner.logout().await
    }
    async fn access_token(&self) -> Result<AccessToken, AuthError> {
        self.inner.access_token().await
    }
}

fn app(catalog: &Arc<FakeCatalog>, store: &Arc<MemKv>) -> (App, Arc<Auth>) {
    let auth = Arc::new(Auth {
        catalog: Some(catalog.clone()),
        ..Auth::default()
    });
    let sink = FakeSink::new(AudioFormat::CD);
    let app = App::builder(FakeTrackSource::new(), sink, catalog.clone(), auth.clone())
        .store(store.clone())
        .build()
        .unwrap();
    (app, auth)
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
    let end = tokio::time::timeout(Duration::from_secs(5), wait).await;
    end.expect("state not reached")
}

/// For what is not in the state.
async fn until_true(pred: impl Fn() -> bool) {
    for _ in 0..500 {
        if pred() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("not reached");
}

async fn log_in(h: &AppHandle) {
    h.login();
    until(h, |s| matches!(s.session, SessionStatus::LoggedIn(_))).await;
}

fn albums(s: &AppState) -> usize {
    s.library.saved_albums.loaded().map_or(0, |a| a.len())
}

fn names(s: &AppState) -> Vec<&str> {
    let list = s.library.followed.loaded().into_iter();
    list.flat_map(|a| a.iter()).map(|a| &*a.name).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_load_whole_when_asked_also_before_the_login() {
    let c = catalog();
    let (app, _) = app(&c, &Arc::default());
    let h = app.handle();
    // The page opened before the login ended.
    h.load_collection();
    log_in(&h).await;
    let s = until(&h, |s| albums(s) > 0 && !names(s).is_empty()).await;
    assert_eq!(albums(&s), 119);
    assert_eq!(names(&s), ["B", "c"]);
    assert_eq!(s.library.follow_access, Access::Allowed);
    assert_eq!(c.album_reads.load(SeqCst), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_alone_asks_for_nothing_and_the_saved_lists_show() {
    let (c, store) = (catalog(), Arc::<MemKv>::default());
    {
        let (app, _) = app(&c, &store);
        let h = app.handle();
        log_in(&h).await;
        h.load_collection();
        until(&h, |s| albums(s) > 0 && !names(s).is_empty()).await;
    }
    c.album_reads.store(0, SeqCst);
    let (app, _) = app(&c, &store);
    let h = app.handle();
    until(&h, |s| albums(s) == 119).await;
    log_in(&h).await;
    until(&h, |s| s.library.playlists.loaded().is_some()).await;
    assert_eq!(c.album_reads.load(SeqCst), 0);
    // Nothing changed on the server: the first page is enough.
    h.load_collection();
    until(&h, |s| s.library.follow_access == Access::Allowed).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(c.album_reads.load(SeqCst), 1);
    assert_eq!(albums(&h.state()), 119);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_album_is_saved_and_goes_back_if_refused() {
    let c = catalog();
    let (app, _) = app(&c, &Arc::default());
    let h = app.handle();
    log_in(&h).await;
    h.load_collection();
    until(&h, |s| albums(s) == 119).await;

    h.save_album(album("al0"), true);
    let s = until(&h, |s| s.notices.iter().any(|n| n.brief)).await;
    assert_eq!(s.library.saved_albums.loaded().unwrap()[0].id, "al0".into());
    assert_eq!(c.saved_albums.lock().unwrap()[0], "al0".into());

    *c.album_fails.lock().unwrap() = Some(CatalogError::NotFound);
    h.save_album(album("al5"), false);
    let s = until(&h, |s| s.notices.iter().any(|n| !n.brief)).await;
    assert!(s.library.has_album(&"al5".into()));
    assert_eq!(albums(&s), 120);
}

#[tokio::test(flavor = "multi_thread")]
async fn podcasts_are_a_list_of_their_own() {
    let mut c = Arc::into_inner(catalog()).unwrap();
    let show = Album {
        kind: AlbumKind::Show,
        ..album("spotify:show:s1")
    };
    c.albums.push(show.clone());
    let c = Arc::new(c);
    let kv = Arc::default();
    let (app, _) = app(&c, &kv);
    let h = app.handle();
    log_in(&h).await;
    h.load_collection();
    until(&h, |s| s.library.saved_shows.loaded().is_some()).await;
    h.save_album(show.clone(), true);
    let s = until(&h, |s| s.library.has_album(&show.id)).await;
    assert_eq!(s.library.saved_shows.loaded().unwrap().len(), 1);
    until_true(|| c.saved_shows.lock().unwrap().len() == 1).await;
    until(&h, |s| albums(s) == 119).await;
    assert_eq!(c.saved_albums.lock().unwrap().len(), 119);
}

#[tokio::test(flavor = "multi_thread")]
async fn following_waits_for_the_permission_of_an_old_login() {
    let c = catalog();
    c.no_following.store(true, SeqCst);
    let (app, auth) = app(&c, &Arc::default());
    let h = app.handle();
    log_in(&h).await;
    h.load_collection();
    // Opening pages does not ask for anything, and albums work.
    let s = until(&h, |s| s.library.follow_access == Access::Needed).await;
    assert!(s.notices.is_empty());
    until(&h, |s| albums(s) == 119).await;

    h.follow_artist(artist("a"), true);
    until(&h, |s| s.library.follow_access == Access::Asking).await;
    h.allow(Permission::Following);
    let waiting = |s: &AppState| matches!(s.library.follow_access, Access::Waiting(Some(_)));
    until(&h, waiting).await;
    auth.answer(Ok(()));
    let s = until(&h, |s| names(s).len() == 3).await;
    assert_eq!(names(&s), ["a", "B", "c"]);
    assert!(matches!(s.session, SessionStatus::LoggedIn(_)));
    until_true(|| c.followed.lock().unwrap().len() == 3).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_permission_changes_nothing() {
    let c = catalog();
    c.no_following.store(true, SeqCst);
    let (app, auth) = app(&c, &Arc::default());
    let h = app.handle();
    log_in(&h).await;
    // Not known yet that it is needed: Spotify says so.
    h.follow_artist(artist("a"), true);
    until(&h, |s| s.library.follow_access == Access::Asking).await;
    h.allow(Permission::Following);
    let waiting = |s: &AppState| matches!(s.library.follow_access, Access::Waiting(Some(_)));
    until(&h, waiting).await;
    auth.answer(Err(AuthError::Denied));
    let failed = Access::Failed(AuthError::Denied);
    until(&h, |s| s.library.follow_access == failed).await;

    // Again, and closed while the browser waits.
    h.allow(Permission::Following);
    until(&h, waiting).await;
    h.refuse(Permission::Following);
    let s = until(&h, |s| s.library.follow_access == Access::Needed).await;
    assert!(matches!(s.session, SessionStatus::LoggedIn(_)));
    assert!(!s.library.follows(&"a".into()));
    // The session still listens.
    h.logout();
    until(&h, |s| s.session == SessionStatus::LoggedOut).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn logout_forgets_the_lists_also_during_the_question() {
    let (c, store) = (catalog(), Arc::<MemKv>::default());
    let (app, _) = app(&c, &store);
    let h = app.handle();
    log_in(&h).await;
    h.load_collection();
    until(&h, |s| albums(s) > 0 && !names(s).is_empty()).await;
    assert!(store.get("collection").unwrap().is_some());
    h.allow(Permission::Following);
    h.logout();
    let s = until(&h, |s| s.session == SessionStatus::LoggedOut).await;
    assert_eq!((albums(&s), names(&s).len()), (0, 0));
    until_true(|| store.get("collection").unwrap().is_none()).await;
}
