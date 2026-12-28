//! What Home shows besides the library: the songs the user plays the most, new releases
//! of the artists they follow, and the playlists Spotify makes for them.
//!
//! The last answer is kept on disk and shown at once at the next start. What is old
//! loads again, also while the app stays open.

use super::library_service::{now_ms, LIST_CACHE_TTL};
use crate::bus::EventBus;
use crate::store::{Action, HomeShelves, SessionStatus};
use duckify_domain::ports::{KeyValueStore, PersonalPlaylists, Shelf, TopItems};
use duckify_domain::{Album, CatalogError, PageReq, Playlist, Track, UserId};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio::time::MissedTickBehavior;

/// How many of the most played songs are read; Home shows the first few.
const TOP_SONGS: u32 = 20;
const SONGS_FRESH: Duration = Duration::from_secs(24 * 3600);
/// Spotify changes some of the mixes every day.
const SHELVES_FRESH: Duration = Duration::from_secs(6 * 3600);
const RELEASES_FRESH: Duration = Duration::from_secs(3 * 3600);
/// How often it is checked whether something is old, or failed to load.
const CHECK: Duration = Duration::from_secs(30 * 60);
const KEY: &str = "home";

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Saved {
    owner: UserId,
    songs: Arc<Vec<Track>>,
    songs_at_ms: u64,
    shelves: Arc<HomeShelves>,
    made_for_you_at_ms: u64,
    top_mixes_at_ms: u64,
    // Not in what older versions saved.
    #[serde(default)]
    releases: Arc<Vec<Album>>,
    #[serde(default)]
    releases_at_ms: u64,
}

impl Saved {
    fn empty(owner: UserId) -> Self {
        Self {
            owner,
            songs: Arc::default(),
            songs_at_ms: 0,
            shelves: Arc::default(),
            made_for_you_at_ms: 0,
            top_mixes_at_ms: 0,
            releases: Arc::default(),
            releases_at_ms: 0,
        }
    }
}

enum Answer {
    Songs(Result<Vec<Track>, CatalogError>),
    Shelf(Shelf, Result<Vec<Playlist>, CatalogError>),
    Releases(Result<Vec<Album>, CatalogError>),
}

pub struct HomeService<C> {
    catalog: Arc<C>,
    personal: Option<Arc<dyn PersonalPlaylists>>,
    bus: EventBus,
    events: broadcast::Receiver<Action>,
    disk: Option<Arc<dyn KeyValueStore>>,
    /// What is on screen. Before the login ends, that of the last account.
    shown: Option<Saved>,
    signed_in: bool,
    answers_tx: mpsc::UnboundedSender<(UserId, Answer)>,
    answers: mpsc::UnboundedReceiver<(UserId, Answer)>,
}

fn is_old(at_ms: u64, fresh: Duration) -> bool {
    now_ms().saturating_sub(at_ms) >= fresh.as_millis() as u64
}

impl<C: TopItems + 'static> HomeService<C> {
    pub fn new(
        catalog: Arc<C>,
        personal: Option<Arc<dyn PersonalPlaylists>>,
        bus: EventBus,
        disk: Option<Arc<dyn KeyValueStore>>,
    ) -> Self {
        let (answers_tx, answers) = mpsc::unbounded_channel();
        Self {
            catalog,
            personal,
            events: bus.subscribe(),
            bus,
            disk,
            shown: None,
            signed_in: false,
            answers_tx,
            answers,
        }
    }

    pub async fn run(mut self) {
        self.shown = self.read();
        if self.shown.is_some() {
            self.publish();
        }
        let mut check = tokio::time::interval(CHECK);
        // After the computer slept once is enough.
        check.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = check.tick() => self.refresh(),
                Some((account, answer)) = self.answers.recv() => self.loaded(&account, answer),
                ev = self.events.recv() => match ev {
                    Ok(Action::Session(SessionStatus::LoggedIn(p))) => self.logged_in(p.id),
                    Ok(Action::Session(SessionStatus::LoggedOut)) => self.signed_in = false,
                    Ok(Action::SignedOut) => {
                        self.signed_in = false;
                        self.shown = None;
                        if let Some(disk) = &self.disk {
                            let _ = disk.delete(KEY);
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                },
            }
        }
    }

    fn logged_in(&mut self, account: UserId) {
        if !self.shown.as_ref().is_some_and(|s| s.owner == account) {
            self.shown = Some(Saved::empty(account));
        }
        self.signed_in = true;
        // Also when it is on screen: a login that ended took it away.
        self.publish();
        self.refresh();
    }

    fn publish(&self) {
        if let Some(s) = &self.shown {
            self.bus.publish(Action::TopSongs(s.songs.clone()));
            self.bus.publish(Action::HomeShelves(s.shelves.clone()));
            self.bus.publish(Action::NewReleases(s.releases.clone()));
        }
    }

    /// Asks for everything that is old.
    fn refresh(&self) {
        let Some(s) = self.shown.as_ref().filter(|_| self.signed_in) else {
            return;
        };
        if is_old(s.songs_at_ms, SONGS_FRESH) {
            let (c, tx, account) = (
                self.catalog.clone(),
                self.answers_tx.clone(),
                s.owner.clone(),
            );
            tokio::spawn(async move {
                let r = c.my_top_songs(PageReq::first(TOP_SONGS)).await;
                let _ = tx.send((account, Answer::Songs(r.map(|p| p.items))));
            });
        }
        let Some(personal) = &self.personal else {
            return;
        };
        if is_old(s.releases_at_ms, RELEASES_FRESH) {
            let (p, tx, account) = (personal.clone(), self.answers_tx.clone(), s.owner.clone());
            tokio::spawn(async move {
                let r = p.new_releases().await;
                let _ = tx.send((account, Answer::Releases(r)));
            });
        }
        for (shelf, at_ms) in [
            (Shelf::MadeForYou, s.made_for_you_at_ms),
            (Shelf::TopMixes, s.top_mixes_at_ms),
        ] {
            if is_old(at_ms, SHELVES_FRESH) {
                let (p, tx, account) = (personal.clone(), self.answers_tx.clone(), s.owner.clone());
                tokio::spawn(async move {
                    let r = p.shelf(shelf).await;
                    let _ = tx.send((account, Answer::Shelf(shelf, r)));
                });
            }
        }
    }

    /// Home goes without what failed, or keeps the saved one.
    fn loaded(&mut self, account: &UserId, answer: Answer) {
        let Some(s) = self.shown.as_mut().filter(|s| s.owner == *account) else {
            return;
        };
        match answer {
            Answer::Songs(Ok(songs)) => {
                s.songs = Arc::new(songs);
                s.songs_at_ms = now_ms();
            }
            Answer::Shelf(shelf, Ok(playlists)) => {
                let shelves = Arc::make_mut(&mut s.shelves);
                match shelf {
                    Shelf::MadeForYou => {
                        shelves.made_for_you = playlists;
                        s.made_for_you_at_ms = now_ms();
                    }
                    Shelf::TopMixes => {
                        shelves.top_mixes = playlists;
                        s.top_mixes_at_ms = now_ms();
                    }
                }
            }
            Answer::Releases(Ok(albums)) => {
                s.releases = Arc::new(albums);
                s.releases_at_ms = now_ms();
            }
            Answer::Songs(Err(e)) => {
                return tracing::warn!(error = %e, "most played songs not loaded")
            }
            Answer::Shelf(shelf, Err(e)) => {
                return tracing::warn!(error = %e, ?shelf, "Spotify's playlists not loaded")
            }
            Answer::Releases(Err(e)) => {
                return tracing::warn!(error = %e, "new releases not loaded")
            }
        }
        self.write();
        self.publish();
    }

    fn read(&self) -> Option<Saved> {
        let bytes = self.disk.as_ref()?.get(KEY).ok()??;
        serde_json::from_slice(&bytes)
            .map_err(|e| tracing::debug!(error = %e, "saved Home unreadable"))
            .ok()
    }

    fn write(&self) {
        let (Some(disk), Some(shown)) = (&self.disk, &self.shown) else {
            return;
        };
        let saved = serde_json::to_vec(shown)
            .map_err(|e| e.to_string())
            .and_then(|b| {
                disk.put(KEY, &b, Some(LIST_CACHE_TTL))
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = saved {
            tracing::warn!(error = %e, "Home not saved");
        }
    }
}
