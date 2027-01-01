//! Opening of lists: the saved copy at once, and the first page anew if it may have
//! changed. The other pages come when the user gets to them, or quietly in the background.

use super::super::disk::now_ms;
use super::cache::is_fresh;
use super::paging::{
    fetch_pages, After, Cursor, Header, PageCtx, PageFetch, Rest, LOAD_MORE_BACKOFF, QUIET_TRIES,
};
use super::{check_liked, LibraryService, PAGE};
use crate::store::{Action, CachedList, ListSource};
use duckify_domain::ports::{AlbumReader, PlaylistReader, PlaylistWriter, SavedTracks};
use duckify_domain::{AlbumId, CatalogError, Page, PageReq, PlaylistId, Track};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::OnceCell;

/// Why a list opens.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Opening {
    /// The user came to it: a copy that is new enough will do.
    Visit,
    /// It is on screen and the user wants it as it is on the server now.
    Reload,
}

/// How to tell whether a cached list changed on the server.
enum Probe {
    /// Version known without a request (playlist `snapshot_id` from the playlist list).
    Known(Option<String>),
    /// One small request returns the current version (liked songs: first page of one;
    /// a playlist that is loaded again: its `snapshot_id`).
    Remote(Pin<Box<dyn Future<Output = Option<String>> + Send>>),
}

/// Version of the liked-songs list: total count plus the most recently added track.
/// Any like or unlike changes at least one of them.
fn saved_version(total: u32, newest: Option<&Track>) -> String {
    format!("{total}:{}", newest.map_or("", |t| t.id.as_str()))
}

impl<C> LibraryService<C>
where
    C: PlaylistReader + PlaylistWriter + SavedTracks + AlbumReader + 'static,
{
    pub(super) fn open_playlist(&mut self, id: PlaylistId, how: Opening) {
        if let Some(m) = self.moving.get_mut(&id) {
            // What loads now may still be the order before the moves.
            m.reload = true;
        }
        let (c, c2) = (self.catalog.clone(), self.catalog.clone());
        let (pid, tid) = (id.clone(), id.clone());
        let name = self.playlist_names.get(&id).cloned();
        let in_library = name.is_some();
        // Plejliste iz biblioteke već imaju ime; ostale traže još jedan zahtev.
        let title = name.is_none().then_some(async move {
            c2.playlist(&tid).await.ok().map(|p| Header {
                title: p.name,
                album: None,
            })
        });
        let probe = match how {
            Opening::Visit => Probe::Known(self.snapshots.get(&id).cloned()),
            Opening::Reload if in_library => {
                let (c, id) = (self.catalog.clone(), id.clone());
                Probe::Remote(Box::pin(async move { c.snapshot(&id).await.ok()? }))
            }
            // Its name may be new even if the songs are not.
            Opening::Reload => Probe::Known(None),
        };
        let source = ListSource::Playlist(id);
        self.open(source, how, name, title, probe, move |p| {
            let c = c.clone();
            let id = pid.clone();
            async move { PlaylistReader::tracks(&*c, &id, p).await }
        });
    }

    pub(super) fn open_album(&mut self, id: AlbumId, how: Opening) {
        let source = ListSource::Album(id.clone());
        // One request brings the album and its first tracks: the header and
        // the first page share it. Later pages only need the album's name.
        let details = Arc::new(OnceCell::new());
        let known = self.cache.get(&source).and_then(|c| c.album);
        let known = known.map(|a| a.to_ref());
        let (c, d, aid) = (self.catalog.clone(), details.clone(), id.clone());
        let title = async move {
            let a = d.get_or_try_init(|| c.album(&aid)).await.ok()?;
            Some(Header {
                title: a.album.name.clone(),
                album: Some(a.album.clone()),
            })
        };
        // An album's track list does not change once released, but a podcast gets new
        // episodes. Lists saved before the album itself was kept (version "album") load
        // once more.
        let probe = Probe::Known((!id.is_show()).then(|| "album-2".into()));
        let c = self.catalog.clone();
        self.open(source, how, None, Some(title), probe, move |p| {
            let (c, d) = (c.clone(), details.clone());
            let (id, known) = (id.clone(), known.clone());
            async move {
                let album = match known.filter(|_| p.offset > 0) {
                    Some(a) => a,
                    None => {
                        let a = d.get_or_try_init(|| c.album(&id)).await?;
                        if p.offset == 0 {
                            return Ok(a.tracks.clone());
                        }
                        a.album.to_ref()
                    }
                };
                c.album_tracks(&album, p).await
            }
        });
    }

    pub(super) fn open_saved(&mut self, how: Opening) {
        let c = self.catalog.clone();
        let probe = Probe::Remote(Box::pin(probe_saved(self.catalog.clone())));
        self.open(
            ListSource::Saved,
            how,
            None,
            None::<std::future::Ready<Option<Header>>>,
            probe,
            move |p| {
                let c = c.clone();
                async move { c.saved(p).await }
            },
        );
    }

    /// These come whole, not in pages.
    pub(super) fn open_mix(&mut self, id: PlaylistId, how: Opening) {
        let Some(personal) = self.personal.clone() else {
            return;
        };
        let name = self.mix_name(&id).cloned();
        self.open(
            ListSource::Playlist(id.clone()),
            how,
            name,
            None::<std::future::Ready<Option<Header>>>,
            Probe::Known(None),
            move |p| {
                let (personal, id) = (personal.clone(), id.clone());
                async move {
                    let items = personal.songs(id).await?;
                    Ok(Page {
                        offset: 0,
                        limit: p.limit,
                        total: items.len() as u32,
                        items,
                    })
                }
            },
        );
    }

    /// Skup omiljenih je već prikazan iz keša (`show_saved`); jedan mali zahtev
    /// (limit=1) kaže da li se nešto promenilo. Cela lista se nikad ne preuzima ovde.
    pub(super) fn sync_liked(&self) {
        let cached = self.cache.get(&ListSource::Saved);
        if cached.as_ref().is_some_and(is_fresh) {
            return;
        }
        let cached_version = cached.and_then(|c| c.version);
        let (catalog, bus, cache) = (self.catalog.clone(), self.bus.clone(), self.cache.clone());
        tokio::spawn(async move {
            // One tiny request first: if nothing changed, the cached set stays.
            let version = probe_saved(catalog.clone()).await;
            if version.is_some() && version == cached_version {
                cache.touch(&ListSource::Saved);
                return;
            }
            // Changed: only the newest page (likes since last time). Older liked
            // tracks elsewhere are checked when their list is shown.
            match catalog.saved(PageReq::first(PAGE)).await {
                Ok(page) => bus.publish(Action::LikedState(
                    page.items.iter().map(|t| (t.id.clone(), true)).collect(),
                )),
                Err(e) => tracing::warn!(error = %e, "failed to load liked tracks"),
            }
        });
    }

    /// Otvara listu: keširana verzija (ako postoji) odmah, a sveža samo prva
    /// stranica. Ostale stranice stižu kad korisnik skroluje (`LoadMore`) ili polako,
    /// jedna po jedna (`LoadQuietly`), da otvaranje velike liste ne bi bilo nalet
    /// zahteva (Spotify tada vraća 429).
    fn open<F, Fut, T>(
        &mut self,
        source: ListSource,
        how: Opening,
        title: Option<String>,
        fetch_title: Option<T>,
        probe: Probe,
        fetch: F,
    ) where
        F: Fn(PageReq) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Page<Track>, CatalogError>> + Send + 'static,
        T: Future<Output = Option<Header>> + Send + 'static,
    {
        if let Some(t) = self.open_task.take() {
            t.abort();
        }
        let fetch: PageFetch = Arc::new(move |p| Box::pin(fetch(p)));
        let reload = how == Opening::Reload;
        let mut cached = self.cache.get(&source);
        if reload {
            // The list on screen may have changes that its saved copy does not.
            self.edit_cursor(&source, |c| {
                if !c.tracks.is_empty() {
                    let version = c.version.clone().filter(|_| !c.stale);
                    cached = Some(CachedList {
                        version,
                        ..c.to_cache(false)
                    });
                }
            });
        }
        // Sveža keširana lista se ne preuzima ponovo.
        let mut refresh = reload || !cached.as_ref().is_some_and(is_fresh);
        // Older cache with the same server version is still valid: no refetch.
        let mut known_version = None;
        let mut remote = None;
        match probe {
            Probe::Known(v) => {
                if refresh
                    && !reload
                    && v.is_some()
                    && cached.as_ref().and_then(|c| c.version.as_ref()) == v.as_ref()
                {
                    refresh = false;
                    self.cache.touch(&source);
                    if let Some(c) = cached.as_mut() {
                        c.fetched_at_ms = now_ms();
                    }
                }
                known_version = v;
            }
            Probe::Remote(f) => remote = Some(f),
        }
        let cached_version = cached.as_ref().and_then(|c| c.version.clone());
        self.cursor_gen += 1;
        let gen = self.cursor_gen;
        let cursor = match (&cached, refresh) {
            (Some(c), false) => Cursor::from_cache(gen, source.clone(), c, fetch.clone()),
            _ => Cursor {
                gen,
                source: source.clone(),
                title: title
                    .clone()
                    .or_else(|| cached.as_ref().and_then(|c| c.title.clone())),
                album: cached.as_ref().and_then(|c| c.album.clone()),
                tracks: Arc::default(),
                total: 0,
                next: Some(PageReq::first(PAGE)),
                loading: true,
                rest: Rest::OnScroll,
                pause: None,
                failed_at: None,
                fails: 0,
                version: known_version.clone(),
                stale: false,
                wanted: reload,
                fetch: fetch.clone(),
            },
        };
        if let Ok(mut c) = self.cursor.lock() {
            *c = Some(cursor);
        }
        // Liked state for what is visible at once (one request, not the whole list).
        if source != ListSource::Saved {
            if let Some(c) = &cached {
                self.check_liked(
                    c.tracks
                        .iter()
                        .take(PAGE as usize)
                        .map(|t| t.id.clone())
                        .collect(),
                );
            }
        }
        let fallback = cached.clone();
        self.bus.publish(Action::ListOpened {
            source: source.clone(),
            title: title.clone(),
            cached,
            refresh,
        });
        if !refresh {
            return;
        }
        let ctx = self.page_ctx();
        self.open_task = Some(tokio::spawn(async move {
            if let Some(f) = remote {
                let version = f.await;
                if let Ok(mut c) = ctx.cursor.lock() {
                    if let Some(cur) = c.as_mut().filter(|c| c.gen == gen) {
                        cur.version = version.clone();
                    }
                }
                if let Some(cached) = fallback
                    .as_ref()
                    .filter(|_| version.is_some() && version == cached_version)
                {
                    ctx.cache.touch(&source);
                    if let Ok(mut c) = ctx.cursor.lock() {
                        // Asked for as a whole meanwhile: the screen asks again.
                        if c.as_ref().is_some_and(|c| c.gen == gen) {
                            *c = Some(Cursor::from_cache(
                                gen,
                                source.clone(),
                                cached,
                                fetch.clone(),
                            ));
                        }
                    }
                    ctx.bus.publish(Action::ListUnchanged(source));
                    return;
                }
            }
            if let Some(f) = fetch_title {
                if let Some(h) = f.await {
                    if let Ok(mut c) = ctx.cursor.lock() {
                        if let Some(cur) = c.as_mut().filter(|c| c.gen == gen) {
                            cur.title = Some(h.title.clone());
                            cur.album = h.album.clone();
                        }
                    }
                    ctx.bus.publish(Action::ListTitle {
                        source: source.clone(),
                        title: h.title,
                        album: h.album,
                    });
                }
            }
            fetch_pages(ctx, gen, After::Page(PageReq::first(PAGE)), fetch).await;
        }));
    }

    /// Sledeća stranica otvorene liste (skrol do kraja). Ako se stranica već
    /// učitava, lista je cela ili je nedavno pala, zahtev se ignoriše.
    /// `rest`: ko čeka i stranice posle nje.
    pub(super) fn load_more(&mut self, source: ListSource, rest: Rest) {
        let job = {
            let Ok(mut c) = self.cursor.lock() else {
                return;
            };
            let Some(cur) = c.as_mut().filter(|c| c.source == source) else {
                return;
            };
            cur.rest = cur.rest.max(rest);
            let backoff = cur
                .failed_at
                .is_some_and(|t| t.elapsed() < LOAD_MORE_BACKOFF);
            let quiet = rest == Rest::Quiet;
            match cur.next {
                Some(_) if backoff || (quiet && cur.fails >= QUIET_TRIES) => None,
                Some(_) if cur.loading => {
                    // The user is here before the pause is over.
                    if let Some(pause) = cur.pause.as_ref().filter(|_| !quiet) {
                        pause.notify_one();
                    }
                    None
                }
                Some(_) if quiet => {
                    cur.widen();
                    Some((cur.gen, cur.rest_for(cur.quiet_pause()), cur.fetch.clone()))
                }
                Some(req) => {
                    cur.loading = true;
                    Some((cur.gen, After::Page(req), cur.fetch.clone()))
                }
                None => None,
            }
        };
        if let Some((gen, start, fetch)) = job {
            tokio::spawn(fetch_pages(self.page_ctx(), gen, start, fetch));
        }
    }

    /// The user left the list, so nobody needs its length any more.
    pub(super) fn stop_quiet(&self) {
        if let Ok(mut c) = self.cursor.lock() {
            if let Some(cur) = c.as_mut().filter(|c| c.rest == Rest::Quiet) {
                cur.rest = Rest::OnScroll;
                if let Some(pause) = &cur.pause {
                    pause.notify_one();
                }
            }
        }
    }

    fn page_ctx(&self) -> PageCtx {
        PageCtx {
            bus: self.bus.clone(),
            cache: self.cache.clone(),
            cursor: self.cursor.clone(),
            catalog_liked: {
                let c = self.catalog.clone();
                let bus = self.bus.clone();
                Arc::new(move |ids| check_liked(c.clone(), bus.clone(), ids))
            },
        }
    }
}

/// Current version of liked songs from one single-item page.
async fn probe_saved<C: SavedTracks>(catalog: Arc<C>) -> Option<String> {
    let page = catalog.saved(PageReq::first(1)).await.ok()?;
    Some(saved_version(page.total, page.items.first()))
}
