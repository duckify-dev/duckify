//! Prijava i odjava.

use crate::bus::EventBus;
use crate::store::{Action, FollowAccess, KeyCheck, SessionStatus};
use duckify_domain::ports::{AuthEvent, AuthProvider, AuthState, BrowserPrompt};
use duckify_domain::AuthError;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionRequest {
    Login,
    /// Stops the login in progress.
    CancelLogin,
    /// Opens the login page again while the login waits for it.
    ReopenBrowser,
    Logout,
    /// Asks in the browser to also allow following artists.
    AllowFollowing,
    /// The user does not want that; stops the question if it is in the browser.
    RefuseFollowing,
    /// Asks in the browser to let the app behind this API key in, and then uses it.
    UseApiKey(String),
    /// Stops that; the key in use stays.
    CancelApiKey,
}

/// Keeps the API key for the next start.
pub type KeepApiKey = Arc<dyn Fn(&str) + Send + Sync>;

/// Clears caches the app can't see. After a logout it runs before the state changes.
pub type ClearHook = Arc<dyn Fn() + Send + Sync>;

pub struct SessionService<A: AuthProvider> {
    inbox: mpsc::UnboundedReceiver<SessionRequest>,
    auth: Arc<A>,
    bus: EventBus,
    events: mpsc::UnboundedReceiver<AuthEvent>,
    clear_api_cache: Option<ClearHook>,
    keep_api_key: Option<KeepApiKey>,
    logged_in: bool,
}

/// How a question in the browser ended.
enum Asked {
    Answered(Result<(), AuthError>),
    /// The user stopped it here.
    Stopped,
    /// The login ended meanwhile.
    Expired,
    Logout,
    Quit,
}

impl<A: AuthProvider + 'static> SessionService<A> {
    pub fn new(
        inbox: mpsc::UnboundedReceiver<SessionRequest>,
        auth: Arc<A>,
        bus: EventBus,
        clear_api_cache: Option<ClearHook>,
        keep_api_key: Option<KeepApiKey>,
    ) -> Self {
        let (tx, events) = mpsc::unbounded_channel();
        auth.observe(Arc::new(move |e| {
            let _ = tx.send(e);
        }));
        Self {
            inbox,
            auth,
            bus,
            events,
            clear_api_cache,
            keep_api_key,
            logged_in: false,
        }
    }

    pub async fn run(mut self) {
        loop {
            tokio::select! {
                req = self.inbox.recv() => match req {
                    Some(SessionRequest::Login) => self.login().await,
                    Some(SessionRequest::Logout) => self.logout().await,
                    Some(SessionRequest::AllowFollowing) => self.allow_following().await,
                    Some(SessionRequest::UseApiKey(id)) => self.use_api_key(id).await,
                    // The window with the question is closed.
                    Some(SessionRequest::CancelApiKey) => self.key_check(KeyCheck::Idle),
                    Some(SessionRequest::RefuseFollowing) => {
                        self.follow_access(FollowAccess::Needed)
                    }
                    // The login ended just before the click.
                    Some(SessionRequest::CancelLogin | SessionRequest::ReopenBrowser) => {}
                    None => break,
                },
                Some(e) = self.events.recv() => self.outside_login(e),
            }
        }
    }

    fn status(&self, s: SessionStatus) {
        self.bus.publish(Action::Session(s));
    }

    /// Events outside a login; leftovers of an ended one say nothing any more.
    fn outside_login(&mut self, e: AuthEvent) {
        match e {
            AuthEvent::NotSaved => self.not_saved(),
            AuthEvent::Expired if self.logged_in => {
                self.logged_in = false;
                self.status(SessionStatus::Failed(AuthError::Expired));
            }
            AuthEvent::Expired | AuthEvent::Browser(_) | AuthEvent::BrowserDone => {}
        }
    }

    fn not_saved(&self) {
        self.bus
            .publish(Action::Notice(duckify_i18n::t("notice.login_not_saved")));
    }

    /// Logs in while still listening, so the login can be cancelled at any moment.
    /// Another `Login` meanwhile (a second click) changes nothing.
    async fn login(&mut self) {
        self.logged_in = false;
        self.status(SessionStatus::LoggingIn(None));
        let auth = self.auth.clone();
        let mut login = Box::pin(auth.login());
        let end = loop {
            tokio::select! {
                r = &mut login => break Ok(r),
                Some(e) = self.events.recv() => match e {
                    AuthEvent::Browser(p) => self.status(SessionStatus::LoggingIn(Some(p))),
                    AuthEvent::BrowserDone => self.status(SessionStatus::LoggingIn(None)),
                    AuthEvent::NotSaved => self.not_saved(),
                    AuthEvent::Expired => {}
                },
                req = self.inbox.recv() => match req {
                    Some(
                        SessionRequest::Login
                        | SessionRequest::AllowFollowing
                        | SessionRequest::RefuseFollowing
                        | SessionRequest::UseApiKey(_)
                        | SessionRequest::CancelApiKey,
                    ) => {}
                    Some(SessionRequest::ReopenBrowser) => self.auth.reopen_browser(),
                    Some(r @ (SessionRequest::CancelLogin | SessionRequest::Logout)) => {
                        break Err(r)
                    }
                    None => return,
                },
            }
        };
        // Dropping it stops the login and frees the local port.
        drop(login);
        match end {
            Ok(Ok(profile)) => {
                self.logged_in = true;
                self.key_check(KeyCheck::Idle);
                self.bus.publish(Action::ApiKey {
                    key: self.auth.api_key(),
                    redirect_uri: self.auth.redirect_uri(),
                });
                self.status(SessionStatus::LoggedIn(profile));
            }
            Ok(Err(AuthError::Cancelled)) => self.status(SessionStatus::LoggedOut),
            Ok(Err(e)) => self.status(SessionStatus::Failed(e)),
            Err(SessionRequest::Logout) => self.logout().await,
            Err(_) => self.status(SessionStatus::LoggedOut),
        }
    }

    fn follow_access(&self, a: FollowAccess) {
        self.bus.publish(Action::FollowAccess(a));
    }

    fn key_check(&self, c: KeyCheck) {
        self.bus.publish(Action::KeyCheck(c));
    }

    /// Waits for a question that `asking` put in the browser. `waiting` shows it. The
    /// login goes on as it was, whatever comes of this.
    async fn in_browser(
        &mut self,
        asking: impl Future<Output = Result<(), AuthError>>,
        waiting: impl Fn(Option<BrowserPrompt>) -> Action,
    ) -> Asked {
        self.bus.publish(waiting(None));
        // Dropping it frees the local port.
        let mut asking = std::pin::pin!(asking);
        loop {
            tokio::select! {
                r = &mut asking => return Asked::Answered(r),
                Some(e) = self.events.recv() => match e {
                    AuthEvent::Browser(p) => self.bus.publish(waiting(Some(p))),
                    AuthEvent::BrowserDone => self.bus.publish(waiting(None)),
                    AuthEvent::NotSaved => self.not_saved(),
                    AuthEvent::Expired => return Asked::Expired,
                },
                req = self.inbox.recv() => match req {
                    Some(
                        SessionRequest::Login
                        | SessionRequest::AllowFollowing
                        | SessionRequest::UseApiKey(_),
                    ) => {}
                    Some(SessionRequest::ReopenBrowser) => self.auth.reopen_browser(),
                    Some(
                        SessionRequest::RefuseFollowing
                        | SessionRequest::CancelApiKey
                        | SessionRequest::CancelLogin,
                    ) => return Asked::Stopped,
                    Some(SessionRequest::Logout) => return Asked::Logout,
                    None => return Asked::Quit,
                },
            }
        }
    }

    async fn allow_following(&mut self) {
        if !self.logged_in {
            return;
        }
        let auth = self.auth.clone();
        let waiting = |p| Action::FollowAccess(FollowAccess::Waiting(p));
        match self.in_browser(auth.allow_following(), waiting).await {
            Asked::Answered(Ok(())) => self.follow_access(FollowAccess::Allowed),
            Asked::Answered(Err(AuthError::Cancelled)) | Asked::Stopped => {
                self.follow_access(FollowAccess::Needed)
            }
            Asked::Answered(Err(e)) => self.follow_access(FollowAccess::Failed(e)),
            Asked::Expired => {
                self.follow_access(FollowAccess::Needed);
                self.outside_login(AuthEvent::Expired);
            }
            Asked::Logout => self.logout().await,
            Asked::Quit => {}
        }
    }

    async fn use_api_key(&mut self, id: String) {
        let AuthState::LoggedIn(profile) = self.auth.state() else {
            return;
        };
        let auth = self.auth.clone();
        let waiting = |p| Action::KeyCheck(KeyCheck::Waiting(p));
        match self.in_browser(auth.use_api_key(id.clone()), waiting).await {
            Asked::Answered(Ok(())) => {
                if let Some(keep) = &self.keep_api_key {
                    keep(&id);
                }
                if let Some(f) = &self.clear_api_cache {
                    f();
                }
                self.key_check(KeyCheck::Done);
                self.bus.publish(Action::ApiKey {
                    key: self.auth.api_key(),
                    redirect_uri: self.auth.redirect_uri(),
                });
                // The new login was asked for everything, following too.
                self.follow_access(FollowAccess::Allowed);
                // Whatever waited for the key loads now, as after a login.
                self.status(SessionStatus::LoggedIn(profile));
            }
            Asked::Answered(Err(AuthError::Cancelled)) | Asked::Stopped => {
                self.key_check(KeyCheck::Idle)
            }
            Asked::Answered(Err(e)) => self.key_check(KeyCheck::Failed(e)),
            Asked::Expired => {
                self.key_check(KeyCheck::Idle);
                self.outside_login(AuthEvent::Expired);
            }
            Asked::Logout => self.logout().await,
            Asked::Quit => {}
        }
    }

    async fn logout(&mut self) {
        self.logged_in = false;
        self.status(SessionStatus::LoggingOut);
        let r = self.auth.logout().await;
        if let Some(f) = &self.clear_api_cache {
            f();
        }
        self.bus.publish(Action::SignedOut);
        self.status(match r {
            Ok(()) => SessionStatus::LoggedOut,
            Err(e) => SessionStatus::LogoutFailed(e.to_string()),
        });
    }
}
