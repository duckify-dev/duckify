//! `AuthProvider` nad librespot sesijom i OAuth tokenima.

use crate::config::LibrespotConfig;
use crate::events::Events;
use crate::http;
use crate::session::SessionManager;
use crate::token::{to_access_token, TokenManager, WEB_REFRESH_TOKEN_KEY};
use duckify_domain::ports::{
    AccessToken, ApiKey, AuthObserver, AuthProvider, AuthState, Permission, SecretStore,
};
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
    /// The user's own app; `None` = the Web API waits for an API key.
    web_tokens: Mutex<Option<Arc<TokenManager>>>,
    api_key: Mutex<ApiKey>,
    config: LibrespotConfig,
    secrets: Arc<dyn SecretStore>,
    /// Which tokens the Web API uses; requests wait until the login decides.
    web_access: watch::Sender<WebAccess>,
    state: Mutex<AuthState>,
    events: Arc<Events>,
}

/// Which login the Web API requests go through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WebAccess {
    /// The login has not decided yet.
    Undecided,
    OwnApp,
    /// No own app, or this account may not use it. The playback token is no way out:
    /// its client ID is shared by every librespot program and mostly answers 429.
    NeedsApiKey,
    /// Logged out, or the login failed.
    Closed,
}

/// Waits for the login under way to decide; `Closed` means there is no login.
async fn decided(access: &watch::Sender<WebAccess>) -> Result<(), AuthError> {
    let mut rx = access.subscribe();
    let access = rx
        .wait_for(|a| *a != WebAccess::Undecided)
        .await
        .map_or(WebAccess::Closed, |a| *a);
    match access {
        WebAccess::OwnApp => Ok(()),
        WebAccess::NeedsApiKey => Err(AuthError::NeedsApiKey),
        WebAccess::Closed | WebAccess::Undecided => Err(AuthError::InvalidCredentials),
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
        config: LibrespotConfig,
        secrets: Arc<dyn SecretStore>,
        events: Arc<Events>,
    ) -> Self {
        let id = config.web_api_client_id.clone();
        let web =
            id.map(|id| TokenManager::for_web_api(id, &config, secrets.clone(), events.clone()));
        Self {
            sessions,
            tokens,
            web_tokens: Mutex::new(web.map(Arc::new)),
            api_key: Mutex::default(),
            config,
            secrets,
            web_access: watch::Sender::new(WebAccess::Undecided),
            state: Mutex::new(AuthState::LoggedOut),
            events,
        }
    }

    fn web_tokens(&self) -> Option<Arc<TokenManager>> {
        let tokens = self.web_tokens.lock();
        tokens.unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn set_api_key(&self, key: ApiKey) {
        self.web_access.send_replace(match &key {
            ApiKey::InUse(_) => WebAccess::OwnApp,
            _ => WebAccess::NeedsApiKey,
        });
        *self.api_key.lock().unwrap_or_else(|p| p.into_inner()) = key;
    }

    /// Logs in to the user's own app and checks that this account may use it. Also gives
    /// the name of the account, if it was read. A key that does not work does not end
    /// the login: music plays without it.
    async fn connect_web_api(
        &self,
        account: &UserId,
    ) -> Result<(ApiKey, Option<String>), AuthError> {
        let Some(web) = self.web_tokens() else {
            tracing::info!("no API key of the user's own, the Web API waits for one");
            // Saved by versions that had a key for everybody.
            let had_shared = matches!(self.secrets.get(WEB_REFRESH_TOKEN_KEY), Ok(Some(_)));
            return Ok((ApiKey::Missing { had_shared }, None));
        };
        let refused = |error: AuthError| {
            tracing::warn!(%error, "the API key does not work");
            let id = web.client_id().to_owned();
            Ok((ApiKey::Refused { id, error }, None))
        };
        let token = match web.obtain().await {
            Ok(token) => token,
            // Playback works without the key, and the user can try again with it later.
            Err(
                e @ (AuthError::UnknownApiKey
                | AuthError::Denied
                | AuthError::TimedOut
                | AuthError::PortBusy(_)),
            ) => return refused(e),
            Err(e) => return Err(e),
        };
        let name = match probe(&token.access_token, web.proxy()).await {
            Some((403, _)) => return refused(AuthError::ApiKeyRefused),
            Some((_, Some(web))) if !account.as_str().is_empty() && web.id != account.as_str() => {
                return refused(AuthError::OtherAccount)
            }
            Some((status, account)) => {
                tracing::info!(status, "Web API app checked");
                account.and_then(|a| a.name)
            }
            None => None,
        };
        Ok((ApiKey::InUse(web.client_id().to_owned()), name))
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
        let web = match self.web_tokens() {
            Some(web) => web.clear().await,
            // Of the key Duckify came with once.
            None => self
                .secrets
                .delete(WEB_REFRESH_TOKEN_KEY)
                .map_err(|e| AuthError::Other(e.to_string())),
        };
        self.tokens.clear().await.and(web)
    }

    /// The login that Web API requests go through.
    async fn web_api_tokens(&self) -> Result<Arc<TokenManager>, AuthError> {
        decided(&self.web_access).await?;
        self.web_tokens().ok_or(AuthError::NeedsApiKey)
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
            let playback_account = UserId::new(self.sessions.username().unwrap_or_default());
            let (key, name) = self.connect_web_api(&playback_account).await?;
            self.set_api_key(key);
            let name = match name {
                Some(name) => Some(name),
                None => self.sessions.display_name(Duration::from_secs(3)).await,
            };
            Ok(UserProfile {
                // Without a name of their own, Spotify gives the ID as the name.
                display_name: name.filter(|n| !n.is_empty() && n != playback_account.as_str()),
                id: playback_account,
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

    async fn allow(&self, permission: Permission) -> Result<(), AuthError> {
        let AuthState::LoggedIn(user) = self.state() else {
            return Err(AuthError::Expired);
        };
        let tokens = self.web_api_tokens().await?;
        let proxy = tokens.proxy();
        let check = |token: OAuthToken| async move {
            same_account(probe(&token.access_token, proxy).await, &user.id)
        };
        tokens.ask_again(permission, check).await
    }

    fn api_key(&self) -> ApiKey {
        let key = self.api_key.lock();
        key.unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn redirect_uri(&self) -> String {
        self.config.redirect_uri()
    }

    async fn use_api_key(&self, id: String) -> Result<(), AuthError> {
        let AuthState::LoggedIn(user) = self.state() else {
            return Err(AuthError::Expired);
        };
        let web = TokenManager::for_web_api(
            id.clone(),
            &self.config,
            self.secrets.clone(),
            self.events.clone(),
        );
        let token = web.first().await?;
        match probe(&token.access_token, web.proxy()).await {
            Some((403, _)) => return Err(AuthError::ApiKeyRefused),
            answer => same_account(answer, &user.id)?,
        }
        web.take_over(self.web_tokens().as_deref(), token).await;
        *self.web_tokens.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(web));
        self.set_api_key(ApiKey::InUse(id));
        tracing::info!("the API key works and is in use");
        Ok(())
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
        assert_eq!(waiting.await, Ok(()));

        access.send_replace(WebAccess::NeedsApiKey);
        assert_eq!(decided(&access).await, Err(AuthError::NeedsApiKey));

        access.send_replace(WebAccess::Closed);
        assert_eq!(decided(&access).await, Err(AuthError::InvalidCredentials));
    }
}
