//! Biblioteka: plejliste, albumi, omiljene pesme. Liste se pune po stranicama.

use super::library_edits::{Edit, Edited, Editor};
use super::playlist_order::{moved, Move, MoveError, Moved};
use super::playlist_undo::{Before, Removal};
use crate::bus::EventBus;
use crate::store::{Action, CachedList, CachedPlaylists, ListSource, SessionStatus};
use duckify_domain::ports::{
    AlbumReader, ConnectCommand, ConnectDevices, KeyValueStore, PersonalPlaylists, PlaylistReader,
    PlaylistWriter, SavedTracks,
};
use duckify_domain::{
    Album, AlbumId, CatalogError, ConnectDevice, Page, PageReq, Playlist, PlaylistId, Track,
    TrackId, UserId,
};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, OnceCell};
use tokio::task::JoinHandle;

const PAGE: u32 = 50;
/// A playlist list load this recent is reused instead of loading again.
const PLAYLISTS_DEDUPE: Duration = Duration::from_secs(30);
/// Pause before a failed refresh is tried again while the saved playlist list is shown.
const PLAYLISTS_RETRY: Duration = Duration::from_secs(60);
/// Disk key of the playlist list, shown at the next start before the login ends.
const PLAYLISTS_KEY: &str = "playlists";
/// Zaštita od beskonačnih lista.
const MAX_PAGES: usize = 400;
/// Koliko dugo keširana lista važi na disku (posle toga se ne prikazuje).
pub(super) const LIST_CACHE_TTL: Duration = Duration::from_secs(30 * 24 * 3600);

/// Ključ liste u kešu (memorija i disk).
fn cache_key(source: &ListSource) -> String {
    match source {
        ListSource::Saved => "list:saved".into(),
        ListSource::Playlist(id) => format!("list:playlist:{id}"),
        ListSource::Album(id) => format!("list:album:{id}"),
    }
}

/// Keš celih lista: u memoriji, i (ako je dat) na disku da preživi restart.
#[derive(Clone, Default)]
pub struct ListCache {
    /// `None` = used since the start, but now only on disk.
    memory: Arc<Mutex<HashMap<String, Option<CachedList>>>>,
    disk: Option<Arc<dyn KeyValueStore>>,
}

impl ListCache {
    pub fn new(disk: Option<Arc<dyn KeyValueStore>>) -> Self {
        Self {
            memory: Arc::default(),
            disk,
        }
    }

    pub fn get(&self, source: &ListSource) -> Option<CachedList> {
        let key = cache_key(source);
        if let Some(Some(l)) = self.memory.lock().ok()?.get(&key) {
            return Some(l.clone());
        }
        let bytes = self.disk.as_ref()?.get(&key).ok()??;
        let mut list: CachedList = serde_json::from_slice(&bytes)
            .map_err(|e| tracing::debug!(error = %e, "list cache unreadable"))
            .ok()?;
        let undated = !list.dated && !matches!(source, ListSource::Album(_));
        if undated || (list.scanned == 0 && !list.is_complete()) {
            // Zapis starije verzije: ne zna se odakle treba nastaviti, ili kad je
            // koja pesma dodata.
            list.fetched_at_ms = 0;
            list.version = None;
        }
        if let Ok(mut m) = self.memory.lock() {
            m.insert(key, Some(list.clone()));
        }
        Some(list)
    }

    /// Označava listu zastarelom (posle izmene), pa se sledeći put preuzima ponovo.
    pub fn mark_stale(&self, source: &ListSource) {
        if let Some(mut l) = self.get(source) {
            l.fetched_at_ms = 0;
            l.version = None;
            self.put(source, l);
        }
    }

    /// The cached list was confirmed current: restart its freshness window.
    pub fn touch(&self, source: &ListSource) {
        if let Some(mut l) = self.get(source) {
            l.fetched_at_ms = now_ms();
            self.put(source, l);
        }
    }

    fn playlists(&self) -> Option<CachedPlaylists> {
        let bytes = self.disk.as_ref()?.get(PLAYLISTS_KEY).ok()??;
        serde_json::from_slice(&bytes)
            .map_err(|e| tracing::debug!(error = %e, "saved playlist list unreadable"))
            .ok()
    }

    fn put_playlists(&self, list: &CachedPlaylists) {
        let Some(disk) = &self.disk else { return };
        let saved = serde_json::to_vec(list)
            .map_err(|e| e.to_string())
            .and_then(|b| {
                disk.put(PLAYLISTS_KEY, &b, Some(LIST_CACHE_TTL))
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = saved {
            tracing::warn!(error = %e, "playlist list not saved");
        }
    }

    /// Leaves the lists only on disk; without one they stay. So does `kept`, which
    /// shares its songs with the list on screen.
    fn free_memory(&self, kept: Option<&ListSource>) {
        if self.disk.is_none() {
            return;
        }
        if let Ok(mut m) = self.memory.lock() {
            let kept = kept.map(cache_key);
            m.iter_mut()
                .filter(|(key, _)| Some(*key) != kept.as_ref())
                .for_each(|(_, l)| *l = None);
        }
    }

    /// Forgets every list used since the start (memory and disk), the playlist list
    /// and the liked songs.
    /// Other lists on disk expire by themselves ([`LIST_CACHE_TTL`]).
    pub fn clear(&self) {
        let keys: Vec<String> = self
            .memory
            .lock()
            .map(|mut m| m.drain().map(|(k, _)| k).collect())
            .unwrap_or_default();
        if let Some(disk) = &self.disk {
            for k in keys
                .iter()
                .map(String::as_str)
                .chain(["list:saved", PLAYLISTS_KEY])
            {
                let _ = disk.delete(k);
            }
        }
    }

    pub fn put(&self, source: &ListSource, list: CachedList) {
        self.save(source, list, true);
    }

    /// `to_disk`: a long list that is still loading does not have to be written after
    /// every page.
    fn save(&self, source: &ListSource, list: CachedList, to_disk: bool) {
        let key = cache_key(source);
        if let Some(disk) = self.disk.as_ref().filter(|_| to_disk) {
            match serde_json::to_vec(&list) {
                Ok(bytes) => {
                    if let Err(e) = disk.put(&key, &bytes, Some(LIST_CACHE_TTL)) {
                        tracing::warn!(error = %e, "list cache not saved");
                    }
                }
                Err(e) => tracing::warn!(error = %e, "list cache not serialized"),
            }
        }
        if let Ok(mut m) = self.memory.lock() {
            m.insert(key, Some(list));
        }
    }
}

/// How to tell whether a cached list changed on the server.
enum Probe {
    /// Version known without a request (playlist `snapshot_id` from the playlist list).
    Known(Option<String>),
    /// One small request returns the current version (liked songs: first page of one).
    Remote(Pin<Box<dyn Future<Output = Option<String>> + Send>>),
}

/// Version of the liked-songs list: total count plus the most recently added track.
/// Any like or unlike changes at least one of them.
fn saved_version(total: u32, newest: Option<&Track>) -> String {
    format!("{total}:{}", newest.map_or("", |t| t.id.as_str()))
}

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
    Save(Vec<TrackId>),
    Unsave(Vec<TrackId>),
    ClearCache,
    /// The open list is closed and cached ones stay only on disk, except this one.
    FreeMemory(Option<ListSource>),
    LoadDevices,
    /// Continue with `tracks`, the first at `position`, on a Connect device (none =
    /// move the account's current playback there).
    PlayOn {
        device: String,
        tracks: Vec<TrackId>,
        position: std::time::Duration,
    },
    AddToPlaylist {
        playlist: PlaylistId,
        tracks: Vec<TrackId>,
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
    /// Puts back the songs of one removal; the number is from `Action::Undoable`.
    UndoRemoval(u64),
    /// Takes the playlist out of the library (unfollow).
    DeletePlaylist(PlaylistId),
    RenamePlaylist {
        playlist: PlaylistId,
        name: String,
    },
    MoveInPlaylist {
        playlist: PlaylistId,
        song: PlaylistMove,
    },
}

/// Spotify's list shows a change of the active device a moment later.
const DEVICES_SETTLE: Duration = Duration::from_secs(1);
/// Pause after a volume change: dragging the slider gives dozens of them.
const VOLUME_EVERY: Duration = Duration::from_millis(300);

/// Tells the active device what the user wants. Of several volumes or seeks that
/// wait in a row only the last one is sent. `own` is Duckify's own device.
async fn control_device<C: ConnectDevices>(
    mut commands: mpsc::UnboundedReceiver<ConnectCommand>,
    catalog: Arc<C>,
    bus: EventBus,
    own: Option<String>,
) {
    let mut next = None;
    loop {
        let mut command = match next.take() {
            Some(c) => c,
            None => match commands.recv().await {
                Some(c) => c,
                None => return,
            },
        };
        while let Ok(c) = commands.try_recv() {
            let replaces = matches!(
                (&command, &c),
                (ConnectCommand::SetVolume(_), ConnectCommand::SetVolume(_))
                    | (ConnectCommand::Seek(_), ConnectCommand::Seek(_))
                    | (ConnectCommand::PlayTracks(_), ConnectCommand::PlayTracks(_))
            );
            if !replaces {
                next = Some(c);
                break;
            }
            command = c;
        }
        let mut result = catalog.control(&command).await;
        if command == ConnectCommand::Previous && result == Err(CatalogError::Forbidden) {
            // Nothing to go back to there: from the start, as in Spotify.
            let start = ConnectCommand::Seek(Duration::ZERO);
            result = catalog.control(&start).await;
        }
        let refused = result.is_err();
        if let Err(e) = result {
            tracing::warn!(error = %e, "the other device refused a command");
            if e == CatalogError::NotFound {
                bus.publish(Action::ElsewhereGone);
            }
            bus.publish(Action::Notice(duckify_i18n::tf(
                "notice.failed",
                &[
                    ("action", &duckify_i18n::t("notice.action_control_device")),
                    ("error", &e),
                ],
            )));
        }
        if matches!(command, ConnectCommand::SetVolume(_)) {
            tokio::time::sleep(VOLUME_EVERY).await;
            if refused && commands.is_empty() {
                // The slider already shows it: back to what the device has.
                refresh_devices(&*catalog, &bus, own.clone()).await;
            }
        }
    }
}

/// The account's devices, with Duckify's own one marked and put first.
async fn connect_devices<C: ConnectDevices>(
    catalog: &C,
    own: Option<String>,
) -> Result<Vec<ConnectDevice>, CatalogError> {
    let mut devices = catalog.devices().await?;
    for d in &mut devices {
        d.own = own.as_ref() == Some(&d.name);
    }
    devices.sort_by_key(|d| !d.own);
    Ok(devices)
}

/// The list on screen stays if it cannot be read again.
async fn refresh_devices<C: ConnectDevices>(catalog: &C, bus: &EventBus, own: Option<String>) {
    match connect_devices(catalog, own).await {
        Ok(list) => bus.publish(Action::ConnectLoaded(Ok(list))),
        Err(e) => tracing::debug!(error = %e, "devices not refreshed"),
    }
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
    /// The playlist list on screen, with changes made here; also saved on disk.
    playlists: Option<CachedPlaylists>,
    /// When to repeat a failed refresh of the list on screen.
    playlists_again: Option<tokio::time::Instant>,
    /// Account of the current login.
    account: Option<UserId>,
    playlist_names: HashMap<PlaylistId, String>,
    /// Playlists Spotify makes for the user, which the Web API does not open.
    mixes: HashMap<PlaylistId, String>,
    personal: Option<Arc<dyn PersonalPlaylists>>,
    own_device: Option<String>,
    /// Track on another device, as last reported by the player.
    elsewhere: Option<TrackId>,
    /// Quiet refresh of the device list under way.
    devices_task: Option<JoinHandle<()>>,
    /// Changes of playlists and liked songs, saved in the background.
    editor: Editor,
    /// Names on the server of playlists that are being renamed.
    renaming: HashMap<PlaylistId, String>,
    moving: HashMap<PlaylistId, Moving>,
    /// The last removals that can still be undone, by number.
    removals: Vec<(u64, Removal)>,
    removal_seq: u64,
    restoring: HashMap<PlaylistId, Restoring>,
}

/// How many removals are kept for an undo.
const REMOVALS_KEPT: usize = 5;

/// A playlist with songs on their way back.
struct Restoring {
    waiting: usize,
    /// The list on screen with the songs in it, if they could be shown at once.
    shown: Option<Arc<Vec<Track>>>,
}

/// A playlist with moves that are not saved yet. They are already on screen.
struct Moving {
    waiting: usize,
    /// The songs as they are on the server, as far as known.
    saved: Arc<Vec<Track>>,
    /// The list on screen does not have to be right: load it again at the end.
    reload: bool,
}

impl<C> LibraryService<C>
where
    C: PlaylistReader + PlaylistWriter + SavedTracks + AlbumReader + ConnectDevices + 'static,
{
    /// Has to be called inside the runtime.
    pub fn new(
        inbox: mpsc::UnboundedReceiver<LibraryRequest>,
        catalog: Arc<C>,
        bus: EventBus,
        cache: ListCache,
    ) -> Self {
        let events = bus.subscribe();
        let editor = Editor::start(catalog.clone());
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
            playlists: None,
            playlists_again: None,
            account: None,
            playlist_names: HashMap::new(),
            mixes: HashMap::new(),
            personal: None,
            own_device: None,
            elsewhere: None,
            devices_task: None,
            editor,
            renaming: HashMap::new(),
            moving: HashMap::new(),
            removals: Vec::new(),
            removal_seq: 0,
            restoring: HashMap::new(),
        }
    }

    /// Connect name of the player on this computer, marked in the device list.
    pub(crate) fn own_device(mut self, name: Option<String>) -> Self {
        self.own_device = name;
        self
    }

    pub(crate) fn personal_playlists(mut self, source: Option<Arc<dyn PersonalPlaylists>>) -> Self {
        self.personal = source;
        self
    }

    pub async fn run(mut self) {
        self.show_saved();
        // Commands for the active device, sent one at a time.
        let (control, commands) = mpsc::unbounded_channel();
        tokio::spawn(control_device(
            commands,
            self.catalog.clone(),
            self.bus.clone(),
            self.own_device.clone(),
        ));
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
                    Ok(Action::Player(duckify_player::PlayerEvent::TrackChanged { track, .. })) => {
                        self.check_liked(vec![track]);
                    }
                    Ok(Action::Player(duckify_player::PlayerEvent::Elsewhere(e))) => {
                        self.follow_elsewhere(e.map(|e| e.track));
                    }
                    Ok(Action::Player(duckify_player::PlayerEvent::ControlElsewhere(c))) => {
                        let _ = control.send(c);
                    }
                    Ok(Action::HomeShelves(shelves)) => self.mixes = names(shelves.iter()),
                    Ok(Action::PlaylistsLoaded(result)) => self.playlists_loaded(result),
                    // Odgovor za prethodni nalog ne sme da stigne posle odjave.
                    Ok(Action::Session(SessionStatus::LoggedOut)) => {
                        if let Some(t) = self.playlists_task.take() {
                            t.abort();
                        }
                        self.playlists_at = None;
                        self.playlists_again = None;
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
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

    fn forget_library(&mut self) {
        self.cache.clear();
        self.snapshots.clear();
        self.playlist_names.clear();
        self.mixes.clear();
        // What still waits was for the other account.
        self.editor = Editor::start(self.catalog.clone());
        self.renaming.clear();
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

    fn playlists_loaded(&mut self, result: Result<Vec<Playlist>, CatalogError>) {
        if self.playlists_task.take().is_none() {
            // Prekinuto odjavom, a odgovor je već bio na putu.
            return;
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
            Err(_) if self.playlists_retry => self.load_playlists(),
            // The list on screen is from an earlier load: refresh it once Spotify allows.
            Err(e) if self.playlists.is_some() => {
                let wait = match e {
                    CatalogError::RateLimited {
                        retry_after: Some(d),
                    } => d.max(PLAYLISTS_RETRY),
                    CatalogError::Unauthorized => return,
                    _ => PLAYLISTS_RETRY,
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
            LibraryRequest::OpenPlaylist(id)
                if self.personal.is_some() && self.mixes.contains_key(&id) =>
            {
                self.open_mix(id);
            }
            LibraryRequest::OpenPlaylist(id) => {
                if let Some(m) = self.moving.get_mut(&id) {
                    // What loads now may still be the order before the moves.
                    m.reload = true;
                }
                let (c, c2) = (self.catalog.clone(), self.catalog.clone());
                let (pid, tid) = (id.clone(), id.clone());
                let name = self.playlist_names.get(&id).cloned();
                // Plejliste iz biblioteke već imaju ime; ostale traže još jedan zahtev.
                let title = name.is_none().then_some(async move {
                    c2.playlist(&tid).await.ok().map(|p| Header {
                        title: p.name,
                        album: None,
                    })
                });
                let probe = Probe::Known(self.snapshots.get(&id).cloned());
                self.open(ListSource::Playlist(id), name, title, probe, move |p| {
                    let c = c.clone();
                    let id = pid.clone();
                    async move { PlaylistReader::tracks(&*c, &id, p).await }
                });
            }
            LibraryRequest::OpenAlbum(id) => {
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
                // An album's track list does not change once released. Lists saved
                // before the album itself was kept (version "album") load once more.
                let probe = Probe::Known(Some("album-2".into()));
                let c = self.catalog.clone();
                self.open(source, None, Some(title), probe, move |p| {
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
            LibraryRequest::OpenSaved => {
                let c = self.catalog.clone();
                let probe = Probe::Remote(Box::pin(probe_saved(self.catalog.clone())));
                self.open(
                    ListSource::Saved,
                    None,
                    None::<std::future::Ready<Option<Header>>>,
                    probe,
                    move |p| {
                        let c = c.clone();
                        async move { c.saved(p).await }
                    },
                );
            }
            LibraryRequest::LoadMore(source) => self.load_more(source, false),
            LibraryRequest::LoadWhole(source) => self.load_more(source, true),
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
            LibraryRequest::LoadDevices => {
                self.bus.publish(Action::ConnectLoading);
                let (c, bus) = (self.catalog.clone(), self.bus.clone());
                let own = self.own_device.clone();
                tokio::spawn(async move {
                    bus.publish(Action::ConnectLoaded(connect_devices(&*c, own).await));
                });
            }
            LibraryRequest::PlayOn {
                device,
                tracks,
                position,
            } => {
                let (c, bus) = (self.catalog.clone(), self.bus.clone());
                let own = self.own_device.clone();
                tokio::spawn(async move {
                    let r = c.play_on(&device, &tracks, position).await;
                    if let Err(e) = r {
                        bus.publish(Action::Notice(duckify_i18n::tf(
                            "notice.failed",
                            &[
                                ("action", &duckify_i18n::t("notice.action_play_on_device")),
                                ("error", &e),
                            ],
                        )));
                    }
                    // Refresh which device is active.
                    bus.publish(Action::ConnectLoaded(
                        connect_devices(&*c, own.clone()).await,
                    ));
                    tokio::time::sleep(DEVICES_SETTLE).await;
                    refresh_devices(&*c, &bus, own).await;
                });
            }
            LibraryRequest::Save(ids) => self.set_liked(ids, true),
            LibraryRequest::Unsave(ids) => self.set_liked(ids, false),
            LibraryRequest::AddToPlaylist { playlist, tracks } => {
                self.editor.send(Edit::Add { playlist, tracks });
            }
            LibraryRequest::CreatePlaylist { name, tracks } => {
                self.editor.send(Edit::Create { name, tracks });
            }
            LibraryRequest::RemoveFromPlaylist { playlist, tracks } => {
                let tracks = unique(tracks);
                let before = self.before_removal(&ListSource::Playlist(playlist.clone()), &tracks);
                self.editor.send(Edit::Remove {
                    playlist,
                    tracks,
                    before,
                });
            }
            LibraryRequest::UndoRemoval(undo) => self.undo_removal(undo),
            LibraryRequest::DeletePlaylist(playlist) => self.editor.send(Edit::Delete(playlist)),
            LibraryRequest::RenamePlaylist { playlist, name } => {
                if let Some(old) = self.playlist_names.get(&playlist).cloned() {
                    self.renaming.entry(playlist.clone()).or_insert(old);
                }
                self.renamed(&playlist, &name);
                self.editor.send(Edit::Rename { playlist, name });
            }
            LibraryRequest::MoveInPlaylist { playlist, song } => {
                self.move_in_playlist(playlist, song)
            }
        }
    }

    /// A change is on the server, or it was refused.
    fn edited(&mut self, edited: Edited) {
        match edited {
            Edited::Moved(moved) => self.move_done(moved),
            Edited::Restored(removal, result) => self.restore_done(removal, result),
            Edited::Added(playlist, result) => {
                // Of many songs some may be there even after an error.
                self.playlist_changed(&playlist);
                if result.is_ok() {
                    let name = self.playlist_name(&playlist);
                    self.toast("notice.added_to_playlist", &name);
                }
                self.report(result, "notice.action_add_to_playlist");
            }
            Edited::Created(playlist) => {
                let (id, name) = (playlist.id.clone(), playlist.name.clone());
                self.playlist_names.insert(id, name);
                self.edit_playlists(|l| l.insert(0, playlist.clone()));
                self.playlists_at = None;
                self.bus.publish(Action::PlaylistCreated(playlist));
            }
            Edited::CreateDone { name, result } => match result {
                Ok(filled) => {
                    self.report(filled, "notice.action_add_to_playlist");
                    self.toast("notice.playlist_created", &name);
                    self.playlists_at = None;
                }
                Err(e) => self.report(Err(e), "notice.action_create_playlist"),
            },
            Edited::RemovedPart(playlist, tracks) => {
                self.playlist_changed(&playlist);
                let source = ListSource::Playlist(playlist);
                self.edit_cursor(&source, |c| c.remove(&tracks));
                self.bus.publish(Action::TracksRemoved { source, tracks });
            }
            Edited::RemoveDone {
                playlist,
                gone,
                before,
                result,
            } => {
                if let Some(before) = before.filter(|_| !gone.is_empty()) {
                    self.removed(playlist, &before, &gone);
                }
                self.report(result, "notice.action_remove_from_playlist");
            }
            Edited::Deleted(playlist, result) => {
                if result.is_ok() {
                    self.deleted(playlist);
                }
                self.report(result, "notice.action_delete_playlist");
            }
            Edited::Renamed {
                playlist,
                name,
                result,
            } => self.rename_done(playlist, name, result),
            Edited::LikedPart(tracks, liked) => {
                // It may have been opened, or read, before this was saved.
                self.list_changed(&ListSource::Saved);
                self.edit_cursor(&ListSource::Saved, |c| {
                    if liked {
                        c.add_on_top(&tracks);
                    } else {
                        c.remove(&tracks);
                    }
                });
            }
            Edited::LikeDone {
                left,
                liked,
                result,
            } => self.like_done(&left, liked, result),
        }
    }

    fn deleted(&mut self, playlist: PlaylistId) {
        self.cache
            .mark_stale(&ListSource::Playlist(playlist.clone()));
        self.playlists_at = None;
        self.snapshots.remove(&playlist);
        let name = self.playlist_name(&playlist);
        self.playlist_names.remove(&playlist);
        self.edit_playlists(|l| l.retain(|p| p.id != playlist));
        self.bus.publish(Action::PlaylistDeleted(playlist));
        self.toast("notice.playlist_deleted", &name);
    }

    /// The new name is on screen already; if it was refused, the one on the server comes
    /// back, unless the user asked for another one meanwhile.
    fn rename_done(
        &mut self,
        playlist: PlaylistId,
        name: String,
        result: Result<(), CatalogError>,
    ) {
        let last = self.playlist_names.get(&playlist) == Some(&name);
        let on_server = if last {
            self.renaming.remove(&playlist)
        } else {
            if result.is_ok() {
                self.renaming.insert(playlist.clone(), name);
            }
            None
        };
        if let (Err(_), Some(old)) = (&result, on_server) {
            self.renamed(&playlist, &old);
        }
        self.report(result, "notice.action_rename_playlist");
    }

    fn renamed(&mut self, playlist: &PlaylistId, name: &str) {
        self.playlist_names
            .insert(playlist.clone(), name.to_owned());
        self.edit_playlists(|l| {
            for p in l.iter_mut().filter(|p| p.id == *playlist) {
                p.name = name.to_owned();
            }
        });
        let source = ListSource::Playlist(playlist.clone());
        self.edit_cursor(&source, |c| c.title = Some(name.to_owned()));
        self.bus.publish(Action::PlaylistRenamed {
            id: playlist.clone(),
            name: name.to_owned(),
        });
    }

    /// The song moves on screen at once, and on the server in the background.
    fn move_in_playlist(&mut self, playlist: PlaylistId, song: PlaylistMove) {
        let source = ListSource::Playlist(playlist.clone());
        let (from, to) = (song.from, song.to);
        let mut order = None;
        self.edit_cursor(&source, |c| {
            let is = |i: usize, id: &TrackId| c.tracks.get(i).is_some_and(|t| t.id == *id);
            if from == to || !is(from, &song.track) || !is(to, &song.over) {
                return;
            }
            let before = c.tracks.clone();
            c.tracks = Arc::new(moved(&before, from, to));
            c.version = None;
            let skipped = c.scanned().saturating_sub(before.len() as u32);
            order = Some((before, c.tracks.clone(), skipped, c.to_cache(false)));
        });
        let Some((before, after, skipped, cached)) = order else {
            if from != to {
                self.bus
                    .publish(Action::Notice(duckify_i18n::t("notice.playlist_changed")));
                // After a failed refresh nothing else would bring the songs.
                self.load_more(source, false);
            }
            return;
        };
        self.cache.put(&source, cached);
        let moving = self.moving.entry(playlist.clone());
        let moving = moving.or_insert_with(|| Moving {
            waiting: 0,
            saved: before.clone(),
            reload: false,
        });
        moving.waiting += 1;
        self.bus.publish(Action::TracksReordered {
            source,
            tracks: after.clone(),
        });
        self.editor.send(Edit::Move(Move {
            playlist,
            before,
            after,
            from,
            to,
            skipped,
        }));
    }

    /// The list as it is now, if the songs are in it. While the open list loads
    /// again, its saved copy is what the user sees.
    fn before_removal(&self, source: &ListSource, songs: &[TrackId]) -> Option<Before> {
        let has = |tracks: &[Track]| tracks.iter().any(|t| songs.contains(&t.id));
        let mut open = None;
        self.edit_cursor(source, |c| {
            open = has(&c.tracks).then(|| Before {
                tracks: c.tracks.clone(),
                total: c.total,
                scanned: c.scanned(),
            });
        });
        open.or_else(|| {
            let c = self.cache.get(source).filter(|c| has(&c.tracks))?;
            Some(Before {
                scanned: if c.is_complete() { c.total } else { c.scanned },
                total: c.total,
                tracks: c.tracks,
            })
        })
    }

    /// Says what was removed, with an undo.
    fn removed(&mut self, playlist: PlaylistId, before: &Before, gone: &[TrackId]) {
        let songs = before.tracks.iter().filter(|t| gone.contains(&t.id));
        let songs: Vec<_> = songs.collect();
        let text = match songs[..] {
            [] => return,
            [song] => duckify_i18n::tf("notice.song_removed", &[("name", &song.name)]),
            _ => duckify_i18n::tn("notice.songs_removed", songs.len() as u64),
        };
        let removal = Removal::new(playlist, before, gone);
        if removal.runs.is_empty() {
            self.bus.publish(Action::Toast(text));
            return;
        }
        self.offer_undo(removal, text, false);
    }

    fn offer_undo(&mut self, removal: Removal, text: String, failed: bool) {
        self.removal_seq += 1;
        let undo = self.removal_seq;
        if self.removals.len() == REMOVALS_KEPT {
            self.removals.remove(0);
        }
        self.removals.push((undo, removal));
        self.bus.publish(Action::Undoable { text, undo, failed });
    }

    /// The songs are back on screen at once, and on the server in the background.
    /// A second click finds nothing to undo.
    fn undo_removal(&mut self, undo: u64) {
        let Some(i) = self.removals.iter().position(|(n, _)| *n == undo) else {
            return;
        };
        let (_, mut removal) = self.removals.remove(i);
        removal.date(&now_utc());
        let source = ListSource::Playlist(removal.playlist.clone());
        self.list_changed(&source);
        let added = removal.len() as u32;
        let mut shown = None;
        self.edit_cursor(&source, |c| {
            // A page under way may or may not have them already.
            if c.loading {
                return;
            }
            if let Some(tracks) = removal.put_into(&c.tracks) {
                c.tracks = Arc::new(tracks);
                c.total += added;
                if let Some(next) = &mut c.next {
                    next.offset += added;
                }
                shown = Some((c.tracks.clone(), c.to_cache(false)));
            }
        });
        let shown = shown.map(|(tracks, cached)| {
            self.cache.put(&source, cached);
            self.bus.publish(Action::TracksRestored {
                source,
                tracks: tracks.clone(),
                added,
            });
            tracks
        });
        let restoring = self.restoring.entry(removal.playlist.clone());
        let restoring = restoring.or_insert(Restoring {
            waiting: 0,
            shown: None,
        });
        restoring.waiting += 1;
        restoring.shown = shown;
        self.editor.send(Edit::Restore(removal));
    }

    fn restore_done(&mut self, removal: Removal, result: Result<(), CatalogError>) {
        let id = removal.playlist.clone();
        // Not there after a logout.
        let Some(restoring) = self.restoring.get_mut(&id) else {
            return;
        };
        restoring.waiting -= 1;
        let last = restoring.waiting == 0;
        if result.is_err() {
            restoring.shown = None;
        }
        let shown = restoring.shown.clone();
        self.playlists_at = None;
        match result {
            Ok(()) if removal.partly => self
                .bus
                .publish(Action::Notice(duckify_i18n::t("notice.not_all_back"))),
            Ok(()) => {
                let name = self.playlist_name(&id);
                self.bus.publish(Action::Toast(duckify_i18n::tf(
                    "notice.songs_back",
                    &[("name", &name)],
                )));
            }
            Err(e) => {
                let text = duckify_i18n::tf(
                    "notice.failed",
                    &[
                        ("action", &duckify_i18n::t("notice.action_undo_removal")),
                        ("error", &e),
                    ],
                );
                self.offer_undo(removal, text, true);
            }
        }
        if !last {
            return;
        }
        self.restoring.remove(&id);
        // Whatever was read meanwhile may be from before or from the middle.
        let source = ListSource::Playlist(id.clone());
        self.list_changed(&source);
        let mut reload = false;
        self.edit_cursor(&source, |c| {
            let right = shown.is_some_and(|s| Arc::ptr_eq(&s, &c.tracks)) && !c.loading;
            reload = !right;
        });
        if !reload {
            return;
        }
        match self.moving.get_mut(&id) {
            Some(moving) => moving.reload = true,
            None => self.handle(LibraryRequest::OpenPlaylist(id)),
        }
    }

    fn move_done(&mut self, done: Moved) {
        let id = done.playlist;
        // Not there after a logout.
        let Some(moving) = self.moving.get_mut(&id) else {
            return;
        };
        moving.waiting = moving.waiting.saturating_sub(1);
        let mut version = None;
        match done.result {
            Ok(v) => {
                moving.saved = done.after;
                version = v;
            }
            Err(e) => {
                moving.reload = true;
                match e {
                    MoveError::Changed => self
                        .bus
                        .publish(Action::Notice(duckify_i18n::t("notice.playlist_changed"))),
                    MoveError::Catalog(e) => {
                        self.report(Err(e), "notice.action_reorder_playlist");
                    }
                }
            }
        }
        if self.moving.get(&id).is_some_and(|m| m.waiting > 0) {
            return;
        }
        let Some(moving) = self.moving.remove(&id) else {
            return;
        };
        let source = ListSource::Playlist(id.clone());
        if !moving.reload {
            // The list is right as it is, so it does not have to load again.
            let mut cached = None;
            self.edit_cursor(&source, |c| {
                if !c.stale && Arc::ptr_eq(&c.tracks, &moving.saved) {
                    c.version = version.clone();
                    cached = Some(c.to_cache(true));
                }
            });
            if let (Some(cached), Some(version)) = (cached, version) {
                self.snapshots.insert(id, version);
                self.cache.put(&source, cached);
            }
            return;
        }
        // Back to what is on the server, first from memory and then as it is now.
        if let Some(mut cached) = self.cache.get(&source) {
            let skipped = cached.scanned.saturating_sub(cached.tracks.len() as u32);
            cached.scanned = moving.saved.len() as u32 + skipped;
            cached.tracks = moving.saved;
            cached.fetched_at_ms = 0;
            cached.version = None;
            self.cache.put(&source, cached);
        }
        let mut open = false;
        self.edit_cursor(&source, |_| open = true);
        if open {
            self.handle(LibraryRequest::OpenPlaylist(id));
        }
    }

    /// These come whole, not in pages.
    fn open_mix(&mut self, id: PlaylistId) {
        let Some(personal) = self.personal.clone() else {
            return;
        };
        let name = self.mixes.get(&id).cloned();
        self.open(
            ListSource::Playlist(id.clone()),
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

    /// Shown at once; if the server refuses it, the old state comes back.
    fn set_liked(&self, tracks: Vec<TrackId>, liked: bool) {
        let tracks = unique(tracks);
        self.show_liked(&tracks, liked);
        // Before the request too: a page that arrives meanwhile is already old.
        self.list_changed(&ListSource::Saved);
        self.editor.send(Edit::Like { tracks, liked });
    }

    fn like_done(&self, left: &[TrackId], liked: bool, result: Result<(), CatalogError>) {
        let (done, action) = if liked {
            ("notice.liked", "notice.action_save")
        } else {
            ("notice.unliked", "notice.action_remove")
        };
        if result.is_ok() {
            self.bus.publish(Action::Toast(duckify_i18n::t(done)));
        } else {
            // What was saved before the error stays.
            self.show_liked(left, !liked);
        }
        self.report(result, action);
    }

    fn show_liked(&self, tracks: &[TrackId], liked: bool) {
        self.bus.publish(Action::LikedState(
            tracks.iter().map(|id| (id.clone(), liked)).collect(),
        ));
    }

    /// Its songs are not the ones we have any more, nor is their number in the list of
    /// playlists.
    fn playlist_changed(&mut self, playlist: &PlaylistId) {
        self.list_changed(&ListSource::Playlist(playlist.clone()));
        self.playlists_at = None;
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

    /// Skup omiljenih je već prikazan iz keša (`show_saved`); jedan mali zahtev
    /// (limit=1) kaže da li se nešto promenilo. Cela lista se nikad ne preuzima ovde.
    fn sync_liked(&self) {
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

    /// Another device started, changed the track or stopped being the active one.
    fn follow_elsewhere(&mut self, track: Option<TrackId>) {
        if self.elsewhere == track || self.account.is_none() {
            return;
        }
        self.elsewhere = track.clone();
        if let Some(track) = track {
            self.check_liked(vec![track]);
        }
        // Which device it is; the list on screen stays until the answer.
        if let Some(t) = self.devices_task.take() {
            t.abort();
        }
        let (c, bus) = (self.catalog.clone(), self.bus.clone());
        let own = self.own_device.clone();
        self.devices_task = Some(tokio::spawn(async move {
            tokio::time::sleep(DEVICES_SETTLE).await;
            refresh_devices(&*c, &bus, own).await;
        }));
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

    fn report(&self, r: Result<(), CatalogError>, what: &str) {
        if let Err(e) = r {
            self.bus.publish(Action::Notice(duckify_i18n::tf(
                "notice.failed",
                &[("action", &duckify_i18n::t(what)), ("error", &e)],
            )));
        }
    }

    /// Otvara listu: keširana verzija (ako postoji) odmah, a sveža samo prva
    /// stranica. Ostale stranice stižu tek kad korisnik skroluje (`LoadMore`), da
    /// otvaranje velike liste ne bi bilo nalet zahteva (Spotify tada vraća 429).
    fn open<F, Fut, T>(
        &mut self,
        source: ListSource,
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
        let mut cached = self.cache.get(&source);
        // Sveža keširana lista se ne preuzima ponovo.
        let mut refresh = !cached.as_ref().is_some_and(is_fresh);
        // Older cache with the same server version is still valid: no refetch.
        let mut known_version = None;
        let mut remote = None;
        match probe {
            Probe::Known(v) => {
                if refresh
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
                whole: false,
                failed_at: None,
                version: known_version.clone(),
                stale: false,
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
            fetch_pages(ctx, gen, PageReq::first(PAGE), fetch).await;
        }));
    }

    /// Sledeća stranica otvorene liste (skrol do kraja). Ako se stranica već
    /// učitava, lista je cela ili je nedavno pala, zahtev se ignoriše.
    /// `whole`: i sve stranice posle nje.
    fn load_more(&mut self, source: ListSource, whole: bool) {
        let job = {
            let Ok(mut c) = self.cursor.lock() else {
                return;
            };
            let Some(cur) = c.as_mut().filter(|c| c.source == source) else {
                return;
            };
            cur.whole |= whole;
            let backoff = cur
                .failed_at
                .is_some_and(|t| t.elapsed() < LOAD_MORE_BACKOFF);
            match cur.next {
                Some(req) if !cur.loading && !backoff => {
                    cur.loading = true;
                    Some((cur.gen, req, cur.fetch.clone()))
                }
                _ => None,
            }
        };
        if let Some((gen, req, fetch)) = job {
            tokio::spawn(fetch_pages(self.page_ctx(), gen, req, fetch));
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

type PageFuture = Pin<Box<dyn Future<Output = Result<Page<Track>, CatalogError>> + Send>>;
type PageFetch = Arc<dyn Fn(PageReq) -> PageFuture + Send + Sync>;

/// Back off after a failed page so scrolling does not retry every frame.
const LOAD_MORE_BACKOFF: Duration = Duration::from_secs(10);

/// What the page of a list shows above its tracks.
struct Header {
    title: String,
    album: Option<Album>,
}

/// Where the open list stands: what is loaded and which page comes next.
struct Cursor {
    /// Changes with every open; a page for an older open is dropped.
    gen: u64,
    source: ListSource,
    title: Option<String>,
    album: Option<Album>,
    tracks: Arc<Vec<Track>>,
    total: u32,
    next: Option<PageReq>,
    loading: bool,
    /// The pages after the next one are wanted too (to search or sort the list).
    whole: bool,
    failed_at: Option<std::time::Instant>,
    version: Option<String>,
    /// The list was changed since it was opened, so it is saved as out of date.
    stale: bool,
    fetch: PageFetch,
}

impl Cursor {
    fn from_cache(gen: u64, source: ListSource, c: &CachedList, fetch: PageFetch) -> Self {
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
    fn scanned(&self) -> u32 {
        self.next.map_or(self.total, |n| n.offset)
    }

    fn to_cache(&self, fresh: bool) -> CachedList {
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
    fn remove(&mut self, ids: &[TrackId]) {
        let before = self.tracks.len();
        Arc::make_mut(&mut self.tracks).retain(|t| !ids.contains(&t.id));
        let gone = (before - self.tracks.len()) as u32;
        self.total = self.total.saturating_sub(gone);
        if let Some(next) = &mut self.next {
            next.offset = next.offset.saturating_sub(gone);
        }
    }

    /// Songs were added in front of the loaded ones, so the rest of the list moved.
    fn add_on_top(&mut self, ids: &[TrackId]) {
        let known = |id: &TrackId| self.tracks.iter().any(|t| t.id == *id);
        let added = ids.iter().filter(|id| !known(id)).count() as u32;
        self.total += added;
        if let Some(next) = &mut self.next {
            next.offset += added;
        }
    }
}

/// Every song once, in the same order.
fn unique(ids: Vec<TrackId>) -> Vec<TrackId> {
    let mut seen = std::collections::HashSet::new();
    let once = ids.into_iter().filter(|id| seen.insert(id.clone()));
    once.collect()
}

fn names<'a>(list: impl Iterator<Item = &'a Playlist>) -> HashMap<PlaylistId, String> {
    list.map(|p| (p.id.clone(), p.name.clone())).collect()
}

/// What a page fetch needs from the service.
#[derive(Clone)]
struct PageCtx {
    bus: EventBus,
    cache: ListCache,
    cursor: Arc<Mutex<Option<Cursor>>>,
    catalog_liked: Arc<dyn Fn(Vec<TrackId>) + Send + Sync>,
}

/// The most songs of a playlist one request brings. Liked songs come by [`PAGE`].
const PLAYLIST_PAGE: u32 = 100;
/// While a whole list loads, it is written to disk after this many songs.
const SAVE_EVERY: u32 = 1000;
/// Longest pause before a page of a wanted list is tried again, unless Spotify asks
/// for more.
const WHOLE_RETRY_MAX: Duration = Duration::from_secs(80);

/// Loads a page of the open list, and those after it if the whole list is wanted.
async fn fetch_pages(ctx: PageCtx, gen: u64, mut req: PageReq, fetch: PageFetch) {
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
enum After {
    Done,
    /// This one is wanted too.
    Page(PageReq),
    /// It is still wanted; the service may have said how long to wait.
    Failed(Option<Duration>),
}

/// Loads one page of the open list, updates the cursor and the (partial) cache.
async fn fetch_page(ctx: &PageCtx, gen: u64, req: PageReq, fetch: &PageFetch) -> After {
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

/// Koliko dugo se keširana lista smatra svežom (bez ponovnog preuzimanja).
const LIST_FRESH: Duration = Duration::from_secs(15 * 60);

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// As Spotify writes it: "2026-12-28T03:54:57Z".
fn now_utc() -> String {
    let now = chrono::Utc::now();
    now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn is_fresh(c: &CachedList) -> bool {
    c.fetched_at_ms > 0 && now_ms().saturating_sub(c.fetched_at_ms) < LIST_FRESH.as_millis() as u64
}

/// Current version of liked songs from one single-item page.
async fn probe_saved<C: SavedTracks>(catalog: Arc<C>) -> Option<String> {
    let page = catalog.saved(PageReq::first(1)).await.ok()?;
    Some(saved_version(page.total, page.items.first()))
}

/// Proverava na serveru da li su pesme omiljene i javlja rezultat.
pub(super) fn check_liked<C: SavedTracks + 'static>(
    catalog: Arc<C>,
    bus: EventBus,
    ids: Vec<TrackId>,
) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::testing::fake_track;

    fn cached(tracks: usize, scanned: u32, total: u32) -> CachedList {
        CachedList {
            title: None,
            album: None,
            tracks: Arc::new(
                (0..tracks)
                    .map(|i| fake_track(&format!("t{i}"), "a", "x", "y"))
                    .collect(),
            ),
            total,
            scanned,
            fetched_at_ms: now_ms(),
            version: Some("v".into()),
            dated: true,
        }
    }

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

    #[test]
    fn freed_memory_keeps_the_open_list() {
        /// Has nothing, so what is found was in memory.
        struct Empty;
        impl KeyValueStore for Empty {
            fn get(&self, _: &str) -> Result<Option<Vec<u8>>, duckify_domain::StorageError> {
                Ok(None)
            }
            fn put(
                &self,
                _: &str,
                _: &[u8],
                _: Option<std::time::Duration>,
            ) -> Result<(), duckify_domain::StorageError> {
                Ok(())
            }
            fn delete(&self, _: &str) -> Result<(), duckify_domain::StorageError> {
                Ok(())
            }
        }
        let cache = ListCache::new(Some(Arc::new(Empty)));
        let open = ListSource::Playlist("p".into());
        cache.put(&open, cached(48, 48, 80));
        cache.put(&ListSource::Saved, cached(10, 10, 10));
        cache.free_memory(Some(&open));
        assert_eq!(cache.get(&open).unwrap().tracks.len(), 48);
        assert!(cache.get(&ListSource::Saved).is_none());
    }

    #[test]
    fn partial_list_saved_by_an_older_version_is_fetched_again() {
        struct Disk(Vec<u8>);
        impl KeyValueStore for Disk {
            fn get(&self, _: &str) -> Result<Option<Vec<u8>>, duckify_domain::StorageError> {
                Ok(Some(self.0.clone()))
            }
            fn put(
                &self,
                _: &str,
                _: &[u8],
                _: Option<std::time::Duration>,
            ) -> Result<(), duckify_domain::StorageError> {
                Ok(())
            }
            fn delete(&self, _: &str) -> Result<(), duckify_domain::StorageError> {
                Ok(())
            }
        }
        let load = |list: &CachedList| {
            let mut json = serde_json::to_value(list).unwrap();
            json.as_object_mut().unwrap().remove("scanned");
            let disk = Disk(serde_json::to_vec(&json).unwrap());
            ListCache::new(Some(Arc::new(disk)))
                .get(&ListSource::Saved)
                .unwrap()
        };
        assert!(!is_fresh(&load(&cached(48, 0, 80))));
        assert!(is_fresh(&load(&cached(48, 0, 48))));
        // Without the dates its songs cannot be sorted by them.
        let undated = CachedList {
            dated: false,
            ..cached(48, 0, 48)
        };
        assert!(!is_fresh(&load(&undated)));
    }
}
