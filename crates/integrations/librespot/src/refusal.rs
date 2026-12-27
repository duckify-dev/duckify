//! Tells an account that Spotify gives no audio keys from a single refused song.
//!
//! The refusal looks the same for both (librespot reports only [`AudioKeyError::AesKey`]),
//! so it is decided by what happens to several songs: an account that got a key in this
//! run can play, and one that got none for a few different songs in a row cannot.
//!
//! [`AudioKeyError::AesKey`]: librespot_core::audio_key::AudioKeyError::AesKey

use duckify_domain::TrackId;
use std::sync::{Mutex, MutexGuard};

/// This many different songs, and not one key.
const SONGS_REFUSED: usize = 3;

#[derive(Default)]
struct Seen {
    account: String,
    got_key: bool,
    refused: Vec<TrackId>,
}

#[derive(Default)]
pub(crate) struct Refusals(Mutex<Seen>);

impl Refusals {
    /// What is known about `account`; another one starts from nothing.
    fn of(&self, account: &str) -> MutexGuard<'_, Seen> {
        let mut seen = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if seen.account != account {
            *seen = Seen {
                account: account.to_owned(),
                ..Seen::default()
            };
        }
        seen
    }

    pub(crate) fn got_key(&self, account: &str) {
        let mut seen = self.of(account);
        seen.got_key = true;
        seen.refused.clear();
    }

    pub(crate) fn refused(&self, account: &str, track: &TrackId) {
        let mut seen = self.of(account);
        if !seen.got_key && seen.refused.len() < SONGS_REFUSED && !seen.refused.contains(track) {
            seen.refused.push(track.clone());
        }
    }

    /// The account gets no keys at all.
    pub(crate) fn whole_account(&self, account: &str) -> bool {
        self.of(account).refused.len() >= SONGS_REFUSED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refuse(r: &Refusals, account: &str, tracks: &[&str]) -> bool {
        for t in tracks {
            r.refused(account, &TrackId::new(*t));
        }
        r.whole_account(account)
    }

    #[test]
    fn several_songs_and_no_key_mean_the_account() {
        let r = Refusals::default();
        assert!(!refuse(&r, "a", &["1", "2"]));
        assert!(refuse(&r, "a", &["3"]));
    }

    #[test]
    fn one_song_tried_again_and_again_is_only_that_song() {
        let r = Refusals::default();
        assert!(!refuse(&r, "a", &["1", "1", "1", "1", "2"]));
    }

    #[test]
    fn an_account_that_got_a_key_can_play() {
        let r = Refusals::default();
        r.got_key("a");
        assert!(!refuse(&r, "a", &["1", "2", "3", "4"]));
        // Also when the key comes after the refusals.
        let r = Refusals::default();
        assert!(refuse(&r, "a", &["1", "2", "3"]));
        r.got_key("a");
        assert!(!r.whole_account("a"));
    }

    #[test]
    fn another_account_starts_from_nothing() {
        let r = Refusals::default();
        assert!(refuse(&r, "a", &["1", "2", "3"]));
        assert!(!refuse(&r, "b", &["1", "2"]));
        r.got_key("b");
        assert!(refuse(&r, "a", &["1", "2", "3"]));
    }
}
