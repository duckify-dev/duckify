//! The library: playlists, albums and liked songs. Lists fill up page by page.
//!
//! - [`open`]: opening a list and loading its pages (their state is in [`paging`]).
//! - [`changes`]: what the user changes; [`edits`] saves it on the server, one thing after
//!   another, with [`order`] for moves and [`undo`] for songs that return.
//! - [`duplicates`]: songs that are in a playlist more than once.
//! - [`cache`]: whole lists in memory and on disk.
//!
//! Here is what holds them together: the account, the list of playlists and the requests.

mod cache;
mod changes;
mod duplicates;
mod edits;
mod open;
mod order;
mod paging;
mod undo;

pub use cache::ListCache;

use super::support::failed;
use crate::bus::EventBus;
use crate::store::{
    Access, Action, CachedPlaylists, ListSource, OpenPage, PlayedList, SessionStatus,
};
use changes::{Changing, Moving, Restoring};
use duckify_domain::ports::{
    AlbumReader, Permission, PersonalPlaylists, PlaylistReader, PlaylistWriter, SavedTracks,
};
use duckify_domain::{
    AlbumId, CatalogError, Page, PageReq, Playlist, PlaylistDetails, PlaylistId, Track, TrackId,
    UserId,
};
use duckify_player::PlayerEvent;
use edits::{Edit, Editor, NewCover};
use open::Opening;
use paging::{Cursor, Rest};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use undo::Removal;

pub(super) const PAGE: u32 = 50;
/// A playlist list load this recent is reused instead of loading again.
const PLAYLISTS_DEDUPE: Duration = Duration::from_secs(30);
/// Pause before a failed refresh is tried again while the saved playlist list is shown.
const PLAYLISTS_RETRY: Duration = Duration::from_secs(60);
/// Zaštita od beskonačnih lista.
const MAX_PAGES: usize = 400;
/// A song of the open playlist goes to another place in it. The songs are named too,
/// so that a list that changed meanwhile is noticed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistMove {
    pub track: TrackId,
    pub from: usize,
    /// Its index after the move.
    pub to: usize,
    /// The song that stands at `to` now.
    pub over: TrackId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryRequest {
    LoadPlaylists,
    OpenPlaylist(PlaylistId),
    OpenAlbum(AlbumId),
    OpenSaved,
    /// Next page of the open list (the user scrolled near its end).
    LoadMore(ListSource),
    /// All pages of the open list that are still missing.
    LoadWhole(ListSource),
    /// The same, but with pauses: nobody waits for them.
    LoadQuietly(ListSource),
    /// The user left the open list: ends `LoadQuietly`.
    LeaveList,
    Save(Vec<TrackId>),
    Unsave(Vec<TrackId>),
    ClearCache,
    /// The open list is closed and cached ones stay only on disk, except this one.
    FreeMemory(Option<ListSource>),
    AddToPlaylist {
        playlist: PlaylistId,
        tracks: Vec<TrackId>,
        /// Ask first if some are there already (`Action::AskToAdd`); with those of them
        /// whose names are known. `None` = add them anyway.
        ask: Option<Vec<Track>>,
    },
    /// New empty private playlist; `tracks` are added to it right away.
    CreatePlaylist {
        name: String,
        tracks: Vec<TrackId>,
    },
    RemoveFromPlaylist {
        playlist: PlaylistId,
        tracks: Vec<TrackId>,
    },
    /// Takes out only what stands at these places of the open playlist, and only if it
    /// is still `seen`, whole. Other copies of the songs stay.
    RemovePlaces {
        playlist: PlaylistId,
        seen: Arc<Vec<Track>>,
        places: Vec<usize>,
    },
    /// Puts back the songs of one removal; the number is from `Action::Undoable`.
    UndoRemoval(u64),
    /// Takes the playlist out of the library (unfollow).
    DeletePlaylist(PlaylistId),
    ChangePlaylist {
        playlist: PlaylistId,
        details: PlaylistDetails,
    },
    ChangeCover {
        playlist: PlaylistId,
        jpeg: Arc<Vec<u8>>,
    },
    /// The user does not allow changing covers, so the one that waits is dropped.
    RefuseCovers,
    MoveInPlaylist {
        playlist: PlaylistId,
        song: PlaylistMove,
    },
}

pub struct LibraryService<C> {
    inbox: mpsc::UnboundedReceiver<LibraryRequest>,
    catalog: Arc<C>,
    bus: EventBus,
    /// Pretplata se pravi u `new`, da se ne propusti prijava pre starta taska.
    events: tokio::sync::broadcast::Receiver<Action>,
    /// Učitavanje otvorene liste; novo otvaranje prekida staro.
    open_task: Option<JoinHandle<()>>,
    cache: ListCache,
    /// Playlist `snapshot_id`s from the last playlist list load.
    snapshots: HashMap<PlaylistId, String>,
    /// Paging state of the open list, shared with page fetches.
    cursor: Arc<Mutex<Option<Cursor>>>,
    cursor_gen: u64,
    /// When the playlist list last loaded (a repeat request soon after is dropped).
    playlists_at: Option<std::time::Instant>,
    /// Playlist list load under way.
    playlists_task: Option<JoinHandle<()>>,
    /// Asked for again during the load: repeat it if this one fails.
    playlists_retry: bool,
    /// The user asked for this load, so they are told if it fails.
    playlists_wanted: bool,
    /// The playlist list on screen, with changes made here; also saved on disk.
    playlists: Option<CachedPlaylists>,
    /// When to repeat a failed refresh of the list on screen.
    playlists_again: Option<tokio::time::Instant>,
    /// Account of the current login.
    account: Option<UserId>,
    playlist_names: HashMap<PlaylistId, String>,
    /// Playlists Spotify makes for the user, which the Web API does not open.
    mixes: HashMap<PlaylistId, String>,
    /// The same, for those played lately: Spotify may have taken them off Home since.
    played_mixes: HashMap<PlaylistId, String>,
    personal: Option<Arc<dyn PersonalPlaylists>>,
    /// Track on another device, as last reported by the player.
    elsewhere: Option<TrackId>,
    /// Changes of playlists and liked songs, saved in the background.
    editor: Editor,
    changing: HashMap<PlaylistId, Changing>,
    /// To be sent once the user allows changing covers.
    cover_waits: Option<NewCover>,
    moving: HashMap<PlaylistId, Moving>,
    /// The last removals that can still be undone, by number.
    removals: Vec<(u64, Removal)>,
    removal_seq: u64,
    restoring: HashMap<PlaylistId, Restoring>,
}

impl<C> LibraryService<C>
where
    C: PlaylistReader + PlaylistWriter + SavedTracks + AlbumReader + 'static,
{
    /// Has to be called inside the runtime.
    pub fn new(
        inbox: mpsc::UnboundedReceiver<LibraryRequest>,
        catalog: Arc<C>,
        bus: EventBus,
        cache: ListCache,
    ) -> Self {
        let events = bus.subscribe();
        let editor = Editor::start(catalog.clone(), cache.clone());
        Self {
            inbox,
            catalog,
            bus,
            events,
            open_task: None,
            cache,
            snapshots: HashMap::new(),
            cursor: Arc::default(),
            cursor_gen: 0,
            playlists_at: None,
            playlists_task: None,
            playlists_retry: false,
            playlists_wanted: false,
            playlists: None,
            playlists_again: None,
            account: None,
            playlist_names: HashMap::new(),
            mixes: HashMap::new(),
            played_mixes: HashMap::new(),
            personal: None,
            elsewhere: None,
            editor,
            changing: HashMap::new(),
            cover_waits: None,
            moving: HashMap::new(),
            removals: Vec::new(),
            removal_seq: 0,
            restoring: HashMap::new(),
        }
    }

    pub(crate) fn personal_playlists(mut self, source: Option<Arc<dyn PersonalPlaylists>>) -> Self {
        self.personal = source;
        self
    }

    pub async fn run(mut self) {
        self.show_saved();
        loop {
            let again = self.playlists_again;
            tokio::select! {
                req = self.inbox.recv() => match req {
                    Some(r) => self.handle(r),
                    None => break,
                },
                () = tokio::time::sleep_until(again.unwrap_or_else(tokio::time::Instant::now)),
                    if again.is_some() => self.load_playlists(),
                Some(edited) = self.editor.done() => self.edited(edited),
                ev = self.events.recv() => match ev {
                    // Posle prijave odmah učitaj plejliste.
                    Ok(Action::Session(SessionStatus::LoggedIn(profile))) => {
                        self.logged_in(profile.id);
                        self.load_playlists();
                        self.sync_liked();
                    }
                    // The next account must not see this one's lists, and its
                    // playlists load at once, not after the repeat window.
                    Ok(Action::SignedOut) => {
                        if let Some(t) = self.open_task.take() {
                            t.abort();
                        }
                        if let Some(t) = self.playlists_task.take() {
                            t.abort();
                        }
                        self.account = None;
                        self.forget_library();
                    }
                    // Srce u traci: proveri pesmu koja je upravo krenula.
                    Ok(Action::Player(PlayerEvent::TrackChanged { track, .. })) => {
                        self.check_liked(vec![track]);
                    }
                    Ok(Action::Player(PlayerEvent::Elsewhere(e))) => {
                        self.follow_elsewhere(e.map(|e| e.track));
                    }
                    Ok(Action::Reload(page)) => self.reload(page),
                    Ok(Action::HomeShelves(shelves)) => self.mixes = names(shelves.iter()),
                    Ok(Action::PlaylistCover { id, images }) => self.cover_changed(&id, &images),
                    Ok(Action::Access(Permission::Covers, Access::Allowed)) => {
                        self.covers_allowed();
                    }
                    Ok(Action::RecentlyPlayed(played)) => {
                        let lists = played.iter().filter_map(|p| match &p.list {
                            PlayedList::Playlist(p) if p.by_spotify() => Some(p),
                            _ => None,
                        });
                        self.played_mixes = names(lists);
                    }
                    Ok(Action::PlaylistsLoaded(result)) => self.playlists_loaded(result),
                    // Odgovor za prethodni nalog ne sme da stigne posle odjave.
                    Ok(Action::Session(SessionStatus::LoggedOut)) => {
                        if let Some(t) = self.playlists_task.take() {
                            t.abort();
                        }
                        self.playlists_at = None;
                        self.playlists_again = None;
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                },
            }
        }
        for task in [self.open_task.take(), self.playlists_task.take()]
            .into_iter()
            .flatten()
        {
            task.abort();
        }
    }

    /// Shows the playlists and liked songs saved by the last run, before any request.
    fn show_saved(&mut self) {
        if let Some(saved) = self.cache.playlists() {
            // Names only: an old `snapshot_id` would make an old track list look current.
            self.playlist_names = names(saved.list.iter());
            self.bus
                .publish(Action::PlaylistsCached(saved.list.clone()));
            self.playlists = Some(saved);
        }
        if let Some(c) = self.cache.get(&ListSource::Saved) {
            self.bus.publish(Action::LikedAll(
                c.tracks.iter().map(|t| t.id.clone()).collect(),
            ));
        }
    }

    /// The saved library may belong to another account (its login expired and
    /// someone else logged in): it goes away then.
    fn logged_in(&mut self, account: UserId) {
        if account.as_str().is_empty() {
            return;
        }
        let owner = self.playlists.as_ref().and_then(|p| p.owner.as_ref());
        if owner.is_some_and(|o| *o != account) {
            self.forget_library();
            self.bus.publish(Action::LibraryCleared);
        }
        self.account = Some(account);
    }

    /// Of a playlist made by Spotify.
    fn mix_name(&self, id: &PlaylistId) -> Option<&String> {
        self.mixes.get(id).or_else(|| self.played_mixes.get(id))
    }

    fn forget_library(&mut self) {
        self.cache.clear();
        self.snapshots.clear();
        self.playlist_names.clear();
        self.mixes.clear();
        self.played_mixes.clear();
        // What still waits was for the other account.
        self.editor = Editor::start(self.catalog.clone(), self.cache.clone());
        self.changing.clear();
        self.cover_waits = None;
        self.moving.clear();
        self.removals.clear();
        self.restoring.clear();
        self.playlists = None;
        self.playlists_at = None;
        self.playlists_again = None;
        if let Ok(mut c) = self.cursor.lock() {
            *c = None;
        }
    }

    /// Changes the shown playlist list the same way here and on disk.
    fn edit_playlists(&mut self, f: impl FnOnce(&mut Vec<Playlist>)) {
        if let Some(p) = &mut self.playlists {
            f(&mut p.list);
            self.cache.put_playlists(p);
        }
    }

    /// Čita listu plejlisti u pozadini, da otvaranje pesama ne čeka na nju.
    fn load_playlists(&mut self) {
        self.playlists_again = None;
        // Window start and login both ask at once: one load is enough.
        if self.playlists_task.is_some() {
            self.playlists_retry = true;
            return;
        }
        if self
            .playlists_at
            .is_some_and(|t| t.elapsed() < PLAYLISTS_DEDUPE)
        {
            return;
        }
        self.playlists_retry = false;
        self.bus.publish(Action::PlaylistsLoading);
        let (c, bus) = (self.catalog.clone(), self.bus.clone());
        self.playlists_task = Some(tokio::spawn(async move {
            let all = collect_pages(|p| c.my_playlists(p)).await;
            bus.publish(Action::PlaylistsLoaded(all));
        }));
    }

    /// Reads the playlists and the open list again, however new they are.
    fn reload(&mut self, page: OpenPage) {
        self.playlists_at = None;
        self.playlists_wanted = true;
        self.load_playlists();
        if let OpenPage::List(source) = page {
            self.open_list(source, Opening::Reload);
        }
    }

    fn open_list(&mut self, source: ListSource, how: Opening) {
        match source {
            ListSource::Playlist(id) if self.personal.is_some() && self.mix_name(&id).is_some() => {
                self.open_mix(id, how);
            }
            ListSource::Playlist(id) => self.open_playlist(id, how),
            ListSource::Album(id) => self.open_album(id, how),
            ListSource::Saved => self.open_saved(how),
        }
    }

    fn playlists_loaded(&mut self, result: Result<Vec<Playlist>, CatalogError>) {
        if self.playlists_task.take().is_none() {
            // Prekinuto odjavom, a odgovor je već bio na putu.
            return;
        }
        let again = result.is_err() && self.playlists_retry;
        let wanted = !again && std::mem::take(&mut self.playlists_wanted);
        // Without a list on screen the store tells about the error.
        if let (Err(e), true, true) = (&result, wanted, self.playlists.is_some()) {
            self.bus.publish(failed("notice.action_reload", e));
        }
        match result {
            Ok(list) => {
                self.playlists_at = Some(std::time::Instant::now());
                self.snapshots = list
                    .iter()
                    .filter_map(|p| Some((p.id.clone(), p.snapshot_id.clone()?)))
                    .collect();
                self.playlist_names = names(list.iter());
                let saved = CachedPlaylists {
                    owner: self.account.clone(),
                    list,
                };
                self.cache.put_playlists(&saved);
                self.playlists = Some(saved);
            }
            Err(_) if again => self.load_playlists(),
            // The list on screen is from an earlier load: refresh it once Spotify allows.
            Err(e) if self.playlists.is_some() => {
                let wait = match e {
                    CatalogError::Unauthorized | CatalogError::NeedsApiKey => return,
                    _ => e.retry_after().unwrap_or_default().max(PLAYLISTS_RETRY),
                };
                tracing::warn!(error = %e, ?wait, "playlists not refreshed, showing the saved list");
                self.playlists_again = Some(tokio::time::Instant::now() + wait);
            }
            Err(_) => {}
        }
    }

    fn handle(&mut self, req: LibraryRequest) {
        match req {
            LibraryRequest::LoadPlaylists => self.load_playlists(),
            LibraryRequest::OpenPlaylist(id) => {
                self.open_list(ListSource::Playlist(id), Opening::Visit);
            }
            LibraryRequest::OpenAlbum(id) => self.open_list(ListSource::Album(id), Opening::Visit),
            LibraryRequest::OpenSaved => self.open_list(ListSource::Saved, Opening::Visit),
            LibraryRequest::LoadMore(source) => self.load_more(source, Rest::OnScroll),
            LibraryRequest::LoadWhole(source) => self.load_more(source, Rest::Wanted),
            LibraryRequest::LoadQuietly(source) => self.load_more(source, Rest::Quiet),
            LibraryRequest::LeaveList => self.stop_quiet(),
            LibraryRequest::ClearCache => self.cache.clear(),
            LibraryRequest::FreeMemory(kept) => {
                if let Some(t) = self.open_task.take() {
                    t.abort();
                }
                if let Ok(mut c) = self.cursor.lock() {
                    *c = None;
                }
                self.cache.free_memory(kept.as_ref());
            }
            LibraryRequest::Save(ids) => self.set_liked(ids, true),
            LibraryRequest::Unsave(ids) => self.set_liked(ids, false),
            LibraryRequest::AddToPlaylist {
                playlist,
                tracks,
                ask,
            } => self.editor.send(Edit::Add {
                playlist,
                tracks,
                ask,
            }),
            LibraryRequest::CreatePlaylist { name, tracks } => {
                self.editor.send(Edit::Create { name, tracks });
            }
            LibraryRequest::RemoveFromPlaylist { playlist, tracks } => {
                self.remove_from_playlist(playlist, tracks);
            }
            LibraryRequest::RemovePlaces {
                playlist,
                seen,
                places,
            } => self.remove_places(playlist, &seen, places),
            LibraryRequest::UndoRemoval(undo) => self.undo_removal(undo),
            LibraryRequest::DeletePlaylist(playlist) => self.editor.send(Edit::Delete(playlist)),
            LibraryRequest::ChangePlaylist { playlist, details } => {
                self.change_playlist(playlist, details);
            }
            LibraryRequest::ChangeCover { playlist, jpeg } => {
                self.editor.send(Edit::Cover(NewCover {
                    playlist,
                    jpeg,
                    allowed: false,
                }));
            }
            LibraryRequest::RefuseCovers => self.cover_waits = None,
            LibraryRequest::MoveInPlaylist { playlist, song } => {
                self.move_in_playlist(playlist, song)
            }
        }
    }

    /// The list changed on the server: neither its saved copy nor the pages still to
    /// come may count as current, so the next opening loads it again.
    fn list_changed(&self, source: &ListSource) {
        self.edit_cursor(source, |c| c.stale = true);
        self.cache.mark_stale(source);
    }

    /// Changes the paging state of `source`, if that list is open.
    fn edit_cursor(&self, source: &ListSource, f: impl FnOnce(&mut Cursor)) {
        if let Ok(mut c) = self.cursor.lock() {
            if let Some(cur) = c.as_mut().filter(|c| c.source == *source) {
                f(cur);
            }
        }
    }

    /// Another device plays another song: the heart in the bar is for that one.
    fn follow_elsewhere(&mut self, track: Option<TrackId>) {
        if self.elsewhere == track || self.account.is_none() {
            return;
        }
        self.elsewhere = track.clone();
        self.check_liked(track.into_iter().collect());
    }

    /// Pita server koje od ovih pesama su omiljene (u pozadini).
    fn check_liked(&self, ids: Vec<TrackId>) {
        check_liked(self.catalog.clone(), self.bus.clone(), ids);
    }

    fn playlist_name(&self, id: &PlaylistId) -> String {
        self.playlist_names
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    }

    fn toast(&self, text: &str, name: &str) {
        self.bus
            .publish(Action::Toast(duckify_i18n::tf(text, &[("name", &name)])));
    }

    fn report(&self, r: Result<(), CatalogError>, action: &str) {
        if let Err(e) = r {
            self.bus.publish(failed(action, &e));
        }
    }
}

fn names<'a>(list: impl Iterator<Item = &'a Playlist>) -> HashMap<PlaylistId, String> {
    list.map(|p| (p.id.clone(), p.name.clone())).collect()
}

/// Proverava na serveru da li su pesme omiljene i javlja rezultat.
pub(super) fn check_liked<C: SavedTracks + 'static>(
    catalog: Arc<C>,
    bus: EventBus,
    mut ids: Vec<TrackId>,
) {
    // Liked Songs hold no episodes.
    ids.retain(|id| !id.is_episode());
    if ids.is_empty() {
        return;
    }
    tokio::spawn(async move {
        match catalog.contains(&ids).await {
            Ok(flags) => bus.publish(Action::LikedState(ids.into_iter().zip(flags).collect())),
            Err(e) => tracing::debug!(error = %e, "liked check failed"),
        }
    });
}

/// Učitava sve stranice i spaja ih.
async fn collect_pages<T, F, Fut>(fetch: F) -> Result<Vec<T>, CatalogError>
where
    F: Fn(PageReq) -> Fut,
    Fut: Future<Output = Result<Page<T>, CatalogError>>,
{
    let mut all = Vec::new();
    let mut req = PageReq::first(PAGE);
    for _ in 0..MAX_PAGES {
        let page = fetch(req).await?;
        let next = page.next();
        all.extend(page.items);
        match next {
            Some(n) => req = n,
            None => break,
        }
    }
    Ok(all)
}
