//! The user's own API key: when it is asked for, and what the guide says.

use duckify_app::{ApiKeyState, KeyCheck};
use duckify_domain::ports::ApiKey;
use duckify_domain::AuthError;
use duckify_i18n::{t, tf};

/// Page where a key is created.
pub const DASHBOARD: &str = "https://developer.spotify.com/dashboard";

/// What the user did with the guide.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApiKeyPrompt {
    /// Opened by the user, also when there is a key already.
    opened: bool,
    /// "Not now": it does not come up by itself any more in this run.
    put_off: bool,
    /// What was typed is not a key.
    not_a_key: bool,
}

impl ApiKeyPrompt {
    pub fn open(&mut self) {
        *self = Self {
            opened: true,
            ..Self::default()
        };
    }

    pub fn close(&mut self) {
        *self = Self {
            put_off: true,
            ..Self::default()
        };
    }

    pub fn edited(&mut self) {
        self.not_a_key = false;
    }

    /// The key to be checked, if `text` is one.
    pub fn submit(&mut self, text: &str) -> Option<String> {
        let id = ApiKey::parse(text);
        self.not_a_key = id.is_none();
        // It stays open until the answer.
        self.opened = true;
        id
    }

    /// `quiet`: something else is going on, so it must not come up by itself.
    pub fn dialog(&self, s: &ApiKeyState, quiet: bool) -> Option<ApiKeyVm> {
        let key = s.key.as_ref().filter(|k| **k != ApiKey::NotNeeded)?;
        if let KeyCheck::Waiting(prompt) = &s.check {
            return Some(ApiKeyVm::Waiting(match prompt {
                None => KeyWaitVm {
                    trouble: false,
                    title: t("api_key.checking"),
                    text: t("api_key.checking_hint"),
                    url: None,
                },
                Some(p) if p.open_failed => KeyWaitVm {
                    trouble: true,
                    title: t("auth.no_browser"),
                    text: t("auth.no_browser_hint"),
                    url: Some(p.url.clone()),
                },
                Some(p) => KeyWaitVm {
                    trouble: false,
                    title: t("api_key.browser"),
                    text: t("api_key.browser_hint"),
                    url: Some(p.url.clone()),
                },
            }));
        }
        let due = self.opened || (key.is_needed() && !self.put_off && !quiet);
        let problem = match (&s.check, key) {
            _ if self.not_a_key => Some(t("api_key.not_a_key")),
            (KeyCheck::Failed(e), _) => Some(problem(e)),
            (_, ApiKey::Refused { error, .. }) => Some(problem(error)),
            _ => None,
        };
        due.then(|| {
            ApiKeyVm::Form(KeyFormVm {
                intro: t(match key {
                    ApiKey::Missing { had_shared: true } => "api_key.intro_update",
                    ApiKey::InUse(_) => "api_key.intro_change",
                    _ => "api_key.intro",
                }),
                redirect_uri: s.redirect_uri.clone(),
                problem,
                close: t(if key.is_needed() {
                    "api_key.later"
                } else {
                    "auth.cancel"
                }),
            })
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiKeyVm {
    Form(KeyFormVm),
    Waiting(KeyWaitVm),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyFormVm {
    pub intro: String,
    pub redirect_uri: String,
    pub problem: Option<String>,
    pub close: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyWaitVm {
    /// The browser did not open.
    pub trouble: bool,
    pub title: String,
    pub text: String,
    /// The page in the browser; `None` = there is nothing for the user to do.
    pub url: Option<String>,
}

fn problem(e: &AuthError) -> String {
    match e {
        AuthError::UnknownApiKey => t("api_key.unknown"),
        AuthError::ApiKeyRefused => t("api_key.refused"),
        AuthError::OtherAccount => t("api_key.other_account"),
        AuthError::Denied => t("api_key.denied"),
        AuthError::TimedOut => t("api_key.timed_out"),
        AuthError::Network(_) => t("auth.offline_hint"),
        AuthError::PortBusy(port) => tf("auth.port_busy_hint", &[("port", port)]),
        AuthError::InvalidCredentials => t("auth.rejected_hint"),
        e => tf("auth.failed_hint", &[("error", e)]),
    }
}

/// The key in Settings: enough of it to tell two apart. `None` = none is needed.
pub fn key_line(s: &ApiKeyState) -> Option<String> {
    Some(match s.key.as_ref()? {
        ApiKey::NotNeeded => return None,
        ApiKey::Missing { .. } => t("api_key.none"),
        ApiKey::Refused { .. } => t("api_key.broken"),
        ApiKey::InUse(id) => {
            let start: String = id.chars().take(6).collect();
            format!("{start}…")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::ports::BrowserPrompt;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    fn state(key: ApiKey, check: KeyCheck) -> ApiKeyState {
        ApiKeyState {
            key: Some(key),
            redirect_uri: "http://127.0.0.1:8898/login".into(),
            check,
        }
    }

    fn missing() -> ApiKey {
        ApiKey::Missing { had_shared: false }
    }

    fn form(p: &ApiKeyPrompt, s: &ApiKeyState) -> KeyFormVm {
        match p.dialog(s, false) {
            Some(ApiKeyVm::Form(f)) => f,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn asked_for_only_when_one_is_needed() {
        let p = ApiKeyPrompt::default();
        assert_eq!(p.dialog(&ApiKeyState::default(), false), None);
        for key in [ApiKey::NotNeeded, ApiKey::InUse(ID.into())] {
            assert_eq!(p.dialog(&state(key, KeyCheck::Idle), false), None);
        }
        let s = state(missing(), KeyCheck::Idle);
        assert_eq!(form(&p, &s).problem, None);
        assert_eq!(p.dialog(&s, true), None, "an update goes first");
    }

    #[test]
    fn put_off_until_the_user_opens_it() {
        let mut p = ApiKeyPrompt::default();
        let s = state(missing(), KeyCheck::Idle);
        p.close();
        assert_eq!(p.dialog(&s, false), None);
        p.open();
        assert!(p.dialog(&s, false).is_some());
        // Changing a key that works.
        assert!(p
            .dialog(&state(ApiKey::InUse(ID.into()), KeyCheck::Idle), false)
            .is_some());
    }

    #[test]
    fn something_else_than_a_key_is_not_sent() {
        let mut p = ApiKeyPrompt::default();
        let s = state(missing(), KeyCheck::Idle);
        assert_eq!(p.submit("https://developer.spotify.com"), None);
        assert!(form(&p, &s).problem.is_some());
        p.edited();
        assert_eq!(form(&p, &s).problem, None);
        assert_eq!(p.submit(ID).as_deref(), Some(ID));
    }

    #[test]
    fn every_failure_says_what_to_do() {
        let p = ApiKeyPrompt::default();
        let mut seen = std::collections::HashSet::new();
        for e in [
            AuthError::UnknownApiKey,
            AuthError::ApiKeyRefused,
            AuthError::OtherAccount,
            AuthError::Denied,
            AuthError::TimedOut,
            AuthError::PortBusy(8898),
            AuthError::Network("x".into()),
            AuthError::Other("x".into()),
        ] {
            let text = form(&p, &state(missing(), KeyCheck::Failed(e))).problem;
            let text = text.unwrap();
            assert!(!text.contains("api_key.") && !text.contains("auth."));
            assert!(seen.insert(text));
        }
    }

    #[test]
    fn waiting_shows_the_page_to_open() {
        let p = ApiKeyPrompt::default();
        let page = BrowserPrompt {
            url: "http://login".into(),
            open_failed: false,
            second_step: false,
        };
        let s = state(missing(), KeyCheck::Waiting(Some(page)));
        let Some(ApiKeyVm::Waiting(w)) = p.dialog(&s, true) else {
            panic!("not waiting");
        };
        assert_eq!(w.url.as_deref(), Some("http://login"));
    }
}
