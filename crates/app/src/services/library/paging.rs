//! The open list comes page by page: where it stands, and what loads the next page.

use super::super::disk::now_ms;
use super::cache::ListCache;
use super::PAGE;
use crate::bus::EventBus;
use crate::store::{Action, CachedList, ListSource};
use duckify_domain::{Album, CatalogError, Page, PageReq, Track, TrackId};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
    /// The pages after the next one are wanted too (to search or sort the list).
    pub whole: bool,
    pub failed_at: Option<std::time::Instant>,
    pub version: Option<String>,
    /// The list was changed since it was opened, so it is saved as out of date.
    pub stale: bool,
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
            whole: false,
            failed_at: None,
            version: c.version.clone(),
            stale: false,
            fetch,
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

/// Loads a page of the open list, and those after it if the whole list is wanted.
pub(super) async fn fetch_pages(ctx: PageCtx, gen: u64, mut req: PageReq, fetch: PageFetch) {
    let mut wait = LOAD_MORE_BACKOFF;
    loop {
        match fetch_page(&ctx, gen, req, &fetch).await {
            After::Done => return,
            After::Page(next) => {
                wait = LOAD_MORE_BACKOFF;
                req = next;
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
                    Some(next) => req = next,
                    None => return,
                }
            }
        }
    }
}

/// What follows a page.
pub(super) enum After {
    Done,
    /// This one is wanted too.
    Page(PageReq),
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
                if let Some(next) = cur.next.as_mut().filter(|_| cur.whole) {
                    if matches!(cur.source, ListSource::Playlist(_)) {
                        next.limit = PLAYLIST_PAGE;
                    }
                    cur.loading = true;
                    after = After::Page(*next);
                }
                let read = p.offset + p.items.len() as u32;
                let to_disk = !cur.whole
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
                if cur.whole && !first {
                    cur.loading = true;
                    after = After::Failed(match e {
                        CatalogError::RateLimited { retry_after } => *retry_after,
                        _ => None,
                    });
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
        c.whole = true;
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
        c.whole = true;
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
        fetch_pages(ctx.clone(), gen, asked, fetch).await;
        let c = ctx.cursor.lock().unwrap();
        let c = c.as_ref().unwrap();
        assert_eq!((c.tracks.len(), c.next, c.loading), (80, None, false));
    }
}
