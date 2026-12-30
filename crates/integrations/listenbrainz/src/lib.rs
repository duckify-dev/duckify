//! ListenBrainz: records what the user listens to on their ListenBrainz profile.
//!
//! - [`Listening`] decides when a song counts, by the rules of ListenBrainz.
//! - [`ListenBrainz`] connects the user's account and sends the plays. What cannot be sent
//!   waits in a file and goes out with the next song, or a little later.
//!
//! Does NOT: follow the player (`bin/duckify` does), or do anything at all until the
//! user connects an account.

mod api;
mod listening;
mod unsent;

pub use listening::{Listening, Report};

use api::{Api, ApiError, BATCH};
use duckify_domain::ports::SecretStore;
use duckify_domain::Track;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::sync::{watch, Notify};
use tokio::task::AbortHandle;
use unsent::Unsent;

/// Key of the connected account in the `SecretStore`.
const ACCOUNT_KEY: &str = "listenbrainz";
/// Wait after the first failure; it doubles with each next one.
const RETRY_AFTER: Duration = Duration::from_secs(60);
const LONGEST_RETRY: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Song {
    /// On Spotify.
    pub id: String,
    /// All of them: "A, B".
    pub artist: String,
    pub title: String,
    pub album: Option<String>,
    /// Length.
    pub seconds: u64,
    /// Place on the album, 0 if it is not known.
    pub number: u32,
}

impl Song {
    /// `None` when there is not enough to know the song by, and for an episode of a
    /// podcast: ListenBrainz is for music.
    pub fn from_track(track: &Track) -> Option<Self> {
        let artist = track.artist_names();
        let artist = artist.trim();
        let title = track.name.trim();
        if track.id.is_episode() || artist.is_empty() || title.is_empty() {
            return None;
        }
        let album = track.album.as_ref().map(|a| a.name.trim().to_owned());
        Some(Self {
            id: track.id.to_string(),
            artist: artist.to_owned(),
            title: title.to_owned(),
            album: album.filter(|a| !a.is_empty()),
            seconds: track.duration.as_secs(),
            number: track.track_number,
        })
    }
}

/// A song that was listened to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Play {
    pub song: Song,
    /// When it started, in seconds since 1970.
    pub at: u64,
}

// No `Debug`: the proxy holds a password.
pub struct Config {
    /// `None` = no proxy is set.
    pub proxy: Option<reqwest::Proxy>,
    /// Keeps the plays that wait to be sent. Not in the cache folder: they are nowhere
    /// else.
    pub unsent: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Disconnected,
    /// The token is being checked.
    Connecting,
    /// ListenBrainz could not be reached to check the token.
    Failed,
    /// ListenBrainz does not know the token.
    WrongToken,
    Connected {
        user: String,
        /// Plays that wait to be sent.
        unsent: usize,
    },
    /// The user made a new token on ListenBrainz's site. Plays wait until it is given here.
    Expired {
        user: String,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Account {
    user: String,
    token: String,
}

struct State {
    unsent: Unsent,
    now_playing: Option<Song>,
    expired: bool,
    /// Why the last token was not accepted.
    failed: Option<ApiError>,
    sign_in: Option<AbortHandle>,
}

type OnChange = Box<dyn Fn() + Send + Sync>;

struct Inner {
    api: Api,
    secrets: Arc<dyn SecretStore>,
    runtime: Handle,
    account: watch::Sender<Option<Account>>,
    state: Mutex<State>,
    /// There is something to send.
    work: Notify,
    on_change: Mutex<Option<OnChange>>,
}

#[derive(Clone)]
pub struct ListenBrainz(Arc<Inner>);

impl ListenBrainz {
    /// Goes on with the account connected in an earlier run, if there is one.
    pub fn new(config: Config, secrets: Arc<dyn SecretStore>, runtime: Handle) -> Self {
        Self::with_url(config, secrets, runtime, api::API.to_owned())
    }

    fn with_url(
        config: Config,
        secrets: Arc<dyn SecretStore>,
        runtime: Handle,
        url: String,
    ) -> Self {
        let this = Self(Arc::new(Inner {
            api: Api::new(url, config.proxy),
            secrets,
            runtime: runtime.clone(),
            account: watch::Sender::new(None),
            state: Mutex::new(State {
                unsent: Unsent::load(config.unsent),
                now_playing: None,
                expired: false,
                failed: None,
                sign_in: None,
            }),
            work: Notify::new(),
            on_change: Mutex::default(),
        }));
        // The system may ask the user before it gives a secret out.
        let load = this.clone();
        runtime.spawn_blocking(move || load.restore());
        let send = this.clone();
        runtime.spawn(async move { send.send_all().await });
        this
    }

    fn restore(&self) {
        let saved = match self.0.secrets.get(ACCOUNT_KEY) {
            Ok(saved) => saved,
            Err(e) => return tracing::warn!(error = %e, "ListenBrainz account not read"),
        };
        // The error could quote the secret.
        let account = saved.and_then(|s| serde_json::from_str::<Account>(&s).ok());
        // The user may have been faster.
        if let Some(account) = account.filter(|_| self.0.account.borrow().is_none()) {
            self.use_account(account);
        }
    }

    fn use_account(&self, account: Account) {
        {
            let mut state = self.state();
            state.unsent.belong_to(&account.user);
            state.expired = false;
            state.failed = None;
        }
        self.0.account.send_replace(Some(account));
        self.0.work.notify_one();
        self.changed();
    }

    pub fn status(&self) -> Status {
        let state = self.state();
        if state.sign_in.is_some() {
            return Status::Connecting;
        }
        match &*self.0.account.borrow() {
            Some(Account { user, .. }) if state.expired => Status::Expired { user: user.clone() },
            Some(Account { user, .. }) => Status::Connected {
                user: user.clone(),
                unsent: state.unsent.len(),
            },
            None => match state.failed {
                Some(ApiError::BadToken) => Status::WrongToken,
                Some(_) => Status::Failed,
                None => Status::Disconnected,
            },
        }
    }

    /// Called from the runtime whenever `status` changes.
    pub fn on_change(&self, f: impl Fn() + Send + Sync + 'static) {
        *lock(&self.0.on_change) = Some(Box::new(f));
    }

    /// Resolves once an account is connected, or at once if one is.
    pub async fn connected(&self) {
        let _ = self.0.account.subscribe().wait_for(Option::is_some).await;
    }

    /// Resolves once no account is connected, or at once if none is.
    pub async fn disconnected(&self) {
        let _ = self.0.account.subscribe().wait_for(Option::is_none).await;
    }

    /// Checks the token from the user's profile page and records there from then on.
    /// `false`: `token` cannot be one, so it was sent nowhere.
    pub fn connect(&self, token: &str) -> bool {
        let token = token.trim().to_owned();
        if !looks_like_token(&token) {
            return false;
        }
        {
            let mut state = self.state();
            // A newer token replaces the one that is being checked.
            if let Some(task) = state.sign_in.take() {
                task.abort();
            }
            state.failed = None;
            // The lock is held, so the task cannot get ahead of `sign_in`.
            let this = self.clone();
            let task = self
                .0
                .runtime
                .spawn(async move { this.sign_in(token).await });
            state.sign_in = Some(task.abort_handle());
        }
        self.changed();
        true
    }

    pub fn cancel(&self) {
        if let Some(task) = self.state().sign_in.take() {
            task.abort();
        }
        self.changed();
    }

    /// Forgets the account and what was not sent.
    pub fn disconnect(&self) {
        {
            let mut state = self.state();
            if let Some(task) = state.sign_in.take() {
                task.abort();
            }
            state.unsent.clear();
            state.now_playing = None;
            state.expired = false;
            state.failed = None;
        }
        self.0.account.send_replace(None);
        self.changed();
        let this = self.clone();
        self.0.runtime.spawn_blocking(move || {
            // Connected again in the meantime: that account has to stay.
            if this.0.account.borrow().is_some() {
                return;
            }
            if let Err(e) = this.0.secrets.delete(ACCOUNT_KEY) {
                tracing::warn!(error = %e, "ListenBrainz account not removed");
            }
        });
    }

    async fn sign_in(&self, token: String) {
        let user = self.0.api.user(&token).await;
        let (account, failed) = match user {
            Ok(user) => (Some(Account { user, token }), None),
            Err(e) => {
                tracing::warn!(error = %e, "ListenBrainz not connected");
                (None, Some(e))
            }
        };
        {
            let mut state = self.state();
            // Cancelled at the last moment.
            if state.sign_in.take().is_none() {
                return;
            }
            state.failed = failed;
        }
        match account {
            Some(account) => {
                self.use_account(account.clone());
                self.keep(account).await;
            }
            None => self.changed(),
        }
    }

    async fn keep(&self, account: Account) {
        let this = self.clone();
        let kept = tokio::task::spawn_blocking(move || {
            if !this.is_used(&account) {
                return Ok(());
            }
            let json = serde_json::to_string(&account).map_err(|e| e.to_string())?;
            let secrets = &this.0.secrets;
            secrets.set(ACCOUNT_KEY, &json).map_err(|e| e.to_string())
        });
        // It then works until Duckify is closed.
        if let Ok(Err(e)) = kept.await {
            tracing::warn!(error = %e, "ListenBrainz account not saved");
        }
    }

    pub fn report(&self, report: Report) {
        if self.0.account.borrow().is_none() {
            return;
        }
        match report {
            Report::NowPlaying(song) => self.state().now_playing = Some(song),
            Report::Listened(play) => {
                self.state().unsent.add(play);
                self.changed();
            }
        }
        self.0.work.notify_one();
    }

    /// Sleeps until there is something to send.
    async fn send_all(&self) {
        let mut failures = 0;
        loop {
            self.connected().await;
            match self.send_waiting().await {
                Ok(()) => {
                    failures = 0;
                    self.0.work.notified().await;
                }
                Err(e) => {
                    tracing::debug!(error = %e, "ListenBrainz not reached, trying later");
                    let wait = RETRY_AFTER * 2_u32.pow(failures.min(5));
                    failures += 1;
                    // The next song may find the network back sooner.
                    let next = self.0.work.notified();
                    let _ = tokio::time::timeout(wait.min(LONGEST_RETRY), next).await;
                }
            }
        }
    }

    /// Older plays first. An error means it is worth trying again.
    async fn send_waiting(&self) -> Result<(), ApiError> {
        let Some(account) = self.0.account.borrow().clone() else {
            return Ok(());
        };
        let mut batch = BATCH;
        loop {
            let plays = {
                let state = self.state();
                if state.expired {
                    return Ok(());
                }
                state.unsent.oldest(batch)
            };
            if plays.is_empty() {
                break;
            }
            let sent = self.0.api.listened(&account.token, &plays).await;
            match sent {
                Ok(()) => {}
                // One of them is to blame: find out which.
                Err(ApiError::BadRequest(_)) if plays.len() > 1 => {
                    batch = 1;
                    continue;
                }
                Err(ApiError::BadRequest(e)) => {
                    tracing::warn!(error = %e, "ListenBrainz does not take a play");
                }
                Err(e) => return self.give_up(&account, e),
            }
            if !self.is_used(&account) {
                return Ok(());
            }
            self.state().unsent.remove(&plays);
            self.changed();
        }
        let song = self.state().now_playing.take();
        if let Some(song) = song {
            // Not tried again: by then something else plays.
            match self.0.api.now_playing(&account.token, &song).await {
                Err(ApiError::BadToken) => return self.give_up(&account, ApiError::BadToken),
                Err(e) => tracing::debug!(error = %e, "now playing not sent"),
                Ok(()) => {}
            }
        }
        Ok(())
    }

    fn give_up(&self, account: &Account, error: ApiError) -> Result<(), ApiError> {
        if error != ApiError::BadToken {
            return Err(error);
        }
        if self.is_used(account) {
            tracing::warn!("ListenBrainz does not accept the token any more");
            self.state().expired = true;
            self.changed();
        }
        Ok(())
    }

    /// The user can disconnect, or connect another account, during a call.
    fn is_used(&self, account: &Account) -> bool {
        self.0.account.borrow().as_ref() == Some(account)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.0.state)
    }

    fn changed(&self) {
        if let Some(f) = &*lock(&self.0.on_change) {
            f();
        }
    }
}

/// They are UUIDs. The clipboard can hold anything, also something that is nobody's
/// business, so only what could be a token is sent.
fn looks_like_token(text: &str) -> bool {
    text.len() == 36 && text.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
