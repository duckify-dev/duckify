//! ListenBrainz: from what the player on this computer plays to the user's profile, and its
//! section in Settings.

use crate::wiring::Args;
use duckify_app::{Action, AppHandle};
use duckify_domain::ports::SecretStore;
use duckify_listenbrainz::{Config, ListenBrainz, Listening, Song, Status};
use duckify_player::{PlayerEvent, PlayerState};
use duckify_storage::{AppPaths, ConfigStore};
use duckify_views::{ListenBrainzHook, ListenBrainzStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::runtime::Handle;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::UnboundedSender;

struct Hook {
    listenbrainz: ListenBrainz,
    /// This run plays through Soloist.
    soloist: bool,
    /// Plays through Soloist are recorded too.
    records_soloist: Arc<AtomicBool>,
}

/// `None` in the demo.
pub fn hook(
    args: &Args,
    rt: Handle,
    app: AppHandle,
    proxy: Option<reqwest::Proxy>,
    secrets: Arc<dyn SecretStore>,
    soloist: bool,
    changed: UnboundedSender<()>,
) -> Option<Arc<dyn ListenBrainzHook>> {
    if args.demo {
        return None;
    }
    let config = Config {
        proxy,
        unsent: AppPaths::system()
            .ok()?
            .config_dir
            .join("listenbrainz.json"),
    };
    let listenbrainz = ListenBrainz::new(config, secrets, rt.clone());
    listenbrainz.on_change(move || {
        let _ = changed.send(());
    });
    let saved = ConfigStore::system().and_then(|s| s.load());
    let on = saved.map_or(true, |c| c.listenbrainz.soloist);
    let records_soloist = Arc::new(AtomicBool::new(on));
    let wanted = records_soloist.clone();
    let records = move || !soloist || wanted.load(Ordering::Relaxed);
    rt.spawn(follow(app, listenbrainz.clone(), records));
    Some(Arc::new(Hook {
        listenbrainz,
        soloist,
        records_soloist,
    }))
}

/// Tells ListenBrainz what this computer plays, while an account is connected. What another
/// device of the Spotify account plays is not reported.
async fn follow(app: AppHandle, listenbrainz: ListenBrainz, records: impl Fn() -> bool) {
    loop {
        listenbrainz.connected().await;
        let mut actions = app.actions();
        let mut listening = Listening::default();
        join_in(&app, &mut listening);
        let state = app.subscribe();
        loop {
            let action = tokio::select! {
                action = actions.recv() => match action {
                    Ok(action) => action,
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return,
                },
                () = listenbrainz.disconnected() => break,
            };
            let event = match action {
                Action::Player(event) => event,
                // The next person to log in is not to be recorded on this profile.
                Action::SignedOut => {
                    listenbrainz.disconnect();
                    break;
                }
                _ => continue,
            };
            // Before the event, which may end the song.
            let song = |id: &_| state.borrow().tracks.get(id).and_then(Song::from_track);
            if let Some(report) = listening.report(Instant::now(), song) {
                if records() {
                    listenbrainz.report(report);
                }
            }
            apply(event, &mut listening);
        }
    }
}

/// A song that already plays counts from now on.
fn join_in(app: &AppHandle, listening: &mut Listening) {
    let state = app.state();
    let here = state.local.as_deref().unwrap_or(&state.playback);
    if let Some(track) = here.track.clone() {
        listening.set_playing(here.is_playing(), Instant::now());
        listening.started(track, Instant::now(), unix_time());
    }
}

fn apply(event: PlayerEvent, listening: &mut Listening) {
    let now = Instant::now();
    match event {
        PlayerEvent::StateChanged(state) => {
            listening.set_playing(matches!(state, PlayerState::Playing { .. }), now);
        }
        PlayerEvent::TrackChanged { track, .. } => listening.started(track, now, unix_time()),
        _ => {}
    }
}

fn unix_time() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}

impl ListenBrainzHook for Hook {
    fn status(&self) -> ListenBrainzStatus {
        match self.listenbrainz.status() {
            Status::Disconnected => ListenBrainzStatus::Disconnected,
            Status::Connecting => ListenBrainzStatus::Connecting,
            Status::Failed => ListenBrainzStatus::Failed,
            Status::WrongToken => ListenBrainzStatus::WrongToken,
            Status::Connected { user, unsent } => ListenBrainzStatus::Connected { user, unsent },
            Status::Expired { user } => ListenBrainzStatus::Expired { user },
        }
    }

    fn connect(&self, token: &str) -> bool {
        self.listenbrainz.connect(token)
    }

    fn cancel(&self) {
        self.listenbrainz.cancel();
    }

    fn disconnect(&self) {
        self.listenbrainz.disconnect();
    }

    fn records_soloist(&self) -> Option<bool> {
        let on = self.records_soloist.load(Ordering::Relaxed);
        self.soloist.then_some(on)
    }

    fn set_records_soloist(&self, on: bool) {
        self.records_soloist.store(on, Ordering::Relaxed);
        crate::settings::save("ListenBrainz settings", |c| c.listenbrainz.soloist = on);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_listenbrainz::Report;
    use std::time::Duration;

    #[test]
    fn a_song_repeated_without_a_gap_starts_again() {
        let mut listening = Listening::default();
        let started = || PlayerEvent::TrackChanged {
            track: "a".into(),
            duration: None,
            quality: None,
        };
        let playing = PlayerState::Playing {
            track: "a".into(),
            pos: Duration::ZERO,
        };
        apply(PlayerEvent::StateChanged(playing), &mut listening);
        let song = |_: &_| {
            Some(Song {
                id: "a".into(),
                artist: "A".into(),
                title: "a".into(),
                album: None,
                seconds: 200,
                number: 1,
            })
        };
        for _ in 0..2 {
            apply(started(), &mut listening);
            let later = Instant::now() + Duration::from_secs(150);
            let now = listening.report(later, song);
            assert!(matches!(now, Some(Report::NowPlaying(_))));
            let counted = listening.report(later, song);
            assert!(matches!(counted, Some(Report::Listened(_))));
            assert_eq!(listening.report(later, song), None);
        }
    }
}
