//! Artist page (the artist, their best known songs, albums, singles, biography and
//! similar artists) and the artists the user listens to the most.
//!
//! What was loaded is kept in memory and on disk, so opening an artist again sends
//! no request while it is fresh. More songs, albums and singles load only when the user asks.

use super::library_service::{check_liked, now_ms, LIST_CACHE_TTL};
use crate::bus::EventBus;
use crate::store::{Action, ArtistPage, Loadable, Releases, SessionStatus};
use duckify_domain::ports::{
    ArtistProfiles, ArtistReader, KeyValueStore, ReleaseKind, SavedTracks, TopItems,
};
use duckify_domain::{
    Album, Artist, ArtistId, ArtistProfile, CatalogError, Page, PageReq, Track, UserId,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

/// How long a loaded artist is shown without asking the server again.
const FRESH: Duration = Duration::from_secs(24 * 3600);
/// Songs per request, and how many new ones one step tries to find.
const SONGS_PAGE: u32 = 10;
/// Requests one step may send: some results can be songs of others or repeats.
const SONGS_REQUESTS: usize = 3;
/// Albums or singles per request (Spotify sends no more than this).
const RELEASES_PAGE: u32 = 10;
/// How many of the user's top artists Home shows.
const TOP_ARTISTS: u32 = 20;
/// Disk key of the top artists, shown at the next start before the login ends.
const TOP_KEY: &str = "top-artists";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArtistRequest {
    Open(ArtistId),
    /// More songs of the open artist.
    MoreSongs,
    /// The next page of the open artist's albums or singles.
    MoreReleases(ReleaseKind),
    ClearCache,
    /// The open page is closed and cached ones stay only on disk, except this one.
    FreeMemory(Option<ArtistId>),
}

/// An answer from the server: a part of the open page, or the top artists.
enum Answer {
    Page(u64, Part),
    Top(UserId, Result<Page<Artist>, CatalogError>),
}

enum Part {
    Artist(Result<Artist, CatalogError>),
    Songs(Result<SongList, CatalogError>),
    /// The list with more songs, read from where this request points.
    MoreSongs(PageReq, Result<SongList, CatalogError>),
    Releases(ReleaseKind, PageReq, Result<Page<Album>, CatalogError>),
    Profile(Result<ArtistProfile, CatalogError>),
    /// Everything except the profile arrived without an error.
    Complete,
}

struct SongList {
    songs: Vec<Track>,
    next: Option<PageReq>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CachedArtist {
    page: SavedPage,
    fetched_at_ms: u64,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedPage {
    artist: Artist,
    songs: Vec<Track>,
    more_songs: Option<PageReq>,
    albums: SavedReleases,
    singles: SavedReleases,
    profile: Option<Arc<ArtistProfile>>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedReleases {
    list: Vec<Album>,
    total: u32,
    more: Option<PageReq>,
}

impl SavedReleases {
    fn from_releases(r: &Releases) -> Option<Self> {
        Some(Self {
            list: r.list.loaded()?.to_vec(),
            total: r.total,
            more: r.more,
        })
    }

    fn into_releases(self) -> Releases {
        Releases {
            list: Loadable::Loaded(Arc::new(self.list)),
            total: self.total,
            more: self.more,
            loading_more: false,
        }
    }
}

impl SavedPage {
    /// `None` until every part except the profile has loaded.
    fn from_page(p: &ArtistPage) -> Option<Self> {
        Some(Self {
            artist: p.artist.loaded()?.clone(),
            songs: p.songs.loaded()?.to_vec(),
            more_songs: p.more_songs,
            albums: SavedReleases::from_releases(&p.albums)?,
            singles: SavedReleases::from_releases(&p.singles)?,
            profile: p.profile.clone(),
        })
    }

    fn into_page(self, id: ArtistId) -> ArtistPage {
        ArtistPage {
            id,
            artist: Loadable::Loaded(self.artist),
            songs: Loadable::Loaded(Arc::new(self.songs)),
            more_songs: self.more_songs,
            loading_songs: false,
            albums: self.albums.into_releases(),
            singles: self.singles.into_releases(),
            profile: self.profile,
        }
    }
}

/// The user's top artists as saved on disk.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedTop {
    owner: UserId,
    artists: Arc<Vec<Artist>>,
    fetched_at_ms: u64,
}

fn is_fresh(fetched_at_ms: u64) -> bool {
    now_ms().saturating_sub(fetched_at_ms) < FRESH.as_millis() as u64
}

/// Loaded artists, with the time when they were read from the server.
struct Cache {
    /// `None` = used since the start, but now only on disk.
    memory: HashMap<ArtistId, Option<(ArtistPage, u64)>>,
    disk: Option<Arc<dyn KeyValueStore>>,
}

fn cache_key(id: &ArtistId) -> String {
    // "3": pages saved before have albums and singles in one list.
    format!("artist-3:{id}")
}

impl Cache {
    fn read<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        let bytes = self.disk.as_ref()?.get(key).ok()??;
        serde_json::from_slice(&bytes)
            .map_err(|e| tracing::debug!(error = %e, key, "saved artists unreadable"))
            .ok()
    }

    fn write(&self, key: &str, value: &impl serde::Serialize) {
        let Some(disk) = &self.disk else { return };
        let r = serde_json::to_vec(value)
            .map_err(|e| e.to_string())
            .and_then(|b| {
                disk.put(key, &b, Some(LIST_CACHE_TTL))
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = r {
            tracing::warn!(error = %e, key, "artists not saved");
        }
    }

    fn get(&mut self, id: &ArtistId) -> Option<(ArtistPage, u64)> {
        if let Some(Some(found)) = self.memory.get(id) {
            return Some(found.clone());
        }
        let saved: CachedArtist = self.read(&cache_key(id))?;
        let found = (saved.page.into_page(id.clone()), saved.fetched_at_ms);
        self.memory.insert(id.clone(), Some(found.clone()));
        Some(found)
    }

    fn put(&mut self, page: &ArtistPage, fetched_at_ms: u64) {
        let Some(saved) = SavedPage::from_page(page) else {
            return;
        };
        let mut shown = page.clone();
        // Requests under way belong to the page on screen, not to the saved one.
        shown.loading_songs = false;
        shown.albums.loading_more = false;
        shown.singles.loading_more = false;
        self.memory
            .insert(page.id.clone(), Some((shown, fetched_at_ms)));
        let saved = CachedArtist {
            page: saved,
            fetched_at_ms,
        };
        self.write(&cache_key(&page.id), &saved);
    }

    /// Leaves the artists only on disk; without one they stay. So does `kept`, which
    /// shares its songs and albums with the page on screen.
    fn free_memory(&mut self, kept: Option<&ArtistId>) {
        if self.disk.is_some() {
            self.memory
                .iter_mut()
                .filter(|(id, _)| Some(*id) != kept)
                .for_each(|(_, p)| *p = None);
        }
    }

    /// Forgets the top artists and those opened since the start; others on disk expire by themselves.
    fn clear(&mut self) {
        for (id, _) in self.memory.drain() {
            if let Some(disk) = &self.disk {
                let _ = disk.delete(&cache_key(&id));
            }
        }
        if let Some(disk) = &self.disk {
            let _ = disk.delete(TOP_KEY);
        }
    }
}

pub struct ArtistService<C> {
    inbox: mpsc::UnboundedReceiver<ArtistRequest>,
    catalog: Arc<C>,
    profiles: Option<Arc<dyn ArtistProfiles>>,
    bus: EventBus,
    events: broadcast::Receiver<Action>,
    cache: Cache,
    /// The page on screen; every change of it is published whole.
    page: Option<ArtistPage>,
    /// When the page was read from the server.
    fetched_at_ms: u64,
    answers_tx: mpsc::UnboundedSender<Answer>,
    answers: mpsc::UnboundedReceiver<Answer>,
    /// Changes with every load; parts of an older one are dropped.
    gen: u64,
    task: Option<JoinHandle<()>>,
    /// The top artists on screen; the saved ones until the login ends.
    top: Option<SavedTop>,
    /// The signed-in account; an answer for another one is dropped.
    account: Option<UserId>,
}

impl<C: ArtistReader + TopItems + SavedTracks + 'static> ArtistService<C> {
    pub fn new(
        inbox: mpsc::UnboundedReceiver<ArtistRequest>,
        catalog: Arc<C>,
        bus: EventBus,
        disk: Option<Arc<dyn KeyValueStore>>,
    ) -> Self {
        let (answers_tx, answers) = mpsc::unbounded_channel();
        Self {
            inbox,
            catalog,
            profiles: None,
            events: bus.subscribe(),
            bus,
            cache: Cache {
                memory: HashMap::new(),
                disk,
            },
            page: None,
            fetched_at_ms: 0,
            answers_tx,
            answers,
            gen: 0,
            task: None,
            top: None,
            account: None,
        }
    }

    /// Where biographies and similar artists come from.
    pub fn profiles(mut self, source: Option<Arc<dyn ArtistProfiles>>) -> Self {
        self.profiles = source;
        self
    }

    pub async fn run(mut self) {
        self.top = self.cache.read(TOP_KEY);
        if let Some(top) = &self.top {
            self.bus.publish(Action::TopArtists(top.artists.clone()));
        }
        loop {
            tokio::select! {
                req = self.inbox.recv() => match req {
                    Some(ArtistRequest::Open(id)) => self.open(id),
                    Some(ArtistRequest::MoreSongs) => self.more_songs(),
                    Some(ArtistRequest::MoreReleases(kind)) => self.more_releases(kind),
                    Some(ArtistRequest::ClearCache) => self.cache.clear(),
                    Some(ArtistRequest::FreeMemory(kept)) => {
                        self.stop();
                        self.page = None;
                        self.cache.free_memory(kept.as_ref());
                    }
                    None => break,
                },
                Some(answer) = self.answers.recv() => match answer {
                    Answer::Page(gen, part) if gen == self.gen => self.apply(part),
                    Answer::Page(..) => {}
                    Answer::Top(account, r) => self.top_loaded(account, r),
                },
                ev = self.events.recv() => match ev {
                    Ok(Action::Session(SessionStatus::LoggedIn(p))) => self.logged_in(p.id),
                    Ok(Action::SignedOut) => {
                        self.stop();
                        self.page = None;
                        self.top = None;
                        self.account = None;
                        self.cache.clear();
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                },
            }
        }
        self.stop();
    }

    /// Shows this account's top artists: the saved ones, and once a day fresh ones.
    fn logged_in(&mut self, account: UserId) {
        self.account = Some(account.clone());
        let saved = self.top.as_ref().filter(|t| t.owner == account);
        // Again also when they are on screen: a login that ended took them away.
        let shown = saved.map(|t| t.artists.clone()).unwrap_or_default();
        let fresh = saved.is_some_and(|t| is_fresh(t.fetched_at_ms));
        self.bus.publish(Action::TopArtists(shown));
        if fresh {
            return;
        }
        let (c, tx) = (self.catalog.clone(), self.answers_tx.clone());
        tokio::spawn(async move {
            let r = c.my_top_artists(PageReq::first(TOP_ARTISTS)).await;
            let _ = tx.send(Answer::Top(account, r));
        });
    }

    fn top_loaded(&mut self, account: UserId, r: Result<Page<Artist>, CatalogError>) {
        if self.account.as_ref() != Some(&account) {
            return;
        }
        match r {
            Ok(page) => {
                let top = SavedTop {
                    owner: account,
                    artists: Arc::new(page.items),
                    fetched_at_ms: now_ms(),
                };
                self.cache.write(TOP_KEY, &top);
                self.bus.publish(Action::TopArtists(top.artists.clone()));
                self.top = Some(top);
            }
            // Home just goes without them (or keeps the saved ones).
            Err(e) => tracing::warn!(error = %e, "top artists not loaded"),
        }
    }

    /// Drops the load under way, also what it has already sent.
    fn stop(&mut self) {
        self.gen += 1;
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }

    fn open(&mut self, id: ArtistId) {
        // Back on the page that is still loading: let it finish.
        let loading = self.task.as_ref().is_some_and(|t| !t.is_finished());
        if loading && self.page.as_ref().is_some_and(|p| p.id == id) {
            self.publish();
            return;
        }
        self.stop();
        let cached = self.cache.get(&id);
        let fresh = cached.as_ref().is_some_and(|(_, at)| is_fresh(*at));
        let (page, at) = cached.unwrap_or_else(|| (ArtistPage::loading(id.clone()), 0));
        if let Some(songs) = page.songs.loaded() {
            let ids = songs.iter().map(|t| t.id.clone()).collect();
            check_liked(self.catalog.clone(), self.bus.clone(), ids);
        }
        // One that did not load the last time gets another try.
        let profile = fresh && page.profile.is_some();
        self.page = Some(page);
        self.fetched_at_ms = at;
        self.publish();
        if !profile {
            self.load_profile(id.clone());
        }
        if !fresh {
            self.load(id);
        }
    }

    /// Separately from the rest, which neither waits for it nor fails with it.
    fn load_profile(&self, id: ArtistId) {
        let Some(source) = self.profiles.clone() else {
            return;
        };
        let (tx, gen) = (self.answers_tx.clone(), self.gen);
        tokio::spawn(async move {
            let r = source.profile(id).await;
            let _ = tx.send(Answer::Page(gen, Part::Profile(r)));
        });
    }

    /// The artist first: the songs are looked up by the artist's name.
    fn load(&mut self, id: ArtistId) {
        let (c, tx, gen) = (self.catalog.clone(), self.answers_tx.clone(), self.gen);
        self.task = Some(tokio::spawn(async move {
            let artist = c.artist(&id).await;
            let found = artist.as_ref().ok().cloned();
            let _ = tx.send(Answer::Page(gen, Part::Artist(artist)));
            let Some(artist) = found else { return };
            let releases = |kind| {
                let (c, tx, id) = (&c, &tx, &id);
                async move {
                    let first = PageReq::first(RELEASES_PAGE);
                    let r = c.artist_albums(id, kind, first).await;
                    let ok = r.is_ok();
                    let _ = tx.send(Answer::Page(gen, Part::Releases(kind, first, r)));
                    ok
                }
            };
            let (songs, albums, singles) = tokio::join!(
                async {
                    let r = find_songs(&*c, &artist, &[], PageReq::first(SONGS_PAGE)).await;
                    let ok = r.is_ok();
                    let _ = tx.send(Answer::Page(gen, Part::Songs(r)));
                    ok
                },
                releases(ReleaseKind::Albums),
                releases(ReleaseKind::Singles),
            );
            if songs && albums && singles {
                let _ = tx.send(Answer::Page(gen, Part::Complete));
            }
        }));
    }

    fn more_songs(&mut self) {
        let Some(page) = self.page.as_mut().filter(|p| !p.loading_songs) else {
            return;
        };
        let (Some(artist), Some(songs), Some(req)) = (
            page.artist.loaded().cloned(),
            page.songs.loaded().cloned(),
            page.more_songs,
        ) else {
            return;
        };
        page.loading_songs = true;
        let (c, tx, gen) = (self.catalog.clone(), self.answers_tx.clone(), self.gen);
        // Not in `task`, like more releases.
        tokio::spawn(async move {
            let r = find_songs(&*c, &artist, &songs, req).await;
            let _ = tx.send(Answer::Page(gen, Part::MoreSongs(req, r)));
        });
        self.publish();
    }

    fn more_releases(&mut self, kind: ReleaseKind) {
        let Some(page) = &mut self.page else { return };
        let releases = page.releases_mut(kind);
        let Some(req) = releases.more.filter(|_| !releases.loading_more) else {
            return;
        };
        releases.loading_more = true;
        let (c, tx, gen, id) = (
            self.catalog.clone(),
            self.answers_tx.clone(),
            self.gen,
            page.id.clone(),
        );
        // Not in `task`: a refresh of the page may be running there.
        tokio::spawn(async move {
            let r = c.artist_albums(&id, kind, req).await;
            let _ = tx.send(Answer::Page(gen, Part::Releases(kind, req, r)));
        });
        self.publish();
    }

    fn apply(&mut self, part: Part) {
        let Some(page) = &mut self.page else { return };
        let mut error = None;
        match part {
            Part::Artist(Ok(a)) => page.artist = Loadable::Loaded(a),
            Part::Artist(Err(e)) => {
                // Without the artist nothing else is asked for.
                fail(&mut page.artist, &e);
                fail(&mut page.songs, &e);
                fail(&mut page.albums.list, &e);
                fail(&mut page.singles.list, &e);
                error = Some(e);
            }
            Part::Songs(Ok(new)) => {
                let ids = new.songs.iter().map(|t| t.id.clone()).collect();
                check_liked(self.catalog.clone(), self.bus.clone(), ids);
                first_songs(page, new);
            }
            Part::Songs(Err(e)) => {
                fail(&mut page.songs, &e);
                error = Some(e);
            }
            Part::MoreSongs(req, r) => {
                page.loading_songs = false;
                match r {
                    // A refresh may have started the list over in the meantime.
                    Ok(new) if page.more_songs == Some(req) => {
                        let known = page.songs.loaded().map_or(0, |s| s.len());
                        let added = new.songs.iter().skip(known);
                        let ids = added.map(|t| t.id.clone()).collect();
                        check_liked(self.catalog.clone(), self.bus.clone(), ids);
                        page.songs = Loadable::Loaded(Arc::new(new.songs));
                        page.more_songs = new.next;
                        self.cache.put(page, self.fetched_at_ms);
                    }
                    Ok(_) => {}
                    Err(e) => error = Some(e),
                }
            }
            Part::Releases(kind, req, r) => {
                let more = req.offset > 0;
                let releases = page.releases_mut(kind);
                if more {
                    releases.loading_more = false;
                }
                match r {
                    Ok(new) if more => {
                        // A refresh may have started the list over in the meantime.
                        if releases.more == Some(req) {
                            append_releases(releases, new);
                            self.cache.put(page, self.fetched_at_ms);
                        }
                    }
                    Ok(new) => first_releases(releases, new),
                    Err(e) => {
                        fail(&mut releases.list, &e);
                        error = Some(e);
                    }
                }
            }
            Part::Profile(Ok(profile)) => {
                page.profile = Some(Arc::new(profile));
                self.cache.put(page, self.fetched_at_ms);
            }
            Part::Profile(Err(e)) => {
                tracing::warn!(error = %e, "artist profile not loaded");
                return;
            }
            Part::Complete => {
                self.fetched_at_ms = now_ms();
                self.cache.put(page, self.fetched_at_ms);
                return;
            }
        }
        if let Some(e) = error {
            tracing::warn!(error = %e, "artist page not loaded");
            self.bus.publish(Action::Notice(e.to_string()));
        }
        self.publish();
    }

    fn publish(&self) {
        if let Some(page) = &self.page {
            self.bus.publish(Action::ArtistPage(page.clone()));
        }
    }
}

/// What is already on screen stays there when its refresh fails.
fn fail<T>(part: &mut Loadable<T>, e: &CatalogError) {
    if part.loaded().is_none() {
        *part = Loadable::Failed(e.to_string());
    }
}

/// `known` and more songs after it, each song once. `next` is `None` also when the
/// results have only repeats and songs of others left.
async fn find_songs(
    catalog: &impl ArtistReader,
    artist: &Artist,
    known: &[Track],
    mut req: PageReq,
) -> Result<SongList, CatalogError> {
    let mut songs = known.to_vec();
    let mut next = Some(req);
    for _ in 0..SONGS_REQUESTS {
        let page = match catalog.top_tracks(artist, req).await {
            Ok(page) => page,
            // What was found stays; the next step tries this page again.
            Err(_) if songs.len() > known.len() => break,
            Err(e) => return Err(e),
        };
        for t in page.items {
            if !songs.iter().any(|s| s.same_song(&t)) {
                songs.push(t);
            }
        }
        next = page.next;
        match next {
            Some(n) if songs.len() < known.len() + SONGS_PAGE as usize => req = n,
            _ => break,
        }
    }
    if songs.len() == known.len() {
        next = None;
    }
    Ok(SongList { songs, next })
}

/// The start of the list from the server. When it matches what is shown, the songs
/// after it stay too.
fn first_songs(page: &mut ArtistPage, new: SongList) {
    let same = page.songs.loaded().is_some_and(|old| {
        old.len() >= new.songs.len() && old.iter().zip(&new.songs).all(|(a, b)| a.id == b.id)
    });
    if !same {
        page.songs = Loadable::Loaded(Arc::new(new.songs));
        page.more_songs = new.next;
    }
}

/// The first page from the server. When it matches what is shown, the pages after it
/// stay too and do not have to be read again.
fn first_releases(shown: &mut Releases, new: Page<Album>) {
    let same = shown.total == new.total
        && shown.list.loaded().is_some_and(|old| {
            old.len() >= new.items.len() && old.iter().zip(&new.items).all(|(a, b)| a.id == b.id)
        });
    if !same {
        shown.list = Loadable::Loaded(Arc::default());
        append_releases(shown, new);
    }
}

fn append_releases(shown: &mut Releases, new: Page<Album>) {
    shown.total = new.total;
    shown.more = new.next();
    if let Loadable::Loaded(list) = &mut shown.list {
        let list = Arc::make_mut(list);
        for a in new.items {
            // One released between two requests moves the others one place down.
            if !list.iter().any(|known| known.id == a.id) {
                list.push(a);
            }
        }
    }
}
