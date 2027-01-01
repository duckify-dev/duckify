//! `AppHandle`: Facade za UI. UI zna samo za `AppHandle` i `AppState`.
//!
//! Sve metode su neblokirajuće i mogu da se zovu iz bilo koje niti (i iz GPUI-ja).

use crate::bus::EventBus;
use crate::services::{
    ArtistRequest, Change, ClearHook, CollectionRequest, ConnectRequest, LibraryRequest,
    PlaylistMove, Radio, RecentRequest, SessionRequest,
};
use crate::store::{Action, AppState, KeptPage, OpenPage, RecentSearch, SessionStatus, SleepTimer};
use duckify_domain::ports::Permission;
use duckify_domain::ports::ReleaseKind;
use duckify_domain::{
    Album, AlbumId, Artist, ArtistId, PlaylistDetails, PlaylistId, Track, TrackId,
};
use duckify_player::{
    PlayContext, PlayerCommand, QueueEdit, QueueItem, QueueLocation, QueueSlot, RepeatMode,
    ShuffleMode,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, watch};

/// Which songs to add to a playlist that has some of them already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddAnswer {
    Nothing,
    /// Only those that are not in it.
    New,
    All,
}

/// The same page is not read again sooner than this.
const RELOAD_PAUSE: Duration = Duration::from_secs(5);
/// Closer together than this, the keys are still held.
const KEYS_HELD: Duration = Duration::from_secs(1);

/// The last reload of a page. Keys that are held ask for it many times a second.
pub(crate) struct Reloaded {
    page: OpenPage,
    at: Instant,
    /// When it was last asked for, also in vain.
    asked: Instant,
}

impl Reloaded {
    /// Whether to read `page` again now.
    fn allows(last: &mut Option<Self>, page: &OpenPage, now: Instant) -> bool {
        if let Some(last) = last.as_mut().filter(|l| l.page == *page) {
            let held = now.duration_since(last.asked) < KEYS_HELD;
            last.asked = now;
            if held || now.duration_since(last.at) < RELOAD_PAUSE {
                return false;
            }
        }
        *last = Some(Self {
            page: page.clone(),
            at: now,
            asked: now,
        });
        true
    }
}

#[derive(Clone)]
pub struct AppHandle {
    pub(crate) player: mpsc::UnboundedSender<PlayerCommand>,
    pub(crate) search: mpsc::UnboundedSender<String>,
    pub(crate) radio: mpsc::UnboundedSender<Radio>,
    pub(crate) recent: mpsc::UnboundedSender<RecentRequest>,
    pub(crate) library: mpsc::UnboundedSender<LibraryRequest>,
    pub(crate) connect: mpsc::UnboundedSender<ConnectRequest>,
    pub(crate) artist: mpsc::UnboundedSender<ArtistRequest>,
    pub(crate) collection: mpsc::UnboundedSender<CollectionRequest>,
    pub(crate) session: mpsc::UnboundedSender<SessionRequest>,
    pub(crate) sleep: mpsc::UnboundedSender<Option<SleepTimer>>,
    pub(crate) state: watch::Receiver<AppState>,
    pub(crate) bus: EventBus,
    pub(crate) suggests: bool,
    pub(crate) clear_api_cache: Option<ClearHook>,
    /// Volume to unmute to: on this computer, and on the other device that plays.
    pub(crate) mute_volume: Arc<Mutex<[Option<f32>; 2]>>,
    pub(crate) reloaded: Arc<Mutex<Option<Reloaded>>>,
}

impl AppHandle {
    // --- stanje ---

    /// Prijava na promene stanja (UI most čita odavde).
    pub fn subscribe(&self) -> watch::Receiver<AppState> {
        self.state.clone()
    }

    /// Everything that happens from now on, also what the state does not show, like a
    /// song that starts again. For a listener that must not miss any of it.
    pub fn actions(&self) -> broadcast::Receiver<Action> {
        self.bus.subscribe()
    }

    /// Kopija trenutnog stanja.
    pub fn state(&self) -> AppState {
        self.state.borrow().clone()
    }

    /// Whether there is a source of suggested songs.
    pub fn can_suggest(&self) -> bool {
        self.suggests
    }

    // --- puštanje ---

    /// Pušta listu pesama od `start`; metapodaci se koriste za gapless i smart shuffle.
    pub fn play(&self, tracks: &[Track], start: usize, context: PlayContext) {
        self.bus.publish(Action::TracksKnown(tracks.to_vec()));
        let tracks = tracks.iter().map(QueueItem::from).collect();
        self.cmd(PlayerCommand::PlayTracks {
            tracks,
            start,
            context,
        });
    }

    /// Plays a list from its beginning: the first song, or any with shuffle on. Songs
    /// that cannot be played are left out.
    pub fn play_from_start(&self, tracks: &[Track], context: PlayContext) {
        let tracks: Vec<Track> = tracks.iter().filter(|t| t.playable).cloned().collect();
        if tracks.is_empty() {
            return;
        }
        let items = tracks.iter().map(QueueItem::from).collect();
        self.bus.publish(Action::TracksKnown(tracks));
        self.cmd(PlayerCommand::PlayFromStart {
            tracks: items,
            context,
        });
    }

    /// Looks for songs similar to the chosen one and plays them; until they are found, what
    /// plays now goes on.
    pub fn play_radio(&self, radio: Radio) {
        let _ = self.radio.send(radio);
    }

    /// Pušta pesme samo po ID-ju.
    pub fn play_ids(&self, ids: Vec<TrackId>, start: usize) {
        let tracks = ids.into_iter().map(QueueItem::new).collect();
        self.cmd(PlayerCommand::PlayTracks {
            tracks,
            start,
            context: PlayContext::None,
        });
    }

    pub fn toggle_pause(&self) {
        self.cmd(PlayerCommand::TogglePause);
    }

    pub fn pause(&self) {
        self.cmd(PlayerCommand::Pause);
    }

    pub fn resume(&self) {
        self.cmd(PlayerCommand::Resume);
    }

    pub fn stop(&self) {
        self.cmd(PlayerCommand::Stop);
    }

    pub fn next(&self) {
        self.cmd(PlayerCommand::Next);
    }

    /// Jumps to an upcoming song of the queue.
    pub fn skip_to(&self, location: QueueLocation) {
        self.cmd(PlayerCommand::SkipTo(location));
    }

    pub fn previous(&self) {
        self.cmd(PlayerCommand::Previous);
    }

    pub fn seek(&self, pos: Duration) {
        self.cmd(PlayerCommand::Seek(pos));
    }

    /// Pomeraj od trenutne pozicije (← / →).
    pub fn seek_by(&self, delta: Duration, forward: bool) {
        let pos = self.state.borrow().playback.position;
        let target = if forward {
            pos + delta
        } else {
            pos.saturating_sub(delta)
        };
        self.seek(target);
    }

    /// Goes back to a played track: `back` counts from the last one (1).
    pub fn back_to(&self, back: usize, track_id: TrackId) {
        self.cmd(PlayerCommand::BackTo { back, track_id });
    }

    pub fn set_volume(&self, volume: f32) {
        self.cmd(PlayerCommand::SetVolume(volume));
    }

    /// Remembers the volume for unmuting, before a mute or a drag of the slider that may
    /// end at zero. `false` = it is silent already and what was remembered stays.
    pub fn keep_volume(&self) -> bool {
        let volume = self.state.borrow().playback.volume;
        if volume > 0.0 {
            self.with_mute_volume(|v| *v = Some(volume));
        }
        volume > 0.0
    }

    /// Utišava ili vraća prethodnu jačinu zvuka. Deljeno je između glavnog UI-ja
    /// i status/tray menija, da oba mesta imaju isto ponašanje.
    pub fn toggle_mute(&self) {
        if self.keep_volume() {
            self.set_volume(0.0);
        } else {
            let previous = self.with_mute_volume(Option::take).unwrap_or(0.7);
            self.set_volume(previous);
        }
    }

    /// Of the place where the music plays now.
    fn with_mute_volume<R>(&self, f: impl FnOnce(&mut Option<f32>) -> R) -> R {
        let place = usize::from(self.state.borrow().plays_elsewhere());
        let mut volumes = self.mute_volume.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut volumes[place])
    }

    pub fn set_shuffle(&self, mode: ShuffleMode) {
        self.cmd(QueueEdit::SetShuffle(mode));
    }

    /// Shuffles what plays next; smart shuffle stays if it is already on.
    pub fn shuffle_on(&self) {
        if !self.state.borrow().playback.shuffle.is_on() {
            self.set_shuffle(ShuffleMode::On);
        }
    }

    /// Off → on → smart → off.
    pub fn cycle_shuffle(&self) {
        let mode = self.state.borrow().playback.shuffle;
        let next = mode.cycle(self.can_suggest());
        if next == ShuffleMode::Smart {
            let text = duckify_i18n::t("notice.smart_shuffle_on");
            self.bus.publish(Action::Toast(text));
        }
        self.set_shuffle(next);
    }

    /// The song suggested by smart shuffle was added to the list that plays.
    pub fn keep_suggested(&self, id: TrackId) {
        self.cmd(QueueEdit::KeepMixedIn(id));
    }

    pub fn set_repeat(&self, mode: RepeatMode) {
        self.cmd(QueueEdit::SetRepeat(mode));
    }

    pub fn cycle_repeat(&self) {
        let mode = self.state.borrow().playback.repeat;
        self.set_repeat(mode.cycle());
    }

    pub fn enqueue(&self, tracks: &[Track]) {
        self.bus.publish(Action::TracksKnown(tracks.to_vec()));
        self.cmd(QueueEdit::Enqueue(
            tracks.iter().map(QueueItem::from).collect(),
        ));
    }

    pub fn play_next(&self, tracks: &[Track]) {
        self.bus.publish(Action::TracksKnown(tracks.to_vec()));
        self.cmd(QueueEdit::PlayNext(
            tracks.iter().map(QueueItem::from).collect(),
        ));
    }

    pub fn clear_queue(&self) {
        self.cmd(QueueEdit::Clear);
    }

    pub fn remove_from_queue(&self, location: QueueLocation) {
        self.cmd(QueueEdit::Remove(location));
    }

    /// Starts the sleep timer over; `None` turns it off.
    pub fn set_sleep_timer(&self, timer: Option<SleepTimer>) {
        let _ = self.sleep.send(timer);
    }

    pub fn move_in_queue(&self, from: QueueLocation, to: QueueSlot) {
        self.cmd(QueueEdit::Move { from, to });
    }

    // --- pretraga i biblioteka ---

    /// Pretraga sa debounce-om; prazan upit briše rezultate.
    pub fn search(&self, query: impl Into<String>) {
        let _ = self.search.send(query.into());
    }

    /// Repeats the search that failed, without the debounce.
    pub fn search_again(&self) {
        let search = self.state().search;
        if search.error.is_some() {
            self.search(search.query);
        }
    }

    /// Puts it on top of the recent searches.
    pub fn remember_search(&self, item: RecentSearch) {
        let _ = self.recent.send(RecentRequest::Add(item));
    }

    pub fn forget_search(&self, item: RecentSearch) {
        let _ = self.recent.send(RecentRequest::Remove(item));
    }

    pub fn clear_recent_searches(&self) {
        let _ = self.recent.send(RecentRequest::Clear);
    }

    pub fn load_playlists(&self) {
        self.lib(LibraryRequest::LoadPlaylists);
    }

    pub fn open_playlist(&self, id: PlaylistId) {
        self.lib(LibraryRequest::OpenPlaylist(id));
    }

    pub fn open_album(&self, id: AlbumId) {
        self.lib(LibraryRequest::OpenAlbum(id));
    }

    pub fn open_artist(&self, id: ArtistId) {
        let _ = self.artist.send(ArtistRequest::Open(id));
    }

    /// More songs of the open artist; ignored while they are loading.
    pub fn more_artist_songs(&self) {
        let _ = self.artist.send(ArtistRequest::MoreSongs);
    }

    /// Next page of the open artist's albums or singles; ignored while one is loading.
    pub fn more_artist_releases(&self, kind: ReleaseKind) {
        let _ = self.artist.send(ArtistRequest::MoreReleases(kind));
    }

    pub fn open_saved_tracks(&self) {
        self.lib(LibraryRequest::OpenSaved);
    }

    /// Next page of the open list; ignored while one is loading or when complete.
    pub fn load_more(&self, source: crate::store::ListSource) {
        self.lib(LibraryRequest::LoadMore(source));
    }

    /// Loads the open list to its end, page after page, as long as it stays open.
    pub fn load_whole(&self, source: crate::store::ListSource) {
        self.lib(LibraryRequest::LoadWhole(source));
    }

    /// The same with pauses between the pages, until [`Self::leave_list`]. Gives up if
    /// Spotify keeps refusing.
    pub fn load_quietly(&self, source: crate::store::ListSource) {
        self.lib(LibraryRequest::LoadQuietly(source));
    }

    /// The open list is not on screen any more.
    pub fn leave_list(&self) {
        self.lib(LibraryRequest::LeaveList);
    }

    /// Shows a message to the user.
    pub fn notice(&self, message: String) {
        self.bus.publish(crate::store::Action::Notice(message));
    }

    /// Shows a short confirmation that leaves quickly.
    pub fn toast(&self, message: String) {
        self.bus.publish(crate::store::Action::Toast(message));
    }

    /// Reads the account's Spotify Connect devices.
    pub fn load_devices(&self) {
        let _ = self.connect.send(ConnectRequest::LoadDevices);
    }

    /// Moves playback to a Connect device: pauses here and continues the current
    /// track at the same position there, followed by what is next in the queue.
    pub fn play_on_device(&self, device: String) {
        let s = self.state();
        if s.plays_elsewhere() {
            // From one device to another, with the queue it has there.
            let _ = self.connect.send(ConnectRequest::PlayOn {
                device,
                tracks: Vec::new(),
                position: Duration::ZERO,
            });
            return;
        }
        let track = s.playback.track.clone();
        let tracks = track.map_or_else(Vec::new, |t| s.queue_from(t));
        let position = s.playback.position;
        self.pause();
        if !tracks.is_empty() {
            self.cmd(PlayerCommand::SentElsewhere(tracks.clone()));
        }
        let _ = self.connect.send(ConnectRequest::PlayOn {
            device,
            tracks,
            position,
        });
    }

    /// Moves playback from another device to this computer. Not over the Web API: Spotify's
    /// server often refuses to wake up an idle player (error 500), and ours is right here.
    pub fn play_here(&self) {
        self.cmd(PlayerCommand::TakeBack);
    }

    /// Forgets cached lists and artists (memory and disk); they are fetched again when opened.
    pub fn clear_list_cache(&self) {
        self.lib(LibraryRequest::ClearCache);
        let _ = self.artist.send(ArtistRequest::ClearCache);
        let _ = self.collection.send(CollectionRequest::ClearCache);
    }

    /// For when no window is open: lets go of everything that was only shown, except the
    /// page `kept`, which has to be opened again before it can load more. The queue and
    /// what is on disk stay, so lists open again without a request.
    pub fn free_memory(&self, kept: Option<KeptPage>) {
        let (list, artist) = match kept.clone() {
            Some(KeptPage::List(source)) => (Some(source), None),
            Some(KeptPage::Artist(id)) => (None, Some(id)),
            Some(KeptPage::Search) | None => (None, None),
        };
        self.bus.publish(Action::ScreensClosed(kept));
        self.lib(LibraryRequest::FreeMemory(list));
        let _ = self.artist.send(ArtistRequest::FreeMemory(artist));
        if let Some(clear) = &self.clear_api_cache {
            clear();
        }
    }

    /// Reads the page on screen and the playlists from Spotify again. Playback is left
    /// alone. Asked for again too soon, it does nothing.
    pub fn reload(&self, page: OpenPage) {
        let (signed_in, query) = {
            let s = self.state.borrow();
            let signed_in = matches!(s.session, SessionStatus::LoggedIn(_));
            // One that is under way brings new results anyway.
            let query = (!s.search.loading).then(|| s.search.query.clone());
            (signed_in, query.filter(|q| !q.is_empty()))
        };
        if !signed_in {
            return;
        }
        let allowed = {
            let mut last = self.reloaded.lock().unwrap_or_else(|e| e.into_inner());
            Reloaded::allows(&mut last, &page, Instant::now())
        };
        if !allowed {
            return;
        }
        // Before anything is asked for, or the old answers would come back.
        if let Some(clear) = &self.clear_api_cache {
            clear();
        }
        self.toast(duckify_i18n::t("notice.reloading"));
        if let (OpenPage::Search, Some(query)) = (&page, query) {
            self.search(query);
        }
        self.bus.publish(Action::Reload(page));
    }

    pub fn save_tracks(&self, ids: Vec<TrackId>) {
        self.lib(LibraryRequest::Save(ids));
    }

    pub fn unsave_tracks(&self, ids: Vec<TrackId>) {
        self.lib(LibraryRequest::Unsave(ids));
    }

    /// Reads the saved albums and followed artists, unless that was done a moment ago.
    pub fn load_collection(&self) {
        let _ = self.collection.send(CollectionRequest::Load);
    }

    /// Saves the album in the library or takes it out.
    pub fn save_album(&self, album: Album, save: bool) {
        let change = Change::Album(album, save);
        let _ = self.collection.send(CollectionRequest::Change(change));
    }

    /// Follows the artist or stops. If the login does not allow it yet, the user is
    /// asked first ([`crate::Access::Asking`]).
    pub fn follow_artist(&self, artist: Artist, follow: bool) {
        let change = Change::Artist(artist, follow);
        let _ = self.collection.send(CollectionRequest::Change(change));
    }

    /// Adds the songs at its end. If some are there already, none is added and the user
    /// is asked first ([`AddQuestion`](crate::AddQuestion)).
    pub fn add_to_playlist(&self, playlist: PlaylistId, tracks: Vec<TrackId>) {
        let known = {
            let state = self.state.borrow();
            let known = tracks.iter().filter_map(|id| state.tracks.get(id));
            known.cloned().collect()
        };
        self.lib(LibraryRequest::AddToPlaylist {
            playlist,
            tracks,
            ask: Some(known),
        });
    }

    /// Answers the first question about songs that are in the playlist already: which
    /// of them to add after all.
    pub fn answer_add(&self, add: AddAnswer) {
        let question = self.state.borrow().library.add_questions.first().cloned();
        let Some(q) = question else {
            return;
        };
        self.bus.publish(Action::AddAnswered);
        let mut tracks = q.tracks;
        match add {
            AddAnswer::Nothing => return,
            AddAnswer::New => tracks.retain(|id| !q.there.contains(id)),
            AddAnswer::All => {}
        }
        if !tracks.is_empty() {
            self.lib(LibraryRequest::AddToPlaylist {
                playlist: q.playlist,
                tracks,
                ask: None,
            });
        }
    }

    /// Takes the songs at these places out of the open playlist; other copies of them
    /// stay. `seen`: the whole list the places were chosen from. If the playlist is not
    /// like that any more, nothing is taken out and the user is told.
    pub fn remove_places(&self, playlist: PlaylistId, seen: Arc<Vec<Track>>, places: Vec<usize>) {
        self.lib(LibraryRequest::RemovePlaces {
            playlist,
            seen,
            places,
        });
    }

    /// Creates a private playlist named `name` and adds `tracks` to it.
    pub fn create_playlist(&self, name: String, tracks: Vec<TrackId>) {
        self.lib(LibraryRequest::CreatePlaylist { name, tracks });
    }

    pub fn delete_playlist(&self, playlist: PlaylistId) {
        self.lib(LibraryRequest::DeletePlaylist(playlist));
    }

    /// Only the user's own playlists can be changed.
    pub fn change_playlist(&self, playlist: PlaylistId, details: PlaylistDetails) {
        self.lib(LibraryRequest::ChangePlaylist { playlist, details });
    }

    /// A new picture, a JPEG of at most [`COVER_MAX_BYTES`]. If the login does not
    /// allow that, the user is asked first ([`crate::Access::Asking`]).
    ///
    /// [`COVER_MAX_BYTES`]: duckify_domain::ports::COVER_MAX_BYTES
    pub fn change_cover(&self, playlist: PlaylistId, jpeg: Arc<Vec<u8>>) {
        self.lib(LibraryRequest::ChangeCover { playlist, jpeg });
    }

    /// Moves a song of the open playlist to another place in it.
    pub fn move_in_playlist(&self, playlist: PlaylistId, song: PlaylistMove) {
        self.lib(LibraryRequest::MoveInPlaylist { playlist, song });
    }

    pub fn remove_from_playlist(&self, playlist: PlaylistId, tracks: Vec<TrackId>) {
        self.lib(LibraryRequest::RemoveFromPlaylist { playlist, tracks });
    }

    // --- sesija ---

    pub fn login(&self) {
        let _ = self.session.send(SessionRequest::Login);
    }

    /// Stops the login in progress.
    pub fn cancel_login(&self) {
        let _ = self.session.send(SessionRequest::CancelLogin);
    }

    /// Opens the login page again while the login waits for it.
    pub fn reopen_browser(&self) {
        let _ = self.session.send(SessionRequest::ReopenBrowser);
    }

    /// Checks the API key (with the user in the browser) and then uses it.
    pub fn use_api_key(&self, id: String) {
        let _ = self.session.send(SessionRequest::UseApiKey(id));
    }

    /// Stops the check, or forgets that it failed.
    pub fn cancel_api_key(&self) {
        let _ = self.session.send(SessionRequest::CancelApiKey);
    }

    /// Asks Spotify in the browser for one more permission.
    pub fn allow(&self, permission: Permission) {
        let _ = self.session.send(SessionRequest::Allow(permission));
    }

    /// The user does not want that, or not now. Also stops the question in the browser.
    pub fn refuse(&self, permission: Permission) {
        match permission {
            Permission::Following => {
                let _ = self.collection.send(CollectionRequest::RefuseFollowing);
            }
            Permission::Covers => self.lib(LibraryRequest::RefuseCovers),
        }
        let _ = self.session.send(SessionRequest::Refuse(permission));
    }

    /// Also stops playback and forgets the account's lists and queue.
    pub fn logout(&self) {
        let _ = self.session.send(SessionRequest::Logout);
    }

    /// The user was told that the player plays nothing for this account.
    pub fn answer_refusal(&self) {
        self.bus.publish(Action::RefusalAnswered);
    }

    /// Puts back the songs of a removal, by [`Notice::undo`](crate::Notice::undo).
    pub fn undo_removal(&self, undo: u64) {
        self.lib(LibraryRequest::UndoRemoval(undo));
    }

    pub fn dismiss_notice(&self, id: u64) {
        self.bus.publish(Action::DismissNotice(id));
    }

    fn cmd(&self, c: impl Into<PlayerCommand>) {
        let _ = self.player.send(c.into());
    }

    fn lib(&self, r: LibraryRequest) {
        let _ = self.library.send(r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_keys_reload_once_and_another_page_at_once() {
        let (start, mut last) = (Instant::now(), None);
        let mut at =
            |ms, page| Reloaded::allows(&mut last, &page, start + Duration::from_millis(ms));
        assert!(at(0, OpenPage::Home));
        // Held for ten seconds.
        assert!((1..100).all(|n| !at(n * 100, OpenPage::Home)));
        assert!(at(12_000, OpenPage::Home), "pressed again");
        assert!(!at(14_000, OpenPage::Home), "too soon");
        assert!(at(14_100, OpenPage::Library));
    }
}
