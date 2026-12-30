//! How far each podcast episode was heard, so that it goes on from there the next time.
//!
//! Kept on this computer only, for the episodes heard last.

use super::disk::Disk;
use crate::store::EpisodeProgress;
use duckify_domain::TrackId;
use std::time::{Duration, Instant};

const KEY: &str = "player:episodes";
const MOST: usize = 500;
/// Less than this from the beginning is not worth going back to.
const WORTH_RESUMING: Duration = Duration::from_secs(10);
/// With less than this left only the closing words remain, so the episode was heard.
const CLOSING: Duration = Duration::from_secs(30);
const SAVE_EVERY: Duration = Duration::from_secs(5);

type Heard = (TrackId, EpisodeProgress);

/// The episode that plays.
struct Current {
    id: TrackId,
    duration: Option<Duration>,
    /// It got past its first seconds, so going back to them is meant.
    under_way: bool,
}

pub(super) struct Episodes {
    disk: Disk,
    /// Heard last first.
    heard: Vec<Heard>,
    current: Option<Current>,
    unsaved: bool,
    saved_at: Option<Instant>,
}

impl Episodes {
    pub fn load(disk: Disk) -> Self {
        Self {
            heard: disk.read(KEY).unwrap_or_default(),
            disk,
            current: None,
            unsaved: false,
            saved_at: None,
        }
    }

    pub fn all(&self) -> &[Heard] {
        &self.heard
    }

    /// A track started. Gives where to go on from, if it is an episode stopped midway.
    pub fn started(&mut self, id: &TrackId, duration: Option<Duration>) -> Option<Duration> {
        self.save();
        self.current = id.is_episode().then(|| Current {
            id: id.clone(),
            duration,
            under_way: false,
        });
        self.current.as_ref()?;
        let (_, heard) = self.heard.iter().find(|(e, _)| e == id)?;
        (!heard.finished && heard.position >= WORTH_RESUMING).then_some(heard.position)
    }

    pub fn has_duration(&mut self, id: &TrackId, duration: Duration) {
        if let Some(c) = self.current.as_mut().filter(|c| c.id == *id) {
            c.duration = Some(duration);
        }
    }

    /// Notes the position. Gives the episode when that is to be shown (not every time).
    pub fn reached(&mut self, id: &TrackId, position: Duration) -> Option<Heard> {
        let current = self.current.as_mut().filter(|c| c.id == *id)?;
        let at = self.heard.iter().position(|(e, _)| e == id);
        if position < WORTH_RESUMING {
            // At the start of every episode, also before it goes on from where it was.
            if !std::mem::take(&mut current.under_way) {
                return None;
            }
        }
        current.under_way |= position >= WORTH_RESUMING;
        let left = current.duration.map(|d| d.saturating_sub(position));
        let progress = EpisodeProgress {
            position,
            finished: left.is_some_and(|left| left <= CLOSING),
        };
        let before = at.map(|at| self.heard.remove(at).1);
        let heard = (id.clone(), progress);
        self.heard.insert(0, heard.clone());
        self.heard.truncate(MOST);
        self.unsaved = true;
        let due = self.saved_at.map_or(true, |t| t.elapsed() >= SAVE_EVERY);
        if due || before.is_some_and(|b| b.finished) != progress.finished {
            self.save();
            return Some(heard);
        }
        None
    }

    pub fn save(&mut self) {
        if std::mem::take(&mut self.unsaved) {
            self.saved_at = Some(Instant::now());
            self.disk.keep(KEY, &self.heard);
        }
    }

    pub fn forget(&mut self) {
        self.heard.clear();
        self.current = None;
        self.unsaved = false;
        self.disk.delete(KEY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LENGTH: Option<Duration> = Some(Duration::from_secs(3600));

    fn at(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    #[test]
    fn an_episode_goes_on_until_it_is_heard() {
        let mut e = Episodes::load(Disk::default());
        let (a, b) = (TrackId::episode("a"), TrackId::episode("b"));
        assert_eq!(e.started(&a, LENGTH), None);
        assert_eq!(e.reached(&a, at(2)), None);
        assert!(e.reached(&a, at(600)).is_some());
        // Of another track, or shown a moment ago.
        assert_eq!(e.reached(&b, at(900)), None);
        assert_eq!(e.reached(&a, at(601)), None);
        assert_eq!(e.started(&b, LENGTH), None);

        assert_eq!(e.started(&a, LENGTH), Some(at(601)));
        // It starts at the beginning before it gets there.
        e.reached(&a, at(0));
        assert_eq!(e.started(&a, LENGTH), Some(at(601)));
        let (_, end) = e.reached(&a, at(3580)).unwrap();
        assert!(end.finished);
        assert_eq!(e.started(&a, LENGTH), None, "heard: from the beginning");
        let (_, again) = e.reached(&a, at(20)).unwrap();
        assert!(!again.finished);
    }

    #[test]
    fn going_back_to_the_beginning_is_meant() {
        let mut e = Episodes::load(Disk::default());
        let id = TrackId::episode("a");
        e.started(&id, LENGTH);
        e.reached(&id, at(600));
        e.reached(&id, at(0));
        assert_eq!(e.started(&id, LENGTH), None);
    }

    #[test]
    fn songs_start_at_the_beginning() {
        let mut e = Episodes::load(Disk::default());
        let song = TrackId::new("song");
        e.started(&song, LENGTH);
        assert_eq!(e.reached(&song, at(100)), None);
        assert_eq!(e.started(&song, LENGTH), None);
    }
}
