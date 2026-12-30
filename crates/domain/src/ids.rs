//! Newtype ID-jevi. Kompajler ne dozvoljava da se `PlaylistId` prosledi gde se
//! očekuje `TrackId`.
//!
//! Vrednost je "goli" base62 ID (npr. `4uLU6hMCjMI75M1A2tKUQC`), bez `spotify:track:`
//! prefiksa. Prevođenje u URI/URL rade adapteri.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! id_type {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(id: impl Into<String>) -> Self {
                Self(id.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn into_inner(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                Self::new(s)
            }
        }

        impl From<String> for $name {
            fn from(s: String) -> Self {
                Self(s)
            }
        }
    };
}

id_type!(
    /// ID pesme.
    TrackId
);
id_type!(
    /// ID albuma.
    AlbumId
);
id_type!(
    /// ID izvođača.
    ArtistId
);
id_type!(
    /// ID plejliste.
    PlaylistId
);
id_type!(
    /// ID korisnika.
    UserId
);

const EPISODE: &str = "spotify:episode:";
const SHOW: &str = "spotify:show:";

/// Podcast episodes play, queue and stand in playlists among songs, so their IDs are
/// `TrackId`s too, told apart by the whole URI (like local files).
impl TrackId {
    pub fn episode(id: &str) -> Self {
        Self(format!("{EPISODE}{id}"))
    }

    /// The bare ID, if this is an episode.
    pub fn episode_id(&self) -> Option<&str> {
        self.0.strip_prefix(EPISODE)
    }

    pub fn is_episode(&self) -> bool {
        self.episode_id().is_some()
    }
}

/// A podcast is to its episodes what an album is to its songs.
impl AlbumId {
    pub fn show(id: &str) -> Self {
        Self(format!("{SHOW}{id}"))
    }

    /// The bare ID, if this is a podcast.
    pub fn show_id(&self) -> Option<&str> {
        self.0.strip_prefix(SHOW)
    }

    pub fn is_show(&self) -> bool {
        self.show_id().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn episodes_and_shows_are_told_apart() {
        let episode = TrackId::episode("abc");
        assert_eq!(episode.as_str(), "spotify:episode:abc");
        assert_eq!(episode.episode_id(), Some("abc"));
        assert!(!TrackId::new("abc").is_episode());
        assert!(!TrackId::new("spotify:local:a:b:c:1").is_episode());
        assert_eq!(AlbumId::show("s").show_id(), Some("s"));
        assert!(!AlbumId::new("s").is_show());
    }

    #[test]
    fn display_and_eq() {
        let a = TrackId::new("abc");
        assert_eq!(a.to_string(), "abc");
        assert_eq!(a, TrackId::from("abc"));
        assert_eq!(a.as_str(), "abc");
    }
}
