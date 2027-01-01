//! What the user listened to lately, as albums, playlists and artists: a single song
//! counts as its album.
//!
//! What this computer plays is remembered here, because Spotify does not hear about all
//! of it. What other devices of the account played comes from Spotify. Both are kept on
//! this computer for the account that is logged in, and a logout deletes them.

use super::disk::{now_ms, Disk};
use crate::bus::EventBus;
use crate::store::{Action, AppState, OpenPage, Played, PlayedList, SessionStatus};
use duckify_domain::ports::{
    AlbumReader, ArtistReader, HeardTrack, KeyValueStore, PlayHistory, PlayedFrom, PlaylistReader,
};
use duckify_domain::{CatalogError, Playlist, TrackId, UserId};
use duckify_player::{PlayContext, PlayerEvent, QueueSnapshot};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior};

const MOST: usize = 20;
/// Songs skipped sooner were not listened to.
const HEARD_AFTER: Duration = Duration::from_secs(5);
/// How often Spotify is asked what other devices played, and how soon again after one
/// of them went on to another song.
const CHECK: Duration = Duration::from_secs(30 * 60);
const CHECK_ELSEWHERE: Duration = Duration::from_secs(5 * 60);
/// Songs heard here are remembered, to tell them apart in Spotify's answer. It has 50.
const HEARD_HERE: usize = 100;
/// Spotify may write down the start or the end of a song.
const SAME_PLAY_MS: u64 = 15 * 60 * 1000;
const KEY: &str = "recently_played";

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Entry {
    from: PlayedFrom,
    /// `None` until its name and cover are known; it is not shown before that.
    list: Option<PlayedList>,
    /// Spotify does not give it, so it is not asked again.
    #[serde(default)]
    refused: bool,
    at_ms: u64,
    /// The last song heard from it.
    track: Option<TrackId>,
}

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Saved {
    owner: UserId,
    /// The last one first.
    entries: Vec<Entry>,
    /// When the newest play in Spotify's last answer was. Older ones are not taken again,
    /// so a deleted playlist does not come back.
    seen_ms: u64,
    /// The last one first.
    heard_here: Vec<(TrackId, u64)>,
}

impl Saved {
    fn empty(owner: UserId) -> Self {
        Self {
            owner,
            entries: Vec::new(),
            seen_ms: 0,
            heard_here: Vec::new(),
        }
    }

    fn played(&mut self, from: PlayedFrom, track: Option<TrackId>, at_ms: u64) {
        let old = self.entries.iter().position(|e| e.from == from);
        let mut entry = old.map_or_else(
            || Entry {
                from,
                list: None,
                refused: false,
                at_ms: 0,
                track: None,
            },
            |i| self.entries.remove(i),
        );
        if at_ms >= entry.at_ms {
            entry.at_ms = at_ms;
            entry.track = track;
        }
        let newer = |e: &Entry| e.at_ms > entry.at_ms;
        let place = self.entries.iter().take_while(|e| newer(e)).count();
        self.entries.insert(place, entry);
        self.entries.truncate(MOST);
    }

    fn was_heard_here(&self, track: &TrackId, at_ms: u64) -> bool {
        let mut here = self.heard_here.iter();
        here.any(|(t, at)| t == track && at.abs_diff(at_ms) < SAME_PLAY_MS)
    }

    /// Takes over what is new in Spotify's answer.
    fn heard_elsewhere(&mut self, heard: Vec<HeardTrack>) {
        let seen = self.seen_ms;
        for h in heard {
            let at = chrono::DateTime::parse_from_rfc3339(&h.played_at);
            let Some(at_ms) = at.ok().and_then(|t| t.timestamp_millis().try_into().ok()) else {
                continue;
            };
            self.seen_ms = self.seen_ms.max(at_ms);
            // Songs played here reach Spotify without their list, or not at all.
            if let Some(from) = h.from.filter(|_| at_ms > seen) {
                if !self.was_heard_here(&h.track, at_ms) {
                    self.played(from, Some(h.track), at_ms);
                }
            }
        }
    }
}

/// Which songs of the queue belong to the list that plays. The others were added by
/// hand or suggested.
#[derive(Default)]
struct Listening {
    queue: QueueSnapshot,
    of_list: HashSet<TrackId>,
    /// Already counted.
    heard: Option<TrackId>,
}

impl Listening {
    fn follow(&mut self, queue: QueueSnapshot) {
        if queue.context_id != self.queue.context_id {
            self.of_list.clear();
            self.heard = None;
            self.of_list.extend(queue.current.clone());
        }
        // The first song can arrive after the list.
        if self.queue.current.is_none() && self.of_list.is_empty() {
            self.of_list.extend(queue.current.clone());
        }
        // Songs that are no list count as the album of the first one.
        if queue.context != PlayContext::None {
            self.of_list.extend(queue.next_in_context.iter().cloned());
        }
        for suggested in &queue.mixed_in {
            self.of_list.remove(suggested);
        }
        self.queue = queue;
    }

    /// `true` once for each song of the list that is listened to.
    fn reached(&mut self, track: &TrackId, position: Duration) -> bool {
        let new = position >= HEARD_AFTER
            && self.heard.as_ref() != Some(track)
            && self.queue.current.as_ref() == Some(track);
        if new {
            self.heard = Some(track.clone());
        }
        new
    }
}

type Found = (UserId, PlayedFrom, Result<PlayedList, CatalogError>);

pub struct RecentlyPlayedService<C> {
    catalog: Arc<C>,
    state: watch::Receiver<AppState>,
    bus: EventBus,
    events: broadcast::Receiver<Action>,
    disk: Disk,
    /// Before the login ends, that of the last account.
    shown: Option<Saved>,
    signed_in: bool,
    listening: Listening,
    elsewhere: Option<TrackId>,
    asked_at: Option<Instant>,
    /// At most one question to Spotify at a time.
    answer: JoinSet<(UserId, Result<Vec<HeardTrack>, CatalogError>)>,
    /// Names and covers, one after another.
    lookup: JoinSet<Found>,
}

impl<C> RecentlyPlayedService<C>
where
    C: PlayHistory + AlbumReader + ArtistReader + PlaylistReader + 'static,
{
    pub fn new(
        catalog: Arc<C>,
        state: watch::Receiver<AppState>,
        bus: EventBus,
        disk: Option<Arc<dyn KeyValueStore>>,
    ) -> Self {
        Self {
            catalog,
            state,
            events: bus.subscribe(),
            bus,
            disk: disk.into(),
            shown: None,
            signed_in: false,
            listening: Listening::default(),
            elsewhere: None,
            asked_at: None,
            answer: JoinSet::new(),
            lookup: JoinSet::new(),
        }
    }

    pub async fn run(mut self) {
        self.shown = self.disk.read(KEY);
        if self.shown.is_some() {
            self.publish();
        }
        let mut check = tokio::time::interval(CHECK);
        check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                ev = self.events.recv() => match ev {
                    Ok(action) => self.on_action(action),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = check.tick() => self.ask(),
                Some(Ok((account, heard))) = self.answer.join_next() => {
                    self.answered(&account, heard);
                }
                Some(Ok(found)) = self.lookup.join_next() => self.found(found),
            }
        }
    }

    fn on_action(&mut self, action: Action) {
        match action {
            Action::Session(SessionStatus::LoggedIn(p)) => self.logged_in(p.id),
            Action::Session(SessionStatus::LoggedOut) => self.signed_in = false,
            Action::SignedOut => {
                self.signed_in = false;
                self.shown = None;
                self.answer = JoinSet::new();
                self.lookup = JoinSet::new();
                self.disk.delete(KEY);
                self.publish();
            }
            Action::Player(PlayerEvent::QueueChanged(queue)) => self.listening.follow(queue),
            Action::Player(PlayerEvent::Position { track, position }) => {
                if self.listening.reached(&track, position) {
                    self.heard(track);
                }
            }
            Action::Player(PlayerEvent::Elsewhere(e)) => {
                let track = e.map(|e| e.track);
                if self.elsewhere != track {
                    self.elsewhere = track;
                    let asked = self.asked_at;
                    if !asked.is_some_and(|at| at.elapsed() < CHECK_ELSEWHERE) {
                        self.ask();
                    }
                }
            }
            Action::PlaylistsCached(list) | Action::PlaylistsLoaded(Ok(list)) => {
                self.learn(list.iter());
            }
            Action::HomeShelves(shelves) => self.learn(shelves.iter()),
            Action::Reload(OpenPage::Home) => self.ask(),
            Action::PlaylistDeleted(id) => self.change(|s| {
                let gone = PlayedFrom::Playlist(id);
                s.entries.retain(|e| e.from != gone);
            }),
            _ => {}
        }
    }

    fn logged_in(&mut self, account: UserId) {
        if !self.shown.as_ref().is_some_and(|s| s.owner == account) {
            self.shown = Some(Saved::empty(account));
        }
        self.signed_in = true;
        // Also when it is on screen: a login that ended took it away.
        self.publish();
        self.ask();
    }

    /// A song plays here long enough.
    fn heard(&mut self, track: TrackId) {
        let of_list = self.listening.of_list.contains(&track);
        let from = match &self.listening.queue.context {
            _ if !of_list => None,
            PlayContext::Album(id) => Some(PlayedFrom::Album(id.clone())),
            PlayContext::Playlist(id) => Some(PlayedFrom::Playlist(id.clone())),
            PlayContext::Artist(id) => Some(PlayedFrom::Artist(id.clone())),
            PlayContext::SavedTracks => Some(PlayedFrom::SavedTracks),
            PlayContext::None => {
                let state = self.state.borrow();
                let album = state.tracks.get(&track).and_then(|t| t.album.as_ref());
                // Files on the computer have no page of an album.
                album
                    .filter(|a| !a.id.as_str().is_empty())
                    .map(|a| PlayedFrom::Album(a.id.clone()))
            }
        };
        self.change(|s| {
            let now = now_ms();
            s.heard_here.insert(0, (track.clone(), now));
            s.heard_here.truncate(HEARD_HERE);
            if let Some(from) = from {
                s.played(from, Some(track), now);
            }
        });
        self.look_up();
    }

    fn ask(&mut self) {
        let Some(s) = self.shown.as_ref().filter(|_| self.signed_in) else {
            return;
        };
        if !self.answer.is_empty() {
            return;
        }
        self.asked_at = Some(Instant::now());
        let (c, account) = (self.catalog.clone(), s.owner.clone());
        self.answer
            .spawn(async move { (account, c.heard_lately().await) });
    }

    fn answered(&mut self, account: &UserId, heard: Result<Vec<HeardTrack>, CatalogError>) {
        if !self.is_shown(account) {
            return;
        }
        match heard {
            Ok(heard) => self.change(|s| s.heard_elsewhere(heard)),
            Err(e) => tracing::warn!(error = %e, "plays on other devices not loaded"),
        }
        self.look_up();
    }

    fn is_shown(&self, account: &UserId) -> bool {
        self.shown.as_ref().is_some_and(|s| s.owner == *account)
    }

    /// Finds the name and cover of the next one without them: in what the app already
    /// has, or else on the server.
    fn look_up(&mut self) {
        if !self.lookup.is_empty() {
            return;
        }
        let state = self.state.clone();
        self.change(|s| {
            let state = state.borrow();
            for e in s.entries.iter_mut().filter(|e| e.list.is_none()) {
                e.list = known(&state, &e.from);
            }
        });
        let Some(s) = self.shown.as_ref().filter(|_| self.signed_in) else {
            return;
        };
        let mut unknown = s.entries.iter().filter(|e| e.list.is_none() && !e.refused);
        let Some(from) = unknown.next().map(|e| e.from.clone()) else {
            return;
        };
        let (c, account) = (self.catalog.clone(), s.owner.clone());
        self.lookup.spawn(async move {
            let list = match &from {
                PlayedFrom::Album(id) => c.album(id).await.map(|a| PlayedList::Album(a.album)),
                PlayedFrom::Artist(id) => c.artist(id).await.map(PlayedList::Artist),
                PlayedFrom::Playlist(id) => c.playlist(id).await.map(PlayedList::Playlist),
                PlayedFrom::SavedTracks => Ok(PlayedList::Saved),
            };
            (account, from, list)
        });
    }

    fn found(&mut self, (account, from, list): Found) {
        if !self.is_shown(&account) {
            return;
        }
        match list {
            Ok(list) => self.change(|s| {
                if let Some(e) = s.entries.iter_mut().find(|e| e.from == from) {
                    e.list = Some(list);
                }
            }),
            Err(CatalogError::NotFound | CatalogError::Forbidden) => self.change(|s| {
                if let Some(e) = s.entries.iter_mut().find(|e| e.from == from) {
                    e.refused = true;
                }
            }),
            // The others would probably fail too: again after the next song or check.
            Err(e) => return tracing::warn!(error = %e, ?from, "played list not loaded"),
        }
        self.look_up();
    }

    /// Playlists as they are now: the saved names and covers may be old.
    fn learn<'a>(&mut self, playlists: impl Iterator<Item = &'a Playlist>) {
        self.change(|s| {
            for p in playlists {
                let from = PlayedFrom::Playlist(p.id.clone());
                if let Some(e) = s.entries.iter_mut().find(|e| e.from == from) {
                    e.list = Some(PlayedList::Playlist(p.clone()));
                }
            }
        });
    }

    /// Saves and shows the change, if it is one.
    fn change(&mut self, f: impl FnOnce(&mut Saved)) {
        let Some(s) = &mut self.shown else { return };
        let before = s.clone();
        f(s);
        if *s == before {
            return;
        }
        let after = shown(s);
        self.disk.keep(KEY, &self.shown);
        if after != shown(&before) {
            self.bus.publish(Action::RecentlyPlayed(Arc::new(after)));
        }
    }

    fn publish(&self) {
        let played = self.shown.as_ref().map(shown).unwrap_or_default();
        self.bus.publish(Action::RecentlyPlayed(Arc::new(played)));
    }
}

fn shown(s: &Saved) -> Vec<Played> {
    let entries = s.entries.iter().filter_map(|e| {
        Some(Played {
            list: e.list.clone()?,
            track: e.track.clone(),
        })
    });
    entries.collect()
}

fn known(s: &AppState, from: &PlayedFrom) -> Option<PlayedList> {
    match from {
        PlayedFrom::Album(id) => s.album(id).cloned().map(PlayedList::Album),
        PlayedFrom::Artist(id) => s.artist(id).cloned().map(PlayedList::Artist),
        PlayedFrom::Playlist(id) => s.library.playlist(id).cloned().map(PlayedList::Playlist),
        PlayedFrom::SavedTracks => Some(PlayedList::Saved),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(track: &str, from: Option<PlayedFrom>, played_at: &str) -> HeardTrack {
        HeardTrack {
            track: track.into(),
            from,
            played_at: played_at.into(),
        }
    }

    fn order(s: &Saved) -> Vec<PlayedFrom> {
        s.entries.iter().map(|e| e.from.clone()).collect()
    }

    fn ms(time: &str) -> u64 {
        let time = chrono::DateTime::parse_from_rfc3339(time).unwrap();
        time.timestamp_millis() as u64
    }

    #[test]
    fn plays_here_and_elsewhere_stand_by_time_and_once() {
        let (album, artist) = (
            PlayedFrom::Album("a".into()),
            PlayedFrom::Artist("b".into()),
        );
        let list = PlayedFrom::Playlist("p".into());
        let mut s = Saved::empty("me".into());
        s.played(album.clone(), Some("t1".into()), ms("2026-12-31T12:00:00Z"));
        s.heard_elsewhere(vec![
            heard("t4", Some(artist.clone()), "2026-12-31T13:00:00.016Z"),
            heard("t3", None, "2026-12-31T12:50:00.016Z"),
            heard("t2", Some(list.clone()), "2026-12-31T11:00:00.016Z"),
            heard("t5", Some(artist.clone()), "2026-12-31T10:00:00.016Z"),
        ]);
        assert_eq!(order(&s), [artist, album.clone(), list]);
        // The older play of the artist did not replace the last song.
        assert_eq!(s.entries[0].track, Some("t4".into()));
        s.played(album.clone(), Some("t6".into()), ms("2026-12-31T14:00:00Z"));
        assert_eq!((order(&s).len(), &order(&s)[0]), (3, &album));
    }

    #[test]
    fn spotify_does_not_bring_back_what_it_already_said() {
        let list = Some(PlayedFrom::Playlist("p".into()));
        let mut s = Saved::empty("me".into());
        let answer = vec![heard("t", list, "2026-12-31T13:00:00Z")];
        s.heard_elsewhere(answer.clone());
        s.entries.clear();
        s.heard_elsewhere(answer);
        assert!(s.entries.is_empty());
    }

    #[test]
    fn a_song_played_here_does_not_come_again_from_spotify() {
        let album = Some(PlayedFrom::Album("a".into()));
        let mut s = Saved::empty("me".into());
        s.heard_here = vec![("t".into(), ms("2026-12-31T13:00:00Z"))];
        s.heard_elsewhere(vec![
            heard("t", album.clone(), "2026-12-31T13:04:00Z"),
            heard("other", None, "2026-12-31T13:02:00Z"),
        ]);
        assert!(s.entries.is_empty());
        // Later the same song played on the phone.
        s.heard_elsewhere(vec![heard("t", album, "2026-12-31T15:00:00Z")]);
        assert_eq!(s.entries.len(), 1);
    }

    #[test]
    fn songs_added_to_the_queue_are_not_of_the_list() {
        let queue = |current: &str, next: &[&str], suggested: &[&str]| QueueSnapshot {
            current: Some(current.into()),
            next_in_context: next.iter().map(|t| TrackId::new(*t)).collect(),
            suggested: suggested.iter().map(|t| TrackId::new(*t)).collect(),
            context_id: 1,
            context: PlayContext::Playlist("p".into()),
            ..QueueSnapshot::default()
        };
        let mut l = Listening::default();
        l.follow(queue("t1", &["t2"], &["s"]));
        l.follow(queue("queued", &["t2"], &["s"]));
        l.follow(queue("t2", &[], &["s"]));
        l.follow(queue("s", &[], &[]));
        let is = |t: &str| l.of_list.contains(&TrackId::new(t));
        assert!(is("t1") && is("t2"));
        assert!(!is("queued") && !is("s"));
    }

    #[test]
    fn a_song_counts_once_and_not_when_it_is_skipped() {
        let mut l = Listening::default();
        let track = TrackId::new("t");
        l.follow(QueueSnapshot {
            current: Some(track.clone()),
            context_id: 1,
            ..QueueSnapshot::default()
        });
        assert!(!l.reached(&track, Duration::from_secs(4)));
        assert!(l.reached(&track, Duration::from_secs(5)));
        assert!(!l.reached(&track, Duration::from_secs(6)));
        assert!(!l.reached(&"other".into(), Duration::from_secs(6)));
    }
}
