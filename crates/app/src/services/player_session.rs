//! The player's session on disk: the last track, its list and position, volume, shuffle
//! and repeat, so the app goes on where it stopped.

use super::disk::Disk;
use duckify_domain::ports::KeyValueStore;
use duckify_domain::{AlbumId, ArtistId, PlaylistId, Track, TrackId};
use duckify_player::{PlayContext, PlayerCommand, QueueItem, RepeatMode, ShuffleMode};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

/// Ključ sesije u trajnom skladištu.
const SESSION_KEY: &str = "player:session";
/// Pozicija ide pod svoj ključ: cela sesija nosi i podatke o pesmama iz reda, pa
/// bi se inače stotine kilobajta upisivale na svakih nekoliko sekundi.
const POSITION_KEY: &str = "player:position";
/// Most track metadata entries kept with the session (current + queue).
const MAX_SAVED_METAS: usize = 500;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct SavedItem {
    pub id: TrackId,
    pub album: Option<AlbumId>,
    pub artist: Option<ArtistId>,
}

impl From<&QueueItem> for SavedItem {
    fn from(i: &QueueItem) -> Self {
        Self {
            id: i.id.clone(),
            album: i.album.clone(),
            artist: i.artist.clone(),
        }
    }
}

impl From<&SavedItem> for QueueItem {
    fn from(i: &SavedItem) -> Self {
        Self {
            id: i.id.clone(),
            album: i.album.clone(),
            artist: i.artist.clone(),
            mixed_in: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) enum SavedContext {
    None,
    Album(AlbumId),
    Playlist(PlaylistId),
    Artist(ArtistId),
    SavedTracks,
}

/// Sačuvana sesija plejera (nije tajna, pa ide u običan keš).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct SavedSession {
    pub track: Option<TrackId>,
    /// The last song of `queue` that played: one that was queued by hand or suggested is
    /// not in there, and the list goes on behind this one.
    #[serde(default)]
    pub after: Option<TrackId>,
    /// Title, artists and cover of `track`, so the bar shows them at startup
    /// without a request (and never a bare track ID).
    #[serde(default)]
    pub meta: Option<Track>,
    /// Metadata of the current track and the queue, so the bar and the queue
    /// panel show names and covers at startup without waiting for the Web API.
    #[serde(default)]
    pub metas: Vec<Track>,
    pub position_ms: u64,
    pub queue: Vec<SavedItem>,
    pub context: SavedContext,
    pub volume: f32,
    pub shuffle: bool,
    /// Together with `shuffle`; apart from it, so older versions can read the file.
    #[serde(default)]
    pub smart_shuffle: bool,
    /// `track` was suggested by smart shuffle, so it is not in `queue`.
    #[serde(default)]
    pub mixed_in: bool,
    /// Songs heard lately, the newest first, so shuffle avoids them after a restart too.
    #[serde(default)]
    pub recent: Vec<TrackId>,
    /// 0 = isključeno, 1 = sve, 2 = jedna.
    pub repeat: u8,
}

impl Default for SavedSession {
    fn default() -> Self {
        Self {
            track: None,
            after: None,
            meta: None,
            metas: Vec::new(),
            position_ms: 0,
            queue: Vec::new(),
            context: SavedContext::None,
            volume: 1.0,
            shuffle: false,
            smart_shuffle: false,
            mixed_in: false,
            recent: Vec::new(),
            repeat: 0,
        }
    }
}

impl SavedSession {
    pub fn set_context(&mut self, c: &PlayContext) {
        self.context = match c {
            PlayContext::None => SavedContext::None,
            PlayContext::Album(a) => SavedContext::Album(a.clone()),
            PlayContext::Playlist(p) => SavedContext::Playlist(p.clone()),
            PlayContext::Artist(a) => SavedContext::Artist(a.clone()),
            PlayContext::SavedTracks => SavedContext::SavedTracks,
        };
    }

    pub fn context(&self) -> PlayContext {
        match &self.context {
            SavedContext::None => PlayContext::None,
            SavedContext::Album(a) => PlayContext::Album(a.clone()),
            SavedContext::Playlist(p) => PlayContext::Playlist(p.clone()),
            SavedContext::Artist(a) => PlayContext::Artist(a.clone()),
            SavedContext::SavedTracks => PlayContext::SavedTracks,
        }
    }

    pub fn shuffle_mode(&self) -> ShuffleMode {
        match (self.shuffle, self.smart_shuffle) {
            (false, _) => ShuffleMode::Off,
            (true, false) => ShuffleMode::On,
            (true, true) => ShuffleMode::Smart,
        }
    }

    pub fn set_shuffle(&mut self, mode: ShuffleMode) {
        self.shuffle = mode.is_on();
        self.smart_shuffle = mode == ShuffleMode::Smart;
        self.mixed_in &= self.smart_shuffle;
    }

    /// Keeps what is known about the current track and the queue.
    pub fn keep_metas(&mut self, known: impl Fn(&TrackId) -> Option<Track>) {
        let ids = self.track.iter().chain(self.queue.iter().map(|i| &i.id));
        let mut seen = HashSet::new();
        self.metas = ids
            .filter(|id| seen.insert((*id).clone()))
            .filter_map(known)
            .take(MAX_SAVED_METAS)
            .collect();
    }

    pub fn in_queue(&self, track: &TrackId) -> bool {
        self.queue.iter().any(|i| &i.id == track)
    }

    /// Another song is the current one now. `suggested`: smart shuffle found it.
    pub fn set_track(&mut self, track: &TrackId, meta: Option<Track>, suggested: bool) {
        let in_queue = self.in_queue(track);
        self.track = Some(track.clone());
        self.meta = meta;
        self.position_ms = 0;
        self.mixed_in = suggested && !in_queue;
        if in_queue {
            self.after = self.track.clone();
        }
    }

    pub fn repeat_mode(&self) -> RepeatMode {
        match self.repeat {
            1 => RepeatMode::All,
            2 => RepeatMode::One,
            _ => RepeatMode::Off,
        }
    }

    pub fn set_repeat(&mut self, r: RepeatMode) {
        self.repeat = match r {
            RepeatMode::Off => 0,
            RepeatMode::All => 1,
            RepeatMode::One => 2,
        };
    }

    /// The saved list with the saved song in it, and the place of that song.
    pub fn resume_queue(&self) -> Option<(Vec<QueueItem>, usize)> {
        let track = self.track.as_ref()?;
        let place = |id: &TrackId| self.queue.iter().position(|i| i.id == *id);
        let mut tracks: Vec<QueueItem> = self.queue.iter().map(QueueItem::from).collect();
        if let Some(start) = place(track) {
            return Some((tracks, start));
        }
        let song = QueueItem {
            mixed_in: self.mixed_in,
            ..QueueItem::new(track.clone())
        };
        let start = match self.after.as_ref().and_then(place) {
            Some(before) => before + 1,
            None if self.mixed_in => tracks.len(),
            // Nothing tells where in the list it was.
            None => return Some((vec![song], 0)),
        };
        tracks.insert(start, song);
        Some((tracks, start))
    }

    /// The command that goes on with the saved song.
    pub fn resume_command(&self) -> Option<PlayerCommand> {
        let (tracks, start) = self.resume_queue()?;
        Some(PlayerCommand::PlayTracks {
            tracks,
            start,
            context: self.context(),
        })
    }
}

/// Poslednja pozicija; važi samo za pesmu uz koju je upisana.
#[derive(Serialize, Deserialize)]
pub(super) struct SavedPosition {
    track: TrackId,
    position_ms: u64,
}

/// Čuvanje sesije u trajnom skladištu.
pub(super) struct SessionStore {
    pub disk: Disk,
    pub session: SavedSession,
    pub last_save: Option<Instant>,
    pub last_position: Instant,
}

impl SessionStore {
    pub fn load(store: Option<Arc<dyn KeyValueStore>>) -> (Self, Option<SavedSession>) {
        let disk = Disk::from(store);
        let loaded = disk.read::<SavedSession>(SESSION_KEY).map(|mut session| {
            if let Some(saved) = disk.read::<SavedPosition>(POSITION_KEY) {
                if session.track.as_ref() == Some(&saved.track) {
                    session.position_ms = saved.position_ms;
                }
            }
            session
        });
        (
            Self {
                disk,
                session: loaded.clone().unwrap_or_default(),
                last_save: None,
                last_position: Instant::now(),
            },
            loaded,
        )
    }

    pub fn save(&mut self) {
        self.last_save = Some(Instant::now());
        self.disk.keep(SESSION_KEY, &self.session);
        self.save_position();
    }

    pub fn save_position(&mut self) {
        self.last_position = Instant::now();
        if let Some(track) = self.session.track.clone() {
            let position_ms = self.session.position_ms;
            let saved = SavedPosition { track, position_ms };
            self.disk.keep(POSITION_KEY, &saved);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::StorageError;
    use std::collections::HashMap;
    use std::time::Duration;

    #[derive(Default)]
    struct MemKv(std::sync::Mutex<HashMap<String, Vec<u8>>>);
    impl KeyValueStore for MemKv {
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn put(&self, key: &str, value: &[u8], _ttl: Option<Duration>) -> Result<(), StorageError> {
            self.0.lock().unwrap().insert(key.into(), value.to_vec());
            Ok(())
        }
        fn delete(&self, key: &str) -> Result<(), StorageError> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[test]
    fn a_song_queued_by_hand_does_not_lose_the_list() {
        let mut s = SavedSession {
            queue: ["a", "b", "c"]
                .map(|id| SavedItem::from(&QueueItem::new(id.into())))
                .into(),
            ..SavedSession::default()
        };
        let resumed = |s: &SavedSession| {
            let (tracks, start) = s.resume_queue().unwrap();
            let ids: Vec<_> = tracks.iter().map(|i| i.id.to_string()).collect();
            (ids.join(" "), start)
        };
        s.set_track(&"b".into(), None, false);
        assert_eq!(resumed(&s), ("a b c".into(), 1));
        s.set_track(&"x".into(), None, false);
        assert_eq!(resumed(&s), ("a b x c".into(), 2));
        // Saved by an older version, which did not remember the place.
        s.after = None;
        assert_eq!(resumed(&s), ("x".into(), 0));
    }

    #[test]
    fn position_is_kept_separately_and_only_for_its_track() {
        let store: Arc<dyn KeyValueStore> = Arc::new(MemKv::default());
        let (mut session, _) = SessionStore::load(Some(store.clone()));
        session.session.track = Some("a".into());
        session.save();
        session.session.position_ms = 42_000;
        session.save_position();
        let (_, loaded) = SessionStore::load(Some(store.clone()));
        assert_eq!(loaded.unwrap().position_ms, 42_000);

        // Upis pozicije druge pesme ne sme da se primeni na ovu.
        session.session.track = Some("b".into());
        session.save_position();
        let (_, loaded) = SessionStore::load(Some(store));
        assert_eq!(loaded.unwrap().position_ms, 0);
    }
}
