//! When a song counts as listened to, by the rule of ListenBrainz: it was heard
//! for half of its length or for 4 minutes, whichever comes first. Sounds of up to 30
//! seconds are left out.
//!
//! Only the time in which something was heard counts. Skipping ahead in a song does not
//! bring that closer, and a pause does not either.

use crate::{Play, Song};
use duckify_domain::TrackId;
use std::time::{Duration, Instant};

const SHORTEST: Duration = Duration::from_secs(30);
const LONG_ENOUGH: Duration = Duration::from_secs(4 * 60);
/// Songs that are only skipped over are not announced.
const SETTLED: Duration = Duration::from_secs(2);
/// After a pause this long ListenBrainz may not show the song any more.
const LONG_PAUSE: Duration = Duration::from_secs(60);

/// What ListenBrainz should be told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Report {
    NowPlaying(Song),
    Listened(Play),
}

struct Current {
    track: TrackId,
    /// When it started, in seconds since 1970.
    at: u64,
    heard: Duration,
    announced: bool,
    counted: bool,
}

/// Follows what one player plays.
#[derive(Default)]
pub struct Listening {
    current: Option<Current>,
    /// Since when something is heard; `None` = nothing is.
    since: Option<Instant>,
    paused: Option<Instant>,
}

impl Listening {
    /// A song starts from its beginning, also the same one once more.
    pub fn started(&mut self, track: TrackId, now: Instant, at: u64) {
        self.current = Some(Current {
            track,
            at,
            heard: Duration::ZERO,
            announced: false,
            counted: false,
        });
        self.since = self.since.map(|_| now);
        self.paused = None;
    }

    /// Whether the player is heard now.
    pub fn set_playing(&mut self, playing: bool, now: Instant) {
        if playing == self.since.is_some() {
            return;
        }
        if let (Some(since), Some(c)) = (self.since.take(), &mut self.current) {
            c.heard += now.saturating_duration_since(since);
        }
        if !playing {
            self.paused = Some(now);
            return;
        }
        self.since = Some(now);
        let paused = self.paused.take();
        if paused.is_some_and(|at| now.saturating_duration_since(at) >= LONG_PAUSE) {
            if let Some(c) = &mut self.current {
                c.announced = false;
            }
        }
    }

    /// To be called now and then while something plays. `song` may not know a song yet;
    /// it is then asked again the next time.
    pub fn report(
        &mut self,
        now: Instant,
        song: impl FnOnce(&TrackId) -> Option<Song>,
    ) -> Option<Report> {
        let current = self.current.as_mut()?;
        let playing = self.since.map(|since| now.saturating_duration_since(since));
        let heard = current.heard + playing.unwrap_or_default();
        let announce = !current.announced && playing.is_some() && heard >= SETTLED;
        // Half of the shortest song that counts.
        let count = !current.counted && heard >= SHORTEST / 2;
        if !announce && !count {
            return None;
        }
        let song = song(&current.track)?;
        if announce {
            current.announced = true;
            return Some(Report::NowPlaying(song));
        }
        let length = Duration::from_secs(song.seconds);
        if length <= SHORTEST {
            current.counted = true;
            return None;
        }
        if heard < LONG_ENOUGH.min(length / 2) {
            return None;
        }
        current.counted = true;
        Some(Report::Listened(Play {
            song,
            at: current.at,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Player {
        listening: Listening,
        now: Instant,
        length: u64,
    }

    impl Player {
        fn new(length: u64) -> Self {
            let (listening, now) = (Listening::default(), Instant::now());
            Self {
                listening,
                now,
                length,
            }
        }

        fn start(&mut self, track: &str, at: u64) {
            self.listening.set_playing(true, self.now);
            self.listening.started(track.into(), self.now, at);
        }

        fn set_playing(&mut self, playing: bool) {
            self.listening.set_playing(playing, self.now);
        }

        /// Lets the time pass and gives what was reported: a name, and the start of a play.
        fn pass(&mut self, seconds: u64) -> Vec<(String, Option<u64>)> {
            let mut reports = Vec::new();
            for _ in 0..seconds * 4 {
                self.now += Duration::from_millis(250);
                let song = |id: &TrackId| {
                    Some(Song {
                        id: id.to_string(),
                        artist: "A".into(),
                        title: id.to_string(),
                        album: None,
                        seconds: self.length,
                        number: 0,
                    })
                };
                match self.listening.report(self.now, song) {
                    Some(Report::NowPlaying(s)) => reports.push((s.title, None)),
                    Some(Report::Listened(p)) => reports.push((p.song.title, Some(p.at))),
                    None => {}
                }
            }
            reports
        }
    }

    fn now(track: &str) -> (String, Option<u64>) {
        (track.into(), None)
    }

    fn listened(track: &str, at: u64) -> (String, Option<u64>) {
        (track.into(), Some(at))
    }

    #[test]
    fn half_of_a_song_counts_once() {
        let mut p = Player::new(200);
        p.start("a", 7);
        assert_eq!(p.pass(99), [now("a")]);
        assert_eq!(p.pass(101), [listened("a", 7)]);
    }

    #[test]
    fn four_minutes_of_a_long_song_are_enough() {
        let mut p = Player::new(3600);
        p.start("a", 7);
        assert_eq!(p.pass(239), [now("a")]);
        assert_eq!(p.pass(2), [listened("a", 7)]);
    }

    #[test]
    fn a_song_of_thirty_seconds_never_counts() {
        let mut p = Player::new(30);
        p.start("a", 7);
        assert_eq!(p.pass(30), [now("a")]);
        let mut p = Player::new(31);
        p.start("a", 7);
        assert_eq!(p.pass(31), [now("a"), listened("a", 7)]);
    }

    #[test]
    fn a_pause_is_not_listening() {
        let mut p = Player::new(200);
        p.start("a", 7);
        p.pass(90);
        p.set_playing(false);
        assert_eq!(p.pass(30), []);
        p.set_playing(true);
        assert_eq!(p.pass(9), []);
        assert_eq!(p.pass(2), [listened("a", 7)]);
        // Shown again after a long one.
        p.set_playing(false);
        p.pass(600);
        p.set_playing(true);
        assert_eq!(p.pass(90), [now("a")]);
    }

    #[test]
    fn skipped_songs_are_not_reported_and_a_repeated_one_counts_again() {
        let mut p = Player::new(200);
        p.start("a", 1);
        assert_eq!(p.pass(1), []);
        p.start("b", 2);
        assert_eq!(p.pass(200), [now("b"), listened("b", 2)]);
        p.start("b", 3);
        assert_eq!(p.pass(200), [now("b"), listened("b", 3)]);
    }

    #[test]
    fn waits_until_the_song_is_known() {
        let mut p = Player::new(200);
        p.start("a", 7);
        p.now += Duration::from_secs(150);
        assert_eq!(p.listening.report(p.now, |_| None), None);
        assert_eq!(p.pass(1), [now("a"), listened("a", 7)]);
    }
}
