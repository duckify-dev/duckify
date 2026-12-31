//! Navigacija između ekrana sa istorijom (nazad / napred).

use duckify_domain::{AlbumId, ArtistId, PlaylistId};

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Route {
    #[default]
    Home,
    Saved,
    Playlist(PlaylistId),
    Album(AlbumId),
    Artist(ArtistId),
    Search,
    Settings,
    /// Equalizer settings, nested under the Settings screen.
    SettingsEqualizer,
    /// Crossfade settings, nested under the Settings screen.
    SettingsCrossfade,
    /// Proxy settings, nested under the Settings screen.
    SettingsProxy,
    /// Sections of Home, nested under the Settings screen.
    SettingsHome,
    /// Keyboard shortcuts, nested under the Settings screen.
    SettingsShortcuts,
    /// Everything in the library (Liked Songs, folders, playlists).
    Library,
    /// Lyrics of the playing song, filling the main view.
    Lyrics,
}

impl Route {
    /// Settings or one of the screens under it.
    pub fn is_settings(&self) -> bool {
        match self {
            Self::Settings
            | Self::SettingsEqualizer
            | Self::SettingsCrossfade
            | Self::SettingsProxy
            | Self::SettingsHome
            | Self::SettingsShortcuts => true,
            Self::Home
            | Self::Saved
            | Self::Playlist(_)
            | Self::Album(_)
            | Self::Artist(_)
            | Self::Search
            | Self::Library
            | Self::Lyrics => false,
        }
    }
}

/// Istorija ekrana kao u pregledaču.
#[derive(Clone, Debug, Default)]
pub struct History {
    back: Vec<Route>,
    forward: Vec<Route>,
    current: Route,
}

impl History {
    pub fn current(&self) -> &Route {
        &self.current
    }

    /// Ide na novi ekran. Vraća `false` ako smo već tu.
    pub fn push(&mut self, route: Route) -> bool {
        if route == self.current {
            return false;
        }
        let prev = std::mem::replace(&mut self.current, route);
        self.back.push(prev);
        self.forward.clear();
        true
    }

    /// Goes to a screen in place of the current one, which "back" then skips.
    pub fn replace(&mut self, route: Route) {
        if self.back.last() == Some(&route) {
            self.back.pop();
        }
        self.current = route;
        self.forward.clear();
    }

    pub fn back(&mut self) -> bool {
        match self.back.pop() {
            Some(r) => {
                let cur = std::mem::replace(&mut self.current, r);
                self.forward.push(cur);
                true
            }
            None => false,
        }
    }

    pub fn forward(&mut self) -> bool {
        match self.forward.pop() {
            Some(r) => {
                let cur = std::mem::replace(&mut self.current, r);
                self.back.push(cur);
                true
            }
            None => false,
        }
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_and_forward() {
        let mut h = History::default();
        assert!(h.push(Route::Saved));
        assert!(!h.push(Route::Saved));
        assert!(h.push(Route::Search));
        assert!(h.back());
        assert_eq!(h.current(), &Route::Saved);
        assert!(h.can_forward());
        assert!(h.forward());
        assert_eq!(h.current(), &Route::Search);
        h.back();
        h.push(Route::Settings);
        assert!(!h.can_forward(), "novi ekran briše 'napred'");
        assert!(h.back() && h.back());
        assert_eq!(h.current(), &Route::Home);
        assert!(!h.back());
    }

    #[test]
    fn a_replaced_screen_is_skipped_by_back() {
        let mut h = History::default();
        h.push(Route::Saved);
        h.push(Route::Search);
        h.replace(Route::Album("al1".into()));
        assert_eq!(h.current(), &Route::Album("al1".into()));
        assert!(h.back());
        assert_eq!(h.current(), &Route::Saved);
        h.push(Route::Search);
        h.replace(Route::Saved);
        h.back();
        assert_eq!(h.current(), &Route::Home);
    }

    #[test]
    fn equalizer_subscreen_participates_in_global_history() {
        let mut h = History::default();
        assert!(h.push(Route::Settings));
        assert!(h.push(Route::SettingsEqualizer));
        assert!(h.back());
        assert_eq!(h.current(), &Route::Settings);
        assert!(h.forward());
        assert_eq!(h.current(), &Route::SettingsEqualizer);
    }
}
