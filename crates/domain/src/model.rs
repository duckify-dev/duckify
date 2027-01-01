//! Modeli kataloga. Ne znaju kako izgleda spoljni JSON; mapiranje radi adapter.

use crate::ids::{AlbumId, ArtistId, PlaylistId, TrackId, UserId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;

/// Slika (omot, avatar).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image {
    pub url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Bira sliku najbližu traženoj širini (veću ili jednaku ako postoji).
pub fn best_image(images: &[Image], min_width: u32) -> Option<&Image> {
    images
        .iter()
        .filter(|i| i.width.unwrap_or(0) >= min_width)
        .min_by_key(|i| i.width.unwrap_or(u32::MAX))
        .or_else(|| images.iter().max_by_key(|i| i.width.unwrap_or(0)))
}

/// Kratka referenca na izvođača (unutar pesme/albuma).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistRef {
    pub id: ArtistId,
    pub name: String,
}

impl ArtistRef {
    /// Artists of files on the computer have no ID, only a name.
    fn is_same(&self, other: &Self) -> bool {
        self.id == other.id && (!self.id.as_str().is_empty() || self.name == other.name)
    }
}

/// Kratka referenca na album (unutar pesme).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumRef {
    pub id: AlbumId,
    pub name: String,
    pub images: Vec<Image>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub name: String,
    pub artists: Vec<ArtistRef>,
    pub album: Option<AlbumRef>,
    pub duration: Duration,
    pub disc_number: u32,
    pub track_number: u32,
    pub explicit: bool,
    pub playable: bool,
    /// When it was added to the list it was read from, as the service returns it:
    /// "2026-12-01T19:00:00Z". Such times sort as text. For an episode in the list of its
    /// podcast: when it came out, as a date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
}

impl Track {
    /// Imena izvođača spojena zarezom ("A, B").
    pub fn artist_names(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The same recording on another release (single, album, remaster), which has its
    /// own ID. Live versions and remixes have another title or length.
    pub fn same_song(&self, other: &Track) -> bool {
        let (a, b) = (self.duration, other.duration);
        self.id == other.id
            || (a.max(b) - a.min(b) <= SAME_SONG_LENGTH_DIFF
                && plain_title(&self.name) == plain_title(&other.name)
                && self
                    .artists
                    .iter()
                    .any(|a| other.artists.iter().any(|b| a.is_same(b))))
    }
}

/// The songs that stand in the list more than once: for each its places, from the top.
/// Besides copies these are other releases of it ([`Track::same_song`]), which only
/// may be the same; the IDs tell them apart.
pub fn duplicates(tracks: &[Track]) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut by_id: HashMap<&TrackId, usize> = HashMap::new();
    let mut by_title: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, t) in tracks.iter().enumerate() {
        if let Some(&g) = by_id.get(&t.id) {
            groups[g].push(i);
            continue;
        }
        let titled = by_title.entry(plain_title(&t.name)).or_default();
        let same = titled.iter().find(|&&g| tracks[groups[g][0]].same_song(t));
        let g = same.copied().unwrap_or(groups.len());
        if g == groups.len() {
            groups.push(Vec::new());
            titled.push(g);
        }
        groups[g].push(i);
        by_id.insert(&t.id, g);
    }
    groups.retain(|g| g.len() > 1);
    groups
}

/// How much the length of one recording differs between releases.
const SAME_SONG_LENGTH_DIFF: Duration = Duration::from_secs(10);

/// Lowercase title without the remaster note ("X - 2011 Remaster", "X (Remastered)").
fn plain_title(name: &str) -> String {
    let name = name.trim().to_lowercase();
    let note = [" - ", " (", " ["]
        .iter()
        .filter_map(|sep| name.rfind(sep))
        .max()
        .filter(|&at| name[at..].contains("remaster"));
    match note {
        Some(at) => name[..at].trim_end().to_owned(),
        None => name,
    }
}

/// Some of an artist's songs. The service may skip over songs of others, so `items`
/// can be fewer than asked for, or none, while there are still more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtistSongs {
    pub items: Vec<Track>,
    /// Where to continue (`None` = no more).
    pub next: Option<PageReq>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlbumKind {
    Album,
    Single,
    Compilation,
    /// A podcast. Its tracks are episodes, the newest first, and its artist is the
    /// publisher, who has no page (empty ID).
    Show,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Album {
    pub id: AlbumId,
    pub name: String,
    pub kind: AlbumKind,
    pub artists: Vec<ArtistRef>,
    pub images: Vec<Image>,
    /// Kako ga vraća servis: "2021", "2021-03" ili "2021-03-14".
    pub release_date: Option<String>,
    pub total_tracks: u32,
}

/// An album with the first page of its tracks: the service sends both at once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumDetails {
    pub album: Album,
    pub tracks: Page<Track>,
}

impl Album {
    /// The short reference that the album's tracks carry.
    pub fn to_ref(&self) -> AlbumRef {
        AlbumRef {
            id: self.id.clone(),
            name: self.name.clone(),
            images: self.images.clone(),
        }
    }

    /// Year of release, if known.
    pub fn year(&self) -> Option<&str> {
        self.release_date.as_deref().and_then(|d| d.get(..4))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artist {
    pub id: ArtistId,
    pub name: String,
    pub images: Vec<Image>,
    pub genres: Vec<String>,
}

/// About an artist. Either part can be missing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistProfile {
    /// Plain text, in paragraphs.
    pub biography: Option<String>,
    /// Artists with the same listeners, the closest first.
    pub similar: Vec<Artist>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserRef {
    pub id: UserId,
    pub display_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playlist {
    pub id: PlaylistId,
    pub name: String,
    pub description: Option<String>,
    pub owner: UserRef,
    pub images: Vec<Image>,
    pub total_tracks: u32,
    pub collaborative: bool,
    /// Anyone with the link can open it. `None` = not known.
    #[serde(default)]
    pub public: Option<bool>,
    /// Verzija plejliste na servisu (za optimistične izmene).
    pub snapshot_id: Option<String>,
}

/// The owner of the playlists that Spotify makes.
const SPOTIFY: &str = "spotify";

impl Playlist {
    pub fn by_spotify(&self) -> bool {
        self.owner.id.as_str() == SPOTIFY
    }

    /// Only its owner and the people they invited can open it. Spotify's own mixes do not
    /// count: nobody chose that for them.
    pub fn is_private(&self) -> bool {
        self.public == Some(false) && !self.by_spotify()
    }

    pub fn change(&mut self, details: &PlaylistDetails) {
        if let Some(name) = &details.name {
            self.name.clone_from(name);
        }
        if let Some(text) = &details.description {
            self.description = Some(text.clone()).filter(|d| !d.is_empty());
        }
        self.public = details.public.or(self.public);
    }

    /// Everything its owner may change, as it is now.
    pub fn details(&self) -> PlaylistDetails {
        PlaylistDetails {
            name: Some(self.name.clone()),
            description: Some(self.description.clone().unwrap_or_default()),
            public: self.public,
        }
    }
}

/// What the owner of a playlist changes about it; `None` stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaylistDetails {
    pub name: Option<String>,
    /// Empty = without one.
    pub description: Option<String>,
    pub public: Option<bool>,
}

/// A Spotify Connect device on the user's account (phone, watch, speaker...).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectDevice {
    /// `None` when Spotify sends the device without an ID: it is shown, but playback
    /// cannot be moved there.
    pub id: Option<String>,
    pub name: String,
    /// Spotify's device type, e.g. `Smartphone`, `Computer`, `Speaker`, `Watch`.
    pub kind: String,
    /// Playing (or paused) on this device right now.
    pub active: bool,
    /// Cannot be controlled through the Web API.
    pub restricted: bool,
    /// Gain, 0.0 ..= 1.0; `None` = not known.
    pub volume: Option<f32>,
    /// Duckify itself, listed because its player is a Connect device too.
    pub own: bool,
}

impl ConnectDevice {
    /// The ID to play on, if this device takes commands.
    pub fn target(&self) -> Option<&str> {
        self.id.as_deref().filter(|_| !self.restricted)
    }
}

/// Profil prijavljenog korisnika.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfile {
    pub id: UserId,
    pub display_name: Option<String>,
    pub premium: bool,
}

/// Zahtev za stranicu rezultata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PageReq {
    pub offset: u32,
    pub limit: u32,
}

impl PageReq {
    pub const fn new(offset: u32, limit: u32) -> Self {
        Self { offset, limit }
    }

    pub const fn first(limit: u32) -> Self {
        Self { offset: 0, limit }
    }
}

impl Default for PageReq {
    fn default() -> Self {
        Self::first(50)
    }
}

/// Stranica rezultata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub offset: u32,
    pub limit: u32,
    /// Ukupan broj stavki na servisu.
    pub total: u32,
}

impl<T> Page<T> {
    pub fn empty() -> Self {
        Self {
            items: Vec::new(),
            offset: 0,
            limit: 0,
            total: 0,
        }
    }

    /// Zahtev za sledeću stranicu, ako postoji.
    pub fn next(&self) -> Option<PageReq> {
        let next = self.offset + self.items.len() as u32;
        (next < self.total && !self.items.is_empty()).then(|| PageReq::new(next, self.limit))
    }

    pub fn map<U>(self, f: impl FnMut(T) -> U) -> Page<U> {
        Page {
            items: self.items.into_iter().map(f).collect(),
            offset: self.offset,
            limit: self.limit,
            total: self.total,
        }
    }
}

/// Koje vrste rezultata pretraga vraća.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SearchKinds {
    pub tracks: bool,
    pub albums: bool,
    pub artists: bool,
    pub playlists: bool,
    pub shows: bool,
}

impl SearchKinds {
    pub const ALL: Self = Self {
        tracks: true,
        albums: true,
        artists: true,
        playlists: true,
        shows: true,
    };
    pub const TRACKS: Self = Self {
        tracks: true,
        albums: false,
        artists: false,
        playlists: false,
        shows: false,
    };
}

impl Default for SearchKinds {
    fn default() -> Self {
        Self::ALL
    }
}

/// Rezultati pretrage; nepoželjne vrste su prazne stranice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResults {
    pub tracks: Page<Track>,
    pub albums: Page<Album>,
    pub artists: Page<Artist>,
    pub playlists: Page<Playlist>,
    pub shows: Page<Album>,
}

impl Default for SearchResults {
    fn default() -> Self {
        Self {
            tracks: Page::empty(),
            albums: Page::empty(),
            artists: Page::empty(),
            playlists: Page::empty(),
            shows: Page::empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_playlist_known_to_be_private_is_private() {
        let mut p = crate::testing::fake_playlist("p", "P");
        for (public, private) in [(Some(false), true), (Some(true), false), (None, false)] {
            p.public = public;
            assert_eq!(p.is_private(), private);
        }
        p.public = Some(false);
        p.owner.id = UserId::new("spotify");
        assert!(!p.is_private());
    }

    #[test]
    fn same_song_on_another_release() {
        let song = |id: &str, name: &str, artist: &str, secs| {
            let mut t = crate::testing::fake_track(id, name, artist, id);
            t.duration = Duration::from_secs(secs);
            t
        };
        let original = song("1", "One More Time", "a", 320);
        for same in [
            song("2", "One more time", "a", 321),
            song("3", "One More Time - 2011 Remaster", "a", 325),
            song("4", "One More Time (Remastered)", "a", 320),
        ] {
            assert!(original.same_song(&same), "{}", same.name);
        }
        for other in [
            song("5", "One More Time - Live", "a", 320),
            song("6", "One More Time", "a", 480),
            song("7", "One More Time", "b", 320),
        ] {
            assert!(!original.same_song(&other), "{}", other.name);
        }
    }

    #[test]
    fn duplicates_are_copies_and_other_releases() {
        let song =
            |id: &str, name: &str, artist: &str| crate::testing::fake_track(id, name, artist, "al");
        let list = [
            song("1", "Song", "a"),
            song("2", "Other", "a"),
            song("3", "Song - 2011 Remaster", "a"),
            song("1", "Song", "a"),
            song("4", "Song", "b"),
            song("2", "Other", "a"),
            song("5", "Alone", "a"),
        ];
        assert_eq!(duplicates(&list), [vec![0, 2, 3], vec![1, 5]]);
        assert!(duplicates(&list[4..]).is_empty());
    }

    #[test]
    fn files_of_other_artists_are_other_songs() {
        let file = |id: &str, artist: &str| {
            let mut t = crate::testing::fake_track(id, "Intro", artist, "al");
            t.artists[0].id = ArtistId::new("");
            t
        };
        assert!(!file("1", "a").same_song(&file("2", "b")));
        assert!(file("1", "a").same_song(&file("2", "a")));
    }

    #[test]
    fn page_next() {
        let p = Page {
            items: vec![1, 2],
            offset: 0,
            limit: 2,
            total: 5,
        };
        assert_eq!(p.next(), Some(PageReq::new(2, 2)));
        let p = Page {
            items: vec![5],
            offset: 4,
            limit: 2,
            total: 5,
        };
        assert_eq!(p.next(), None);
    }

    #[test]
    fn best_image_picks_smallest_large_enough() {
        let img = |w| Image {
            url: format!("{w}"),
            width: Some(w),
            height: Some(w),
        };
        let imgs = vec![img(640), img(300), img(64)];
        assert_eq!(best_image(&imgs, 200).unwrap().width, Some(300));
        assert_eq!(best_image(&imgs, 1000).unwrap().width, Some(640));
    }
}
