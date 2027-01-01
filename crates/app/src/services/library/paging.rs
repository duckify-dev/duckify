//! The open list comes page by page: where it stands, and what loads the next page.

use super::super::disk::now_ms;
use super::super::support::failed;
use super::cache::ListCache;
use super::PAGE;
use crate::bus::EventBus;
use crate::store::{Action, CachedList, ListSource};
use duckify_domain::{Album, CatalogError, Page, PageReq, Track, TrackId};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

pub(super) type PageFuture =
    Pin<Box<dyn Future<Output = Result<Page<Track>, CatalogError>> + Send>>;
pub(super) type PageFetch = Arc<dyn Fn(PageReq) -> PageFuture + Send + Sync>;

/// Back off after a failed page so scrolling does not retry every frame.
pub(super) const LOAD_MORE_BACKOFF: Duration = Duration::from_secs(10);

/// What the page of a list shows above its tracks.
pub(super) struct Header {
    pub title: String,
    pub album: Option<Album>,
}

/// Who wants the pages after the next one; a stronger wish replaces a weaker one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Rest {
    /// Nobody: a page comes when the user scrolls to it.
    OnScroll,
    /// The page of the list, to say how long it lasts. There is time, so they come with
    /// pauses that leave room for other requests.
    Quiet,
    /// The user searches, sorts or selected all: they come one right after another.
    Wanted,
}

/// Where the open list stands: what is loaded and which page comes next.
pub(super) struct Cursor {
    /// Changes with every open; a page for an older open is dropped.
    pub gen: u64,
    pub source: ListSource,
    pub title: Option<String>,
    pub album: Option<Album>,
    pub tracks: Arc<Vec<Track>>,
    pub total: u32,
    pub next: Option<PageReq>,
    pub loading: bool,
    pub rest: Rest,
    /// Set during a pause before the next page; ends it early.
    pub pause: Option<Arc<Notify>>,
    pub failed_at: Option<std::time::Instant>,
    /// Failed pages since the last good one.
    pub fails: u32,
    pub version: Option<String>,
    /// The list was changed since it was opened, so it is saved as out of date.
    pub stale: bool,
    /// The user asked to load the list again, so they are told if that fails.
    pub wanted: bool,
    pub fetch: PageFetch,
}

impl Cursor {
    pub fn from_cache(gen: u64, source: ListSource, c: &CachedList, fetch: PageFetch) -> Self {
        Self {
            gen,
            source,
            title: c.title.clone(),
            album: c.album.clone(),
            tracks: c.tracks.clone(),
            total: c.total,
            next: (!c.is_complete()).then(|| PageReq::new(c.next_offset(), PAGE)),
            loading: false,
            rest: Rest::OnScroll,
            pause: None,
            failed_at: None,
            fails: 0,
            version: c.version.clone(),
            stale: false,
            wanted: false,
            fetch,
        }
    }

    /// Leaves the next page for later.
    pub fn rest_for(&mut self, time: Duration) -> After {
        let hurry = Arc::new(Notify::new());
        self.loading = true;
        self.pause = Some(hurry.clone());
        After::Later(time, hurry)
    }

    /// The pause between two pages that nobody waits for: about a second for each request.
    /// A page of liked songs is one, of other songs also asks which of them are liked.
    pub fn quiet_pause(&self) -> Duration {
        Duration::from_secs(if self.source == ListSource::Saved {
            1
        } else {
            4
        })
    }

    /// Larger pages where Spotify allows them, for fewer requests.
    pub fn widen(&mut self) {
        if let (ListSource::Playlist(_), Some(next)) = (&self.source, self.next.as_mut()) {
            next.limit = PLAYLIST_PAGE;
        }
    }

    /// How far the list was read on the server.
    pub fn scanned(&self) -> u32 {
        self.next.map_or(self.total, |n| n.offset)
    }

    pub fn to_cache(&self, fresh: bool) -> CachedList {
        CachedList {
            title: self.title.clone(),
            album: self.album.clone(),
            tracks: self.tracks.clone(),
            total: self.total,
            scanned: self.scanned(),
            fetched_at_ms: if fresh { now_ms() } else { 0 },
            version: self.version.clone(),
            dated: true,
            episodes: true,
        }
    }

    /// Pesme su uklonjene na serveru, pa se i ostatak liste pomerio.
    pub fn remove(&mut self, ids: &[TrackId]) {
        let before = self.tracks.len();
        Arc::make_mut(&mut self.tracks).retain(|t| !ids.contains(&t.id));
        let gone = (before - self.tracks.len()) as u32;
        self.total = self.total.saturating_sub(gone);
        if let Some(next) = &mut self.next {
            next.offset = next.offset.saturating_sub(gone);
        }
    }

    /// Songs were added in front of the loaded ones, so the rest of the list moved.
    pub fn add_on_top(&mut self, ids: &[TrackId]) {
        let known = |id: &TrackId| self.tracks.iter().any(|t| t.id == *id);
        let added = ids.iter().filter(|id| !known(id)).count() as u32;
        self.total += added;
        if let Some(next) = &mut self.next {
            next.offset += added;
        }
    }
}

/// What a page fetch needs from the service.
#[derive(Clone)]
pub(super) struct PageCtx {
    pub bus: EventBus,
    pub cache: ListCache,
    pub cursor: Arc<Mutex<Option<Cursor>>>,
    pub catalog_liked: Arc<dyn Fn(Vec<TrackId>) + Send + Sync>,
}

/// The most songs of a playlist one request brings. Liked songs come by [`PAGE`].
pub(super) const PLAYLIST_PAGE: u32 = 100;
/// While a whole list loads, it is written to disk after this many songs.
pub(super) const SAVE_EVERY: u32 = 1000;
/// Longest pause before a page of a wanted list is tried again, unless Spotify asks
/// for more.
pub(super) const WHOLE_RETRY_MAX: Duration = Duration::from_secs(80);

/// So many failed pages in a row end the quiet loading; scrolling still works.
pub(super) const QUIET_TRIES: u32 = 3;

/// Loads a page of the open list, and those after it if somebody wants them.
pub(super) async fn fetch_pages(ctx: PageCtx, gen: u64, start: After, fetch: PageFetch) {
    let mut wait = LOAD_MORE_BACKOFF;
    let mut step = start;
    loop {
        let req = match step {
            After::Done => return,
            After::Page(next) => {
                wait = LOAD_MORE_BACKOFF;
                next
            }
            After::Later(time, hurry) => {
                let _ = tokio::time::timeout(time, hurry.notified()).await;
                match after_pause(&ctx, gen) {
                    Some(next) => next,
                    None => return,
                }
            }
            After::Failed(retry_after) => {
                tokio::time::sleep(retry_after.map_or(wait, |d| d.max(wait))).await;
                wait = (wait * 2).min(WHOLE_RETRY_MAX);
                // Songs may have been removed during the pause.
                let next = ctx.cursor.lock().ok().and_then(|c| {
                    let cur = c.as_ref().filter(|c| c.gen == gen)?;
                    cur.next
                });
                match next {
                    Some(next) => next,
                    None => return,
                }
            }
        };
        step = fetch_page(&ctx, gen, req, &fetch).await;
    }
}

/// The page to load now, unless the user left the list during the pause.
fn after_pause(ctx: &PageCtx, gen: u64) -> Option<PageReq> {
    let mut c = ctx.cursor.lock().ok()?;
    let cur = c.as_mut().filter(|c| c.gen == gen)?;
    cur.pause = None;
    let next = cur.next.filter(|_| cur.rest != Rest::OnScroll);
    cur.loading = next.is_some();
    next
}

/// What follows a page.
pub(super) enum After {
    Done,
    /// This one is wanted too.
    Page(PageReq),
    /// This one too, after a pause that can be cut short.
    Later(Duration, Arc<Notify>),
    /// It is still wanted; the service may have said how long to wait.
    Failed(Option<Duration>),
}

/// Loads one page of the open list, updates the cursor and the (partial) cache.
pub(super) async fn fetch_page(ctx: &PageCtx, gen: u64, req: PageReq, fetch: &PageFetch) -> After {
    let page = fetch(req).await;
    let first = req.offset == 0;
    let (source, all_liked, after) = {
        let Ok(mut c) = ctx.cursor.lock() else {
            return After::Done;
        };
        let Some(cur) = c.as_mut().filter(|c| c.gen == gen) else {
            return After::Done;
        };
        if let Some(next) = cur.next.filter(|n| !first && n.offset != req.offset) {
            // Songs were added or removed meanwhile, so this page is not the next one.
            return After::Page(next);
        }
        cur.loading = false;
        let mut all_liked = None;
        let mut after = After::Done;
        match &page {
            Ok(p) => {
                let tracks = Arc::make_mut(&mut cur.tracks);
                if first {
                    tracks.clear();
                }
                tracks.extend(p.items.iter().cloned());
                cur.total = p.total;
                cur.next = p.next();
                cur.failed_at = None;
                cur.fails = 0;
                cur.wanted = false;
                if cur.rest != Rest::OnScroll {
                    cur.widen();
                }
                match (cur.next, cur.rest) {
                    (None, _) | (_, Rest::OnScroll) => {}
                    (Some(_), Rest::Quiet) => after = cur.rest_for(cur.quiet_pause()),
                    (Some(next), Rest::Wanted) => {
                        cur.loading = true;
                        after = After::Page(next);
                    }
                }
                let read = p.offset + p.items.len() as u32;
                let to_disk = cur.rest == Rest::OnScroll
                    || cur.next.is_none()
                    || req.offset / SAVE_EVERY != read / SAVE_EVERY;
                ctx.cache.save(
                    &cur.source,
                    CachedList {
                        title: cur.title.clone(),
                        album: cur.album.clone(),
                        tracks: cur.tracks.clone(),
                        total: p.total,
                        scanned: read,
                        fetched_at_ms: if cur.stale { 0 } else { now_ms() },
                        version: cur.version.clone().filter(|_| !cur.stale),
                        dated: true,
                        episodes: true,
                    },
                    to_disk,
                );
                // Only a list that nobody changed meanwhile says what is not liked.
                if cur.source == ListSource::Saved && cur.next.is_none() && !cur.stale {
                    all_liked = Some(cur.tracks.iter().map(|t| t.id.clone()).collect());
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, offset = req.offset, "list page failed");
                cur.failed_at = Some(std::time::Instant::now());
                cur.fails += 1;
                if std::mem::take(&mut cur.wanted) {
                    ctx.bus.publish(failed("notice.action_reload", e));
                }
                let asked = e.retry_after();
                // Asking for a playlist that is gone or not allowed would never end.
                let may_pass = e.is_retryable() || asked.is_some();
                if cur.rest == Rest::Wanted && !first && may_pass {
                    cur.loading = true;
                    after = After::Failed(asked);
                } else if asked.is_some_and(|d| d > WHOLE_RETRY_MAX) {
                    // Not worth waiting for: the list stays as it is.
                    cur.fails = QUIET_TRIES;
                } else if cur.rest == Rest::Quiet && !first && cur.fails < QUIET_TRIES {
                    let wait = LOAD_MORE_BACKOFF * 2u32.pow(cur.fails);
                    after = cur.rest_for(asked.map_or(wait, |d| d.max(wait)));
                }
            }
        }
        (cur.source.clone(), all_liked, after)
    };
    if let (Ok(p), false) = (&page, source == ListSource::Saved) {
        (ctx.catalog_liked)(p.items.iter().map(|t| t.id.clone()).collect());
    }
    // Only the newest open gets here: an older one returned above.
    ctx.bus.publish(Action::ListPage {
        source,
        first,
        page,
    });
    if let Some(ids) = all_liked {
        ctx.bus.publish(Action::LikedAll(ids));
    }
    after
}

#[cfg(test)]
mod tests {
    use super::super::cache::tests::cached;
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    fn cursor(list: &CachedList) -> Cursor {
        let fetch: PageFetch = Arc::new(|_| Box::pin(async { Ok(Page::empty()) }));
        Cursor::from_cache(1, ListSource::Saved, list, fetch)
    }

    #[test]
    fn cached_list_with_skipped_items_continues_after_them() {
        // 50 read on the server, 2 of them were episodes.
        assert_eq!(cursor(&cached(48, 50, 80)).next.unwrap().offset, 50);
        assert!(cursor(&cached(48, 50, 50)).next.is_none());
    }

    #[test]
    fn next_page_moves_back_after_removing_loaded_tracks() {
        let mut c = cursor(&cached(50, 50, 80));
        c.remove(&["t3".into(), "t7".into(), "not-loaded".into()]);
        assert_eq!(c.tracks.len(), 48);
        assert_eq!(c.next.unwrap().offset, 48);
    }

    #[tokio::test]
    async fn page_of_a_list_that_moved_meanwhile_is_read_again() {
        let mut c = cursor(&cached(50, 50, 80));
        c.rest = Rest::Wanted;
        let (gen, fetch) = (c.gen, c.fetch.clone());
        let asked = c.next.unwrap();
        c.remove(&["t3".into()]);
        let ctx = PageCtx {
            bus: EventBus::default(),
            cache: ListCache::default(),
            cursor: Arc::new(Mutex::new(Some(c))),
            catalog_liked: Arc::new(|_| {}),
        };
        let after = fetch_page(&ctx, gen, asked, &fetch).await;
        assert!(matches!(after, After::Page(p) if p.offset == 49));
        assert_eq!(
            ctx.cursor.lock().unwrap().as_ref().unwrap().tracks.len(),
            49
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_wanted_list_goes_on_after_a_failed_page() {
        let mut c = cursor(&cached(50, 50, 80));
        c.rest = Rest::Wanted;
        let (gen, asked) = (c.gen, c.next.unwrap());
        let refused = std::sync::atomic::AtomicBool::new(false);
        let fetch: PageFetch = Arc::new(move |p| {
            let first = !refused.swap(true, std::sync::atomic::Ordering::Relaxed);
            Box::pin(async move {
                if first {
                    return Err(CatalogError::RateLimited { retry_after: None });
                }
                Ok(Page {
                    items: cached(30, 0, 0).tracks.to_vec(),
                    offset: p.offset,
                    limit: p.limit,
                    total: 80,
                })
            })
        });
        let ctx = PageCtx {
            bus: EventBus::default(),
            cache: ListCache::default(),
            cursor: Arc::new(Mutex::new(Some(c))),
            catalog_liked: Arc::new(|_| {}),
        };
        fetch_pages(ctx.clone(), gen, After::Page(asked), fetch).await;
        let c = ctx.cursor.lock().unwrap();
        let c = c.as_ref().unwrap();
        assert_eq!((c.tracks.len(), c.next, c.loading), (80, None, false));
    }

    fn ctx(c: Cursor) -> PageCtx {
        PageCtx {
            bus: EventBus::default(),
            cache: ListCache::default(),
            cursor: Arc::new(Mutex::new(Some(c))),
            catalog_liked: Arc::new(|_| {}),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_wanted_list_stops_at_an_error_that_stays() {
        let mut c = cursor(&cached(50, 50, 80));
        c.rest = Rest::Wanted;
        let (gen, next) = (c.gen, c.next.unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let fetch: PageFetch = Arc::new(move |_| {
            count.fetch_add(1, Relaxed);
            Box::pin(async { Err(CatalogError::NotFound) })
        });
        let ctx = ctx(c);
        fetch_pages(ctx.clone(), gen, After::Page(next), fetch).await;
        assert_eq!(asked.load(Relaxed), 1);
        assert!(!ctx.cursor.lock().unwrap().as_ref().unwrap().loading);
    }

    /// 80 songs, 50 of them loaded; the others come quietly, if `answer` allows.
    fn quiet(
        answer: impl Fn(usize) -> Result<(), CatalogError> + Send + Sync + 'static,
    ) -> (PageCtx, After, PageFetch, Arc<AtomicUsize>) {
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let fetch: PageFetch = Arc::new(move |p| {
            let answer = answer(count.fetch_add(1, Relaxed));
            Box::pin(async move {
                answer.map(|()| Page {
                    items: cached(10, 0, 0).tracks.to_vec(),
                    offset: p.offset,
                    limit: 10,
                    total: 80,
                })
            })
        });
        let mut c = cursor(&cached(50, 50, 80));
        c.rest = Rest::Quiet;
        let start = c.rest_for(c.quiet_pause());
        (ctx(c), start, fetch, asked)
    }

    fn with<T>(ctx: &PageCtx, f: impl FnOnce(&mut Cursor) -> T) -> T {
        f(ctx.cursor.lock().unwrap().as_mut().unwrap())
    }

    #[tokio::test(start_paused = true)]
    async fn quiet_pages_come_with_pauses() {
        let (ctx, start, fetch, asked) = quiet(|_| Ok(()));
        let began = tokio::time::Instant::now();
        fetch_pages(ctx.clone(), 1, start, fetch).await;
        assert_eq!(asked.load(Relaxed), 3);
        assert_eq!(began.elapsed().as_secs(), 3, "a pause before every page");
        with(&ctx, |c| {
            assert_eq!((c.tracks.len(), c.next, c.loading), (80, None, false));
        });
    }

    #[tokio::test(start_paused = true)]
    async fn a_pause_ends_when_somebody_waits_for_the_page() {
        let (ctx, start, fetch, _) = quiet(|_| Ok(()));
        with(&ctx, |c| {
            c.rest = Rest::Wanted;
            c.pause.as_ref().unwrap().notify_one();
        });
        let began = tokio::time::Instant::now();
        fetch_pages(ctx.clone(), 1, start, fetch).await;
        assert_eq!(began.elapsed(), Duration::ZERO);
        with(&ctx, |c| assert_eq!(c.tracks.len(), 80));
    }

    #[tokio::test(start_paused = true)]
    async fn quiet_loading_stops_when_the_list_is_left() {
        let (ctx, start, fetch, asked) = quiet(|_| Ok(()));
        with(&ctx, |c| c.rest = Rest::OnScroll);
        fetch_pages(ctx.clone(), 1, start, fetch).await;
        assert_eq!(asked.load(Relaxed), 0);
        with(&ctx, |c| assert!(!c.loading && c.pause.is_none()));
    }

    #[tokio::test(start_paused = true)]
    async fn quiet_loading_goes_on_after_a_failure_but_not_forever() {
        let failed = || CatalogError::Network("gone".into());
        let once = move |n| if n == 0 { Err(failed()) } else { Ok(()) };
        let (ctx, start, fetch, _) = quiet(once);
        fetch_pages(ctx.clone(), 1, start, fetch).await;
        with(&ctx, |c| assert_eq!((c.tracks.len(), c.fails), (80, 0)));

        let (ctx, start, fetch, asked) = quiet(move |_| Err(failed()));
        fetch_pages(ctx.clone(), 1, start, fetch).await;
        assert_eq!(asked.load(Relaxed), QUIET_TRIES as usize);
        with(&ctx, |c| {
            assert_eq!((c.tracks.len(), c.loading), (50, false))
        });

        // Blocked for hours: not even a second try.
        let retry_after = Some(Duration::from_secs(9000));
        let (ctx, start, fetch, asked) =
            quiet(move |_| Err(CatalogError::RateLimited { retry_after }));
        fetch_pages(ctx.clone(), 1, start, fetch).await;
        assert_eq!(asked.load(Relaxed), 1);
        with(&ctx, |c| {
            assert_eq!((c.fails, c.loading), (QUIET_TRIES, false))
        });
    }
}
