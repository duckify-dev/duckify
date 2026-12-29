use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// Kvalitet strima (kbps).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Bitrate {
    B96,
    B160,
    #[default]
    B320,
}

#[derive(Clone, Debug)]
pub struct LibrespotConfig {
    /// Client ID za prijavu sesije (puštanje); `None` = librespot-ov podrazumevani.
    pub client_id: Option<String>,
    /// Client ID of the user's own Spotify app, for the Web API (catalog); PKCE login has
    /// no secret. Spotify lets only the owner and up to five more accounts use one such
    /// app, so Duckify cannot come with one for everybody. The client ID behind the
    /// playback token is no way out: every librespot program shares it, and it mostly
    /// answers 429. `None` = the Web API waits for a key.
    pub web_api_client_id: Option<String>,
    /// Lokalni port na koji pregledač vraća OAuth kod.
    pub redirect_port: u16,
    pub bitrate: Bitrate,
    /// Folder za keš audio fajlova; `None` = bez keša.
    pub audio_cache: Option<PathBuf>,
    /// Gornja granica keša u bajtovima.
    pub audio_cache_limit: Option<u64>,
    /// HTTP proxy for everything here: login, session and audio. librespot can only use
    /// one that asks for no login (`http://host:port`). `None` = direct playback, and
    /// the system's proxy, if it has one, for the login.
    pub proxy: Option<String>,
    /// While `false`, a login that needs the browser ends as cancelled instead of
    /// opening it: nobody asked for Duckify yet.
    pub may_open_browser: Arc<AtomicBool>,
}

impl Default for LibrespotConfig {
    fn default() -> Self {
        Self {
            client_id: None,
            web_api_client_id: None,
            redirect_port: 8898,
            bitrate: Bitrate::B320,
            audio_cache: None,
            audio_cache_limit: Some(2 * 1024 * 1024 * 1024),
            proxy: None,
            may_open_browser: Arc::new(AtomicBool::new(true)),
        }
    }
}

impl LibrespotConfig {
    pub(crate) fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/login", self.redirect_port)
    }
}
