//! Prijava korisnika.

use crate::{AuthError, UserProfile};
use std::future::Future;
use std::sync::Arc;
use std::time::SystemTime;

/// Kratkotrajni pristupni token za Web API.
#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken {
    pub value: String,
    pub expires_at: SystemTime,
}

impl AccessToken {
    pub fn is_expired(&self, now: SystemTime) -> bool {
        now >= self.expires_at
    }
}

impl std::fmt::Debug for AccessToken {
    // Token se nikad ne loguje.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessToken")
            .field("value", &"***")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthState {
    LoggedOut,
    LoggingIn,
    LoggedIn(UserProfile),
}

/// The login page waiting for the user in the browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserPrompt {
    /// Address of the page, for opening it by hand.
    pub url: String,
    /// The system could not open the browser; the login still waits for the page.
    pub open_failed: bool,
    /// Second consent of one login (own Web API app), so the user knows why the
    /// browser opened again.
    pub second_step: bool,
}

/// The user's own API key for the Web API: the Client ID of an app they created on
/// developer.spotify.com. It is not a secret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ApiKey {
    /// This provider needs none.
    #[default]
    NotNeeded,
    /// `had_shared`: until now the user went through the key Duckify came with.
    Missing {
        had_shared: bool,
    },
    /// There is one, but it does not work for this account.
    Refused {
        id: String,
        error: AuthError,
    },
    InUse(String),
}

impl ApiKey {
    /// Whether the Web API waits for a key.
    pub fn is_needed(&self) -> bool {
        matches!(self, Self::Missing { .. } | Self::Refused { .. })
    }

    pub fn id(&self) -> Option<&str> {
        match self {
            Self::NotNeeded | Self::Missing { .. } => None,
            Self::Refused { id, .. } | Self::InUse(id) => Some(id),
        }
    }

    /// The Client ID in what the user typed or pasted; `None` = that is something else.
    pub fn parse(text: &str) -> Option<String> {
        let id = text.trim();
        let valid = id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit());
        valid.then(|| id.to_ascii_lowercase())
    }
}

/// What happens outside a direct answer to `login` / `logout`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthEvent {
    /// The login waits for the user in the browser (sent again when it changes).
    Browser(BrowserPrompt),
    /// The browser part is done; the login goes on without the user.
    BrowserDone,
    /// The login works but could not be saved, so it ends with this run.
    NotSaved,
    /// Spotify rejected the login while it was in use.
    Expired,
}

pub type AuthObserver = Arc<dyn Fn(AuthEvent) + Send + Sync>;

/// What a login may not allow yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    /// Following artists. Logins saved before Duckify could do that do not have it.
    Following,
    /// Giving playlists pictures. No login asks for it, only the first new picture.
    Covers,
}

pub trait AuthProvider: Send + Sync {
    /// Trenutno stanje (bez mreže).
    fn state(&self) -> AuthState;

    /// Where to report [`AuthEvent`]s. Providers without a browser step may ignore it.
    fn observe(&self, _observer: AuthObserver) {}

    /// Opens the page of the login in progress again (does nothing without one).
    fn reopen_browser(&self) {}

    /// Prijava: prvo pokušava sačuvane kredencijale, pa interaktivni OAuth.
    /// Dropping the future cancels the login.
    fn login(&self) -> impl Future<Output = Result<UserProfile, AuthError>> + Send;

    /// Asks the signed-in user in the browser for one more permission. The login goes on
    /// without it until then. Reports [`AuthEvent::Browser`]. Dropping the future cancels
    /// it; the login stays either way.
    fn allow(&self, _: Permission) -> impl Future<Output = Result<(), AuthError>> + Send {
        std::future::ready(Ok(()))
    }

    /// The key of the Web API, as the last login or [`Self::use_api_key`] left it.
    fn api_key(&self) -> ApiKey {
        ApiKey::NotNeeded
    }

    /// Where the app behind the key has to send the browser back to.
    fn redirect_uri(&self) -> String {
        String::new()
    }

    /// Asks the signed-in user in the browser to let the app behind `id` in, and from
    /// then on uses it for the Web API. Reports [`AuthEvent::Browser`]. Until it
    /// succeeds the key in use stays; dropping the future cancels it.
    fn use_api_key(&self, _id: String) -> impl Future<Output = Result<(), AuthError>> + Send {
        std::future::ready(Ok(()))
    }

    /// Odjava i brisanje sačuvanih kredencijala.
    fn logout(&self) -> impl Future<Output = Result<(), AuthError>> + Send;

    /// Važeći token za Web API (osvežava ga ako je istekao).
    fn access_token(&self) -> impl Future<Output = Result<AccessToken, AuthError>> + Send;
}

/// Deljenje jednog provajdera između više adaptera (npr. Web API i aplikacija).
impl<T: AuthProvider> AuthProvider for Arc<T> {
    fn state(&self) -> AuthState {
        (**self).state()
    }

    fn observe(&self, observer: AuthObserver) {
        (**self).observe(observer)
    }

    fn reopen_browser(&self) {
        (**self).reopen_browser()
    }

    fn login(&self) -> impl Future<Output = Result<UserProfile, AuthError>> + Send {
        (**self).login()
    }

    fn allow(&self, permission: Permission) -> impl Future<Output = Result<(), AuthError>> + Send {
        (**self).allow(permission)
    }

    fn api_key(&self) -> ApiKey {
        (**self).api_key()
    }

    fn redirect_uri(&self) -> String {
        (**self).redirect_uri()
    }

    fn use_api_key(&self, id: String) -> impl Future<Output = Result<(), AuthError>> + Send {
        (**self).use_api_key(id)
    }

    fn logout(&self) -> impl Future<Output = Result<(), AuthError>> + Send {
        (**self).logout()
    }

    fn access_token(&self) -> impl Future<Output = Result<AccessToken, AuthError>> + Send {
        (**self).access_token()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_client_id_is_taken_for_a_key() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(ApiKey::parse(&format!(" {id}\n")).as_deref(), Some(id));
        assert_eq!(ApiKey::parse(&id.to_uppercase()).as_deref(), Some(id));
        for other in ["", "0123", &format!("{id}0"), &"g".repeat(32)] {
            assert_eq!(ApiKey::parse(other), None, "{other:?}");
        }
    }
}
