//! `AuthProvider` nad librespot sesijom i OAuth tokenima.

use crate::events::Events;
use crate::http;
use crate::session::SessionManager;
use crate::token::{to_access_token, TokenManager};
use duckify_domain::ports::{AccessToken, AuthObserver, AuthProvider, AuthState};
use duckify_domain::{AuthError, UserId, UserProfile};
use librespot_oauth::OAuthToken;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

/// Cheapest Web API call that every account may make; 403 = not on the app's list.
const PROBE_URL: &str = "https://api.spotify.com/v1/me";

pub struct LibrespotAuth {
    sessions: Arc<SessionManager>,
    tokens: Arc<TokenManager>,
    /// Sopstvena Web API aplikacija; `None` = Web API koristi token sesije.
    web_tokens: Option<Arc<TokenManager>>,
    /// Which tokens the Web API uses; requests wait until the login decides.
    web_access: watch::Sender<WebAccess>,
    state: Mutex<AuthState>,
    events: Arc<Events>,
}

/// Which login the Web API requests go through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WebAccess {
    /// The login has not decided yet. The playback token must not be used
    /// meanwhile: its client ID is shared by every librespot program and mostly
    /// answers 429, which then holds back all other requests too.
    Undecided,
    OwnApp,
    /// No own app, or this account may not use it (403).
    PlaybackToken,
    /// Logged out, or the login failed.
    Closed,
}

/// Waits for the login under way to decide; `Closed` means there is no login.
async fn decided(access: &watch::Sender<WebAccess>) -> Result<WebAccess, AuthError> {
    let mut rx = access.subscribe();
    let access = rx
        .wait_for(|a| *a != WebAccess::Undecided)
        .await
        .map_or(WebAccess::Closed, |a| *a);
    match access {
        WebAccess::Closed => Err(AuthError::InvalidCredentials),
        a => Ok(a),
    }
}

/// Undoes a login that did not finish: failed, or cancelled by dropping its future.
struct Unfinished<'a>(Option<&'a LibrespotAuth>);

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        if let Some(auth) = self.0 {
            auth.sessions.shutdown();
            auth.web_access.send_replace(WebAccess::Closed);
            auth.set(AuthState::LoggedOut);
        }
    }
}

impl LibrespotAuth {
    pub(crate) fn new(
        sessions: Arc<SessionManager>,
        tokens: Arc<TokenManager>,
        web_tokens: Option<Arc<TokenManager>>,
        events: Arc<Events>,
    ) -> Self {
        Self {
            sessions,
            tokens,
            web_tokens,
            web_access: watch::Sender::new(WebAccess::Undecided),
            state: Mutex::new(AuthState::LoggedOut),
            events,
        }
    }

    /// Logs in to the own Web API app and checks that this account may use it.
    /// Returns whether the Web API should use it; otherwise the playback token is used,
    /// and the name of the account, if it was read.
    async fn connect_web_api(
        &self,
        web: &Arc<TokenManager>,
        playback_account: &str,
    ) -> Result<(bool, Option<String>), AuthError> {
        if web.is_forbidden() {
            tracing::info!(
                "this account may not use Duckify's Web API app, using the playback token"
            );
            return Ok((false, None));
        }
        let token = web.obtain().await?;
        match probe(&token.access_token, web.proxy()).await {
            Some((403, _)) => {
                tracing::warn!(
                    "Web API app answered 403: the account is not on the app's user list; \
                     using the playback token (may hit 429 sooner)"
                );
                web.mark_forbidden().await;
                Ok((false, None))
            }
            Some((status, Some(web)))
                if status < 400 && !playback_account.is_empty() && web.id != playback_account =>
            {
                tracing::warn!(
                    "playback and Web API logins are different accounts; using the playback account for catalog requests"
                );
                Ok((false, None))
            }
            Some((status, Some(web)))
                if status < 400 && !playback_account.is_empty() && web.id == playback_account =>
            {
                tracing::info!(status, account_match = true, "Web API app checked");
                Ok((true, web.name))
            }
            Some((status, _)) if status < 400 => {
                tracing::warn!(
                    status,
                    "Web API login succeeded, but account matching could not be checked"
                );
                Ok((true, None))
            }
            result => {
                let status = result.map(|(status, _)| status);
                tracing::info!(?status, "Web API app checked");
                Ok((true, None))
            }
        }
    }

    /// This account can't be used: without this, "try again" would silently take the
    /// same saved login instead of letting the user pick another account.
    async fn forget_rejected(&self) {
        if let Err(e) = self.forget().await {
            tracing::warn!(error = %e, "rejected login not removed");
        }
    }

    /// Forgets both logins, so the next one asks in the browser. Tries both even if
    /// one fails.
    async fn forget(&self) -> Result<(), AuthError> {
        let web = match &self.web_tokens {
            Some(web) => web.clear().await,
            None => Ok(()),
        };
        self.tokens.clear().await.and(web)
    }

    /// The login that Web API requests go through.
    async fn web_api_tokens(&self) -> Result<&Arc<TokenManager>, AuthError> {
        let access = decided(&self.web_access).await?;
        Ok(match &self.web_tokens {
            Some(web) if access == WebAccess::OwnApp => web,
            _ => &self.tokens,
        })
    }

    fn set(&self, s: AuthState) {
        if let Ok(mut g) = self.state.lock() {
            *g = s;
        }
    }
}

impl AuthProvider for LibrespotAuth {
    fn state(&self) -> AuthState {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or(AuthState::LoggedOut)
    }

    fn observe(&self, observer: AuthObserver) {
        self.events.set(observer);
    }

    fn reopen_browser(&self) {
        self.events.reopen.notify_waiters();
    }

    async fn login(&self) -> Result<UserProfile, AuthError> {
        self.set(AuthState::LoggingIn);
        self.web_access.send_replace(WebAccess::Undecided);
        let mut unfinished = Unfinished(Some(self));
        let result = async {
            let token = self.tokens.obtain().await?;
            if let Err(e) = self.sessions.start(&token).await {
                if matches!(
                    e,
                    AuthError::InvalidCredentials | AuthError::PremiumRequired
                ) {
                    self.forget_rejected().await;
                }
                return Err(e);
            }
            // "premium" pokriva i Student/Family/Duo. Ako podatak ne stigne na vreme,
            // ne odbijamo prijavu: puštanje će samo javiti grešku ako nalog nije Premium.
            let premium = match self.sessions.account_type(Duration::from_secs(3)).await {
                Some(t) if t == "premium" => {
                    tracing::info!(account_type = %t, "Spotify playback account type received");
                    true
                }
                Some(t) => {
                    tracing::warn!(account_type = %t, "account is not Premium");
                    self.forget_rejected().await;
                    return Err(AuthError::PremiumRequired);
                }
                None => {
                    tracing::warn!(
                        "Spotify playback account type was not received within 3 seconds"
                    );
                    true
                }
            };
            // Second browser consent only on the first login with the own app.
            let playback_account = self.sessions.username().unwrap_or_default();
            let (use_web, name) = match &self.web_tokens {
                Some(web) => self.connect_web_api(web, &playback_account).await?,
                None => (false, None),
            };
            self.web_access.send_replace(if use_web {
                WebAccess::OwnApp
            } else {
                WebAccess::PlaybackToken
            });
            let name = match name {
                Some(name) => Some(name),
                None => self.sessions.display_name(Duration::from_secs(3)).await,
            };
            Ok(UserProfile {
                // Without a name of their own, Spotify gives the ID as the name.
                display_name: name.filter(|n| !n.is_empty() && *n != playback_account),
                id: UserId::new(playback_account),
                premium,
            })
        }
        .await;
        if let Ok(p) = &result {
            unfinished.0 = None;
            self.set(AuthState::LoggedIn(p.clone()));
        }
        result
    }

    async fn allow_following(&self) -> Result<(), AuthError> {
        let AuthState::LoggedIn(user) = self.state() else {
            return Err(AuthError::Expired);
        };
        let tokens = self.web_api_tokens().await?;
        let check = |token: OAuthToken| async move {
            same_account(probe(&token.access_token, tokens.proxy()).await, &user.id)
        };
        tokens.ask_again(check).await
    }

    async fn logout(&self) -> Result<(), AuthError> {
        self.sessions.shutdown();
        self.web_access.send_replace(WebAccess::Closed);
        self.set(AuthState::LoggedOut);
        self.forget().await
    }

    async fn access_token(&self) -> Result<AccessToken, AuthError> {
        let tokens = self.web_api_tokens().await?;
        tokens.valid().await.map(|t| to_access_token(&t))
    }
}

/// The account of a Web API token.
#[derive(Debug, PartialEq)]
struct Account {
    id: String,
    name: Option<String>,
}

fn account(body: &[u8]) -> Option<Account> {
    let body: serde_json::Value = serde_json::from_slice(body).ok()?;
    let text = |key: &str| Some(body.get(key)?.as_str()?.to_owned());
    Some(Account {
        id: text("id")?,
        name: text("display_name"),
    })
}

/// Whether a login just given in the browser is the signed-in user's. One that cannot
/// be checked is not taken: it would replace the saved login, maybe with a stranger's.
fn same_account(probed: Option<(u16, Option<Account>)>, user: &UserId) -> Result<(), AuthError> {
    match probed {
        Some((_, Some(account))) if account.id == user.as_str() => Ok(()),
        Some((_, Some(_))) => Err(AuthError::OtherAccount),
        Some((status, None)) => Err(AuthError::Other(format!("Spotify answered {status}"))),
        None => Err(AuthError::Network("no answer from Spotify".into())),
    }
}

/// HTTP status and, when available, the account from `GET /v1/me`.
async fn probe(access_token: &str, proxy: Option<&str>) -> Option<(u16, Option<Account>)> {
    let request = async {
        let get = http::client(proxy)?.get(PROBE_URL);
        get.bearer_auth(access_token)
            .timeout(Duration::from_secs(10))
            .send()
            .await
    };
    let resp = request.await;
    match resp {
        Ok(r) => {
            let status = r.status().as_u16();
            let account = if (200..300).contains(&status) {
                r.bytes().await.ok().and_then(|body| account(&body))
            } else {
                None
            };
            Some((status, account))
        }
        Err(e) => {
            tracing::warn!(error = %e, "Web API check failed, keeping the app");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_has_a_name_only_if_the_user_set_one() {
        let named = account(br#"{"id":"u1","display_name":"Ana"}"#).unwrap();
        assert_eq!((&*named.id, named.name.as_deref()), ("u1", Some("Ana")));
        let nameless = account(br#"{"id":"u1","display_name":null}"#).unwrap();
        assert_eq!(nameless.name, None);
        assert_eq!(account(b"{}"), None);
    }

    #[test]
    fn only_a_checked_login_of_the_same_user_is_taken() {
        let me = UserId::new("me");
        let of = |id: &str| {
            let (id, name) = (id.to_owned(), None);
            Some((200, Some(Account { id, name })))
        };
        assert_eq!(same_account(of("me"), &me), Ok(()));
        assert_eq!(same_account(of("you"), &me), Err(AuthError::OtherAccount));
        assert!(same_account(Some((429, None)), &me).is_err());
        assert!(same_account(None, &me).is_err());
    }

    /// Regression: the first request at startup went out with the shared playback
    /// token and its 429 held back everything after it.
    #[tokio::test]
    async fn web_api_waits_until_the_login_decides_the_token() {
        let access = watch::Sender::new(WebAccess::Undecided);
        let mut waiting = Box::pin(decided(&access));
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut waiting)
                .await
                .is_err()
        );
        access.send_replace(WebAccess::OwnApp);
        assert_eq!(waiting.await, Ok(WebAccess::OwnApp));

        access.send_replace(WebAccess::Closed);
        assert_eq!(decided(&access).await, Err(AuthError::InvalidCredentials));
    }
}
