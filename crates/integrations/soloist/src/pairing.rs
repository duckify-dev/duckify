//! When to ask for pairing. Soloist says "not logged in" both when nobody has paired it
//! and while it is only not connected to Spotify: at its start, after sleep, without
//! network. Who has paired it before is asked again only when that does not pass.

use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// How long Soloist may take to log in again while Spotify is reachable.
const GRACE: Duration = Duration::from_secs(30);
/// Looked at many times a second; after a longer gap the computer was asleep.
const ASLEEP: Duration = Duration::from_secs(10);
/// Where players ask for a server to connect to.
const SPOTIFY: (&str, u16) = ("apresolve.spotify.com", 443);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Says that Soloist was paired; the login itself is only in Soloist's own files.
fn marker(dir: &Path) -> PathBuf {
    dir.join("paired")
}

pub(crate) fn paired_before(dir: &Path) -> bool {
    marker(dir).is_file()
}

pub(crate) fn remember(dir: &Path) {
    if !paired_before(dir) {
        if let Err(error) = std::fs::write(marker(dir), "") {
            tracing::warn!(%error, "pairing of Soloist not remembered");
        }
    }
}

/// From now on "not logged in" means "to be paired", also after a restart.
pub(crate) fn forget(dir: &Path) {
    let _ = std::fs::remove_file(marker(dir));
}

/// Time without a login in one run of a Soloist that was paired before.
#[derive(Default)]
pub(crate) struct LoginWait {
    began: Option<Instant>,
    /// Start of the current `GRACE`.
    since: Option<Instant>,
    seen: Option<Instant>,
    online: Option<Receiver<bool>>,
}

impl LoginWait {
    /// `true` = the wait begins with this.
    pub(crate) fn begin(&mut self, now: Instant) -> bool {
        if self.began.is_some() {
            return false;
        }
        self.began = Some(now);
        self.since = Some(now);
        self.seen = Some(now);
        true
    }

    /// Ends the wait and gives its length.
    pub(crate) fn end(&mut self, now: Instant) -> Option<Duration> {
        let began = std::mem::take(self).began?;
        Some(now.saturating_duration_since(began))
    }

    /// `true` = it did not pass: Soloist has to be paired again. `check` finds out
    /// whether Spotify can be reached, without blocking.
    pub(crate) fn over(&mut self, now: Instant, check: impl FnOnce() -> Receiver<bool>) -> bool {
        let (Some(since), Some(seen)) = (self.since, self.seen.replace(now)) else {
            return false;
        };
        if now.saturating_duration_since(seen) > ASLEEP {
            self.since = Some(now);
            self.online = None;
            return false;
        }
        let Some(online) = &self.online else {
            if now.saturating_duration_since(since) >= GRACE {
                self.online = Some(check());
            }
            return false;
        };
        match online.try_recv() {
            Ok(true) => true,
            Err(TryRecvError::Empty) => false,
            Ok(false) | Err(TryRecvError::Disconnected) => {
                tracing::info!("Spotify is not reachable, still waiting for Soloist's login");
                self.since = Some(now);
                self.online = None;
                false
            }
        }
    }
}

/// Directly, as Soloist connects: it has no proxy setting.
pub(crate) fn check_online() -> Receiver<bool> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("duckify-soloist-net".into())
        .spawn(move || {
            let online = SPOTIFY.to_socket_addrs().is_ok_and(|mut addresses| {
                addresses.any(|a| TcpStream::connect_timeout(&a, CONNECT_TIMEOUT).is_ok())
            });
            let _ = tx.send(online);
        });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(online: bool) -> Receiver<bool> {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(online).unwrap();
        rx
    }

    /// Looks every second for `secs`; gives the second in which pairing was due.
    fn watch(w: &mut LoginWait, from: Instant, secs: u64, online: bool) -> Option<u64> {
        (1..=secs).find(|s| w.over(from + Duration::from_secs(*s), || answer(online)))
    }

    #[test]
    fn a_login_that_stays_away_is_asked_for_within_a_minute() {
        let t = Instant::now();
        let mut w = LoginWait::default();
        assert!(w.begin(t));
        assert!(!w.begin(t + Duration::from_secs(1)), "one wait");
        assert_eq!(watch(&mut w, t, 60, true), Some(GRACE.as_secs() + 1));
    }

    #[test]
    fn nothing_is_asked_while_spotify_is_out_of_reach() {
        let t = Instant::now();
        let mut w = LoginWait::default();
        w.begin(t);
        assert_eq!(watch(&mut w, t, 600, false), None);
        // Back online: Soloist first gets its time to log in.
        let t = t + Duration::from_secs(600);
        assert!(watch(&mut w, t, 90, true).is_some_and(|s| s > 5));
    }

    #[test]
    fn sleep_does_not_count() {
        let t = Instant::now();
        let mut w = LoginWait::default();
        w.begin(t);
        assert_eq!(watch(&mut w, t, 5, true), None);
        let woken = t + Duration::from_secs(8 * 3600);
        assert!(!w.over(woken, || answer(true)));
        assert_eq!(watch(&mut w, woken, 20, true), None);
        assert_eq!(
            w.end(woken + Duration::from_secs(20)),
            Some(Duration::from_secs(8 * 3600 + 20))
        );
        assert_eq!(watch(&mut w, woken, 100, true), None, "logged in");
    }

    #[test]
    fn pairing_is_remembered_until_it_is_lost() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!paired_before(dir.path()));
        remember(dir.path());
        assert!(paired_before(dir.path()));
        forget(dir.path());
        assert!(!paired_before(dir.path()));
    }
}
