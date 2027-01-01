//! OAuth tokeni: interaktivna prijava, čuvanje refresh tokena u keyring-u, osvežavanje.

use crate::browser;
use crate::config::LibrespotConfig;
use crate::events::Events;
use duckify_domain::ports::{AccessToken, AuthEvent, Permission, SecretStore};
use duckify_domain::AuthError;
use librespot_oauth::OAuthToken;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Mutex;

/// Ključ pod kojim se refresh token sesije čuva u `SecretStore`.
pub(crate) const REFRESH_TOKEN_KEY: &str = "spotify-refresh-token";
/// Ključ za refresh token sopstvene Web API aplikacije.
/// The `-v2` suffix asks for one new login when scopes change (Connect control).
pub(crate) const WEB_REFRESH_TOKEN_KEY: &str = "spotify-webapi-refresh-token-v2";

/// Up to 0.11.1 stored instead of a refresh token, when the account could not use the
/// app Duckify came with.
const FORBIDDEN_MARK: &str = "forbidden";

/// Token se osvežava ovoliko pre isteka.
const REFRESH_MARGIN: Duration = Duration::from_secs(60);

/// Ovlašćenja potrebna za puštanje (librespot) i Web API (katalog, biblioteka).
const SCOPES: &[&str] = &[
    "streaming",
    "user-read-private",
    "user-read-email",
    "playlist-read-private",
    "playlist-read-collaborative",
    "playlist-modify-private",
    "playlist-modify-public",
    "user-library-read",
    "user-library-modify",
    // Logins saved before these were added go on without them; see `ask_again`.
    "user-follow-read",
    "user-follow-modify",
    "user-read-playback-state",
    "user-modify-playback-state",
    "user-read-recently-played",
    "user-top-read",
];

/// Asked for only when it is needed: see [`Permission::Covers`].
const COVERS_SCOPE: &str = "ugc-image-upload";

/// What to ask for to add `permission` to a login that has `granted`.
fn scopes_with(permission: Permission, granted: &[String]) -> Vec<&'static str> {
    let covers = permission == Permission::Covers || granted.iter().any(|s| s == COVERS_SCOPE);
    let extra = covers.then_some(COVERS_SCOPE);
    SCOPES.iter().copied().chain(extra).collect()
}

pub(crate) struct TokenManager {
    client_id: String,
    secret_key: &'static str,
    redirect_uri: String,
    secrets: Arc<dyn SecretStore>,
    current: Mutex<Option<OAuthToken>>,
    /// Only one refresh or login at a time. Spotify rotates refresh tokens, so two
    /// parallel refreshes with the same token can revoke the login.
    flight: Mutex<()>,
    port: u16,
    proxy: Option<String>,
    may_open_browser: Arc<AtomicBool>,
    events: Arc<Events>,
    /// "Login not saved" was already reported in this run.
    save_warned: AtomicBool,
    /// Grows with every `clear`: a refresh that was under way must not save its
    /// answer after a logout.
    cleared: AtomicU64,
    /// Another app took its place, and the saved login with it.
    retired: AtomicBool,
}

impl TokenManager {
    /// Tokeni za librespot sesiju (podrazumevani ili zadati client ID).
    pub(crate) fn for_session(
        config: &LibrespotConfig,
        secrets: Arc<dyn SecretStore>,
        events: Arc<Events>,
    ) -> Self {
        let client_id = config
            .client_id
            .clone()
            .unwrap_or_else(|| librespot_core::SessionConfig::default().client_id);
        Self::new(client_id, REFRESH_TOKEN_KEY, config, secrets, events)
    }

    /// Tokens of the user's own app, for the Web API.
    pub(crate) fn for_web_api(
        client_id: String,
        config: &LibrespotConfig,
        secrets: Arc<dyn SecretStore>,
        events: Arc<Events>,
    ) -> Self {
        Self::new(client_id, WEB_REFRESH_TOKEN_KEY, config, secrets, events)
    }

    fn new(
        client_id: String,
        secret_key: &'static str,
        config: &LibrespotConfig,
        secrets: Arc<dyn SecretStore>,
        events: Arc<Events>,
    ) -> Self {
        Self {
            client_id,
            secret_key,
            redirect_uri: config.redirect_uri(),
            secrets,
            current: Mutex::new(None),
            flight: Mutex::new(()),
            port: config.redirect_port,
            proxy: config.proxy.clone(),
            may_open_browser: config.may_open_browser.clone(),
            events,
            save_warned: AtomicBool::new(false),
            cleared: AtomicU64::new(0),
            retired: AtomicBool::new(false),
        }
    }

    pub(crate) fn client_id(&self) -> &str {
        &self.client_id
    }

    pub(crate) fn proxy(&self) -> Option<&str> {
        self.proxy.as_deref()
    }

    /// The current token, else the saved refresh token, else a browser login.
    ///
    /// The browser opens only when there is no saved login or Spotify rejected it.
    /// A network error is returned as is, so starting offline does not open the browser.
    pub(crate) async fn obtain(self: &Arc<Self>) -> Result<OAuthToken, AuthError> {
        let this = self.clone();
        match to_the_end(async move { this.saved().await }).await {
            Ok(Some(t)) => return Ok(t),
            Ok(None) => tracing::info!(key = self.secret_key, "no saved login"),
            Err(AuthError::InvalidCredentials) => {
                tracing::warn!(key = self.secret_key, "saved login was rejected")
            }
            Err(e) => {
                tracing::warn!(key = self.secret_key, error = %e, "saved login not refreshed");
                return Err(e);
            }
        }
        if !self.may_open_browser.load(Ordering::SeqCst) {
            tracing::info!("not opening the browser from the background");
            return Err(AuthError::Cancelled);
        }
        let _flight = self.flight.lock().await;
        let token = self.ask(self.is_web_api(), SCOPES).await?;
        self.store(token.clone()).await;
        Ok(token)
    }

    fn is_web_api(&self) -> bool {
        self.secret_key == WEB_REFRESH_TOKEN_KEY
    }

    /// The first login of a new app; nothing is saved yet.
    pub(crate) async fn first(&self) -> Result<OAuthToken, AuthError> {
        self.ask(false, SCOPES).await
    }

    /// Takes over from `old`, which may be refreshing its token right now.
    pub(crate) async fn take_over(&self, old: Option<&Self>, token: OAuthToken) {
        if let Some(old) = old {
            let _flight = old.flight.lock().await;
            old.retired.store(true, Ordering::SeqCst);
        }
        self.store(token).await;
    }

    async fn ask(&self, second_step: bool, scopes: &[&str]) -> Result<OAuthToken, AuthError> {
        // With a wrong key the browser would only show an error, and never come back.
        if self.is_web_api() {
            browser::check_app(&self.client_id, &self.redirect_uri, self.proxy()).await?;
        }
        let request = browser::Login {
            client_id: &self.client_id,
            port: self.port,
            redirect_uri: &self.redirect_uri,
            scopes,
            second_step,
            proxy: self.proxy(),
        };
        let token = browser::login(&request, &self.events).await?;
        tracing::info!(key = self.secret_key, "browser login done");
        Ok(token)
    }

    /// Asks in the browser for every scope once more, for a login without `permission`.
    /// What the user allowed before stays allowed. The login in use stays until `check` accepts the new one, and requests go
    /// on with it meanwhile.
    pub(crate) async fn ask_again<F>(
        &self,
        permission: Permission,
        check: impl FnOnce(OAuthToken) -> F,
    ) -> Result<(), AuthError>
    where
        F: Future<Output = Result<(), AuthError>>,
    {
        let cleared = self.cleared.load(Ordering::SeqCst);
        let current = self.current.lock().await.clone();
        let granted = current.map(|t| t.scopes).unwrap_or_default();
        let token = self.ask(false, &scopes_with(permission, &granted)).await?;
        check(token.clone()).await?;
        self.replace(token, cleared).await
    }

    /// Puts `token` in place of the login in use, unless that one ended (`cleared`).
    async fn replace(&self, token: OAuthToken, cleared: u64) -> Result<(), AuthError> {
        // A refresh under way would save its answer over the new login.
        let _flight = self.flight.lock().await;
        if cleared != self.cleared.load(Ordering::SeqCst) {
            return Err(AuthError::Cancelled);
        }
        self.store(token).await;
        Ok(())
    }

    /// The current token, or one for the saved login; `None` = there is no login.
    async fn saved(&self) -> Result<Option<OAuthToken>, AuthError> {
        let _flight = self.flight.lock().await;
        // Another caller may have refreshed it while this one waited.
        if let Some(t) = self.fresh().await {
            return Ok(Some(t));
        }
        self.restore().await
    }

    /// The token in memory, if it is not about to expire.
    async fn fresh(&self) -> Option<OAuthToken> {
        self.current
            .lock()
            .await
            .clone()
            .filter(|t| t.expires_at > Instant::now() + REFRESH_MARGIN)
    }

    async fn restore(&self) -> Result<Option<OAuthToken>, AuthError> {
        // An unreadable keyring must not lock the user out: log in again instead.
        let refresh = self.secrets.get(self.secret_key).unwrap_or_else(|e| {
            tracing::warn!(key = self.secret_key, error = %e, "saved login not readable");
            None
        });
        let Some(refresh) = refresh.filter(|r| r != FORBIDDEN_MARK) else {
            return Ok(None);
        };
        let token = self.refresh(&refresh).await?;
        Ok(Some(token))
    }

    async fn refresh(&self, refresh_token: &str) -> Result<OAuthToken, AuthError> {
        let cleared = self.cleared.load(Ordering::SeqCst);
        let request = browser::refresh(&self.client_id, refresh_token, SCOPES, self.proxy());
        let token = tokio::time::timeout(browser::REQUEST_TIMEOUT, request)
            .await
            .map_err(|_| AuthError::Network("no answer from Spotify".into()))??;
        if cleared != self.cleared.load(Ordering::SeqCst) {
            return Err(AuthError::Cancelled);
        }
        tracing::debug!(key = self.secret_key, "token refreshed");
        self.store(token.clone()).await;
        Ok(token)
    }

    /// A valid token; refreshes it if it is about to expire.
    pub(crate) async fn valid(self: &Arc<Self>) -> Result<OAuthToken, AuthError> {
        if let Some(t) = self.fresh().await {
            return Ok(t);
        }
        let this = self.clone();
        to_the_end(async move { this.renew().await }).await
    }

    async fn renew(&self) -> Result<OAuthToken, AuthError> {
        let _flight = self.flight.lock().await;
        // Another caller may have refreshed it while this one waited.
        if let Some(t) = self.fresh().await {
            return Ok(t);
        }
        let current = self.current.lock().await.clone();
        match current {
            Some(t) if !t.refresh_token.is_empty() => {
                let r = self.refresh(&t.refresh_token).await;
                if matches!(r, Err(AuthError::InvalidCredentials)) {
                    // Password changed or access removed on spotify.com: say it once.
                    *self.current.lock().await = None;
                    self.events.emit(AuthEvent::Expired);
                }
                r
            }
            _ => self.restore().await?.ok_or(AuthError::InvalidCredentials),
        }
    }

    async fn store(&self, mut token: OAuthToken) {
        // Ako Spotify pri osvežavanju ne vrati novi refresh token, zadrži stari.
        if token.refresh_token.is_empty() {
            if let Some(old) = self.current.lock().await.as_ref() {
                token.refresh_token = old.refresh_token.clone();
            }
        }
        if !token.refresh_token.is_empty() && !self.retired.load(Ordering::SeqCst) {
            if let Err(e) = self.secrets.set(self.secret_key, &token.refresh_token) {
                tracing::warn!(error = %e, "refresh token not saved; login will not survive a restart");
                if !self.save_warned.swap(true, Ordering::SeqCst) {
                    self.events.emit(AuthEvent::NotSaved);
                }
            }
        }
        *self.current.lock().await = Some(token);
    }

    pub(crate) async fn clear(&self) -> Result<(), AuthError> {
        self.cleared.fetch_add(1, Ordering::SeqCst);
        *self.current.lock().await = None;
        self.secrets
            .delete(self.secret_key)
            .map_err(|e| AuthError::Other(e.to_string()))
    }
}

/// Does the work even if the caller goes away meanwhile (another search typed, another
/// page opened). With a new refresh token the old one stops working, so an answer that
/// nobody saves would end the login.
async fn to_the_end<T: Send + 'static>(
    work: impl Future<Output = Result<T, AuthError>> + Send + 'static,
) -> Result<T, AuthError> {
    tokio::spawn(work)
        .await
        .unwrap_or_else(|e| Err(AuthError::Other(e.to_string())))
}

/// `OAuthToken` → domain `AccessToken`.
pub(crate) fn to_access_token(t: &OAuthToken) -> AccessToken {
    let left = t.expires_at.saturating_duration_since(Instant::now());
    AccessToken {
        value: t.access_token.clone(),
        expires_at: SystemTime::now() + left,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::StorageError;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Mem(std::sync::Mutex<HashMap<String, String>>);

    impl SecretStore for Mem {
        fn get(&self, key: &str) -> Result<Option<String>, StorageError> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn set(&self, key: &str, secret: &str) -> Result<(), StorageError> {
            self.0.lock().unwrap().insert(key.into(), secret.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> Result<(), StorageError> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    fn token(refresh: &str) -> OAuthToken {
        OAuthToken {
            access_token: "a".into(),
            refresh_token: refresh.into(),
            expires_at: Instant::now() + Duration::from_secs(3600),
            token_type: "Bearer".into(),
            scopes: vec![],
        }
    }

    /// Regresija: Web API tokeni su čitani i brisani pod ključem sesije.
    #[tokio::test]
    async fn session_and_web_tokens_use_their_own_keys() {
        let store: Arc<dyn SecretStore> = Arc::new(Mem::default());
        let cfg = LibrespotConfig::default();
        let session = TokenManager::for_session(&cfg, store.clone(), Arc::default());
        let web = TokenManager::for_web_api("id".into(), &cfg, store.clone(), Arc::default());
        session.store(token("s")).await;
        web.store(token("w")).await;
        assert_eq!(store.get(REFRESH_TOKEN_KEY).unwrap().as_deref(), Some("s"));
        assert_eq!(
            store.get(WEB_REFRESH_TOKEN_KEY).unwrap().as_deref(),
            Some("w")
        );
        assert_eq!(store.get(web.secret_key).unwrap().as_deref(), Some("w"));
        web.clear().await.unwrap();
        assert_eq!(store.get(REFRESH_TOKEN_KEY).unwrap().as_deref(), Some("s"));
        assert_eq!(store.get(WEB_REFRESH_TOKEN_KEY).unwrap(), None);
    }

    fn web(store: &Arc<dyn SecretStore>) -> TokenManager {
        let config = LibrespotConfig::default();
        TokenManager::for_web_api("id".into(), &config, store.clone(), Arc::default())
    }

    #[tokio::test]
    async fn forbidden_mark_is_not_a_refresh_token() {
        let store: Arc<dyn SecretStore> = Arc::new(Mem::default());
        store.set(WEB_REFRESH_TOKEN_KEY, FORBIDDEN_MARK).unwrap();
        assert!(web(&store).restore().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn the_old_key_does_not_save_over_the_new_one() {
        let store: Arc<dyn SecretStore> = Arc::new(Mem::default());
        let (old, new) = (web(&store), web(&store));
        old.store(token("old")).await;
        new.take_over(Some(&old), token("new")).await;
        old.store(token("late")).await;
        let saved = store.get(WEB_REFRESH_TOKEN_KEY).unwrap();
        assert_eq!(saved.as_deref(), Some("new"));
    }

    #[tokio::test]
    async fn empty_refresh_token_keeps_old_one() {
        let store: Arc<dyn SecretStore> = Arc::new(Mem::default());
        let m =
            TokenManager::for_session(&LibrespotConfig::default(), store.clone(), Arc::default());
        m.store(token("old")).await;
        m.store(token("")).await;
        assert_eq!(
            m.current.lock().await.as_ref().unwrap().refresh_token,
            "old"
        );
        assert_eq!(
            store.get(REFRESH_TOKEN_KEY).unwrap().as_deref(),
            Some("old")
        );
    }

    #[test]
    fn covers_are_asked_for_only_when_needed_and_then_kept() {
        use Permission::{Covers, Following};
        let has = |p, granted: &[String]| scopes_with(p, granted).contains(&COVERS_SCOPE);
        assert!(!has(Following, &[]));
        assert!(has(Covers, &[]));
        assert!(has(Following, &[COVERS_SCOPE.into()]));
        assert_eq!(scopes_with(Following, &[]), SCOPES);
    }

    #[tokio::test]
    async fn a_login_with_more_scopes_replaces_the_saved_one_unless_logged_out() {
        let store: Arc<dyn SecretStore> = Arc::new(Mem::default());
        let m =
            TokenManager::for_session(&LibrespotConfig::default(), store.clone(), Arc::default());
        let saved = || store.get(REFRESH_TOKEN_KEY).unwrap();
        m.store(token("old")).await;
        let before = m.cleared.load(Ordering::SeqCst);
        m.replace(token("new"), before).await.unwrap();
        assert_eq!(saved().as_deref(), Some("new"));
        m.clear().await.unwrap();
        let late = m.replace(token("late"), before).await;
        assert_eq!(late, Err(AuthError::Cancelled));
        assert_eq!(saved(), None);
    }

    /// A keyring that takes nothing.
    struct Broken;

    impl SecretStore for Broken {
        fn get(&self, _: &str) -> Result<Option<String>, StorageError> {
            Ok(None)
        }
        fn set(&self, _: &str, _: &str) -> Result<(), StorageError> {
            Err(StorageError::SecretsUnavailable("locked".into()))
        }
        fn delete(&self, _: &str) -> Result<(), StorageError> {
            Err(StorageError::SecretsUnavailable("locked".into()))
        }
    }

    #[tokio::test]
    async fn unsaved_login_works_and_is_reported_once() {
        let events = Arc::new(Events::default());
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = log.clone();
        events.set(Arc::new(move |e| sink.lock().unwrap().push(e)));
        let m = TokenManager::for_session(&LibrespotConfig::default(), Arc::new(Broken), events);
        let m = Arc::new(m);
        m.store(token("a")).await;
        m.store(token("b")).await;
        assert_eq!(*log.lock().unwrap(), [AuthEvent::NotSaved]);
        assert!(m.valid().await.is_ok());
        assert!(m.clear().await.is_err());
    }

    #[tokio::test]
    async fn login_from_the_background_does_not_open_the_browser() {
        let config = LibrespotConfig::default();
        config.may_open_browser.store(false, Ordering::SeqCst);
        let m = TokenManager::for_session(&config, Arc::new(Mem::default()), Arc::default());
        let end = Arc::new(m).obtain().await;
        assert!(matches!(end, Err(AuthError::Cancelled)));
    }

    /// Regression: a search typed over while the token was being refreshed dropped the
    /// answer, and with it the only refresh token that still worked.
    #[tokio::test]
    async fn refresh_goes_on_after_its_caller_is_gone() {
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = LibrespotConfig {
            proxy: Some(format!("http://{}", proxy.local_addr().unwrap())),
            ..LibrespotConfig::default()
        };
        let store = Mem::default();
        store.set(REFRESH_TOKEN_KEY, "saved").unwrap();
        let m = TokenManager::for_session(&config, Arc::new(store), Arc::default());
        let m = Arc::new(m);

        let mut asked = Box::pin(m.valid());
        let request = tokio::select! {
            r = proxy.accept() => r.unwrap().0,
            _ = &mut asked => panic!("answered before Spotify did"),
        };
        drop(asked);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(m.flight.try_lock().is_err(), "the refresh was dropped");
        // It ends with the answer, here a broken connection.
        drop(request);
        let ended = tokio::time::timeout(Duration::from_secs(5), m.flight.lock()).await;
        assert!(ended.is_ok());
    }
}
