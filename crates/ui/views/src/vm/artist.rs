//! Artist page: name and picture, best known songs, albums, singles, similar artists
//! and the biography.

use super::{image_url, track_row, Route, COVER_LARGE, COVER_MEDIUM};
use duckify_app::{AppState, Loadable, Releases};
use duckify_components::TrackRowData;
use duckify_domain::{
    Album, AlbumId, AlbumKind, Artist, ArtistId, Playlist, PlaylistId, Track, TrackId,
};
use std::collections::HashSet;
use std::sync::Arc;

/// An artist as a card on Home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtistCard {
    pub id: ArtistId,
    pub name: String,
    pub image_url: Option<String>,
}

impl From<&Artist> for ArtistCard {
    fn from(a: &Artist) -> Self {
        Self {
            id: a.id.clone(),
            name: a.name.clone(),
            image_url: image_url(&a.images, COVER_MEDIUM),
        }
    }
}

/// A playlist Spotify makes for the user, as a card on Home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixCard {
    pub id: PlaylistId,
    pub name: String,
    /// Known to be private.
    pub private: bool,
    /// Who is in it, in Spotify's words.
    pub subtitle: String,
    pub cover_url: Option<String>,
}

impl From<&Playlist> for MixCard {
    fn from(p: &Playlist) -> Self {
        let description = p.description.clone().filter(|d| !d.is_empty());
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            private: p.is_private(),
            subtitle: description.unwrap_or_else(|| duckify_i18n::t("sidebar.kind_playlist")),
            cover_url: image_url(&p.images, COVER_MEDIUM),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumCard {
    pub id: AlbumId,
    pub name: String,
    /// "2001 · Album".
    pub subtitle: String,
    pub cover_url: Option<String>,
}

impl From<&Album> for AlbumCard {
    fn from(a: &Album) -> Self {
        let kind = album_kind(a.kind);
        Self {
            id: a.id.clone(),
            name: a.name.clone(),
            subtitle: match a.year() {
                Some(year) => format!("{year} · {kind}"),
                None => kind,
            },
            cover_url: image_url(&a.images, COVER_MEDIUM),
        }
    }
}

/// "Album", "Single" or "Compilation" (translated).
pub(super) fn album_kind(kind: AlbumKind) -> String {
    duckify_i18n::t(match kind {
        AlbumKind::Album => "list.kind_album",
        AlbumKind::Single => "list.kind_single",
        AlbumKind::Compilation => "list.kind_compilation",
        AlbumKind::Show => "list.kind_podcast",
    })
}

/// How much of a biography shows at first, in characters, and how much more it has to
/// have to be shortened at all.
const SHORT_BIOGRAPHY: usize = 420;
const WORTH_HIDING: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Biography {
    pub text: String,
    /// The start of a long one.
    pub short: Option<String>,
}

impl Biography {
    fn new(text: &str) -> Self {
        let long = text.chars().nth(SHORT_BIOGRAPHY + WORTH_HIDING).is_some();
        let end = text.char_indices().nth(SHORT_BIOGRAPHY).map(|(i, _)| i);
        let short = end.filter(|_| long).map(|end| {
            let start = &text[..end];
            // Not in the middle of a word.
            let start = start
                .rfind(char::is_whitespace)
                .map_or(start, |i| &start[..i]);
            let start = start.trim_end_matches(|c: char| !c.is_alphanumeric());
            format!("{start}…")
        });
        Self {
            text: text.to_owned(),
            short,
        }
    }
}

/// A part of the page that loads by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartStatus {
    Loading,
    Ready,
    Failed,
}

impl PartStatus {
    pub(super) fn of<T>(l: &Loadable<T>) -> Self {
        match l {
            Loadable::NotLoaded | Loadable::Loading => Self::Loading,
            Loadable::Loaded(_) => Self::Ready,
            Loadable::Failed(_) => Self::Failed,
        }
    }
}

/// The artist's albums, or their singles.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleasesVm {
    pub status: PartStatus,
    pub cards: Vec<AlbumCard>,
    /// Those on the server, also the ones not loaded yet.
    pub total: u32,
    pub more: bool,
    pub loading_more: bool,
}

impl ReleasesVm {
    /// `None` while the page is not there yet.
    fn of(r: Option<&Releases>) -> Self {
        let list = r.and_then(|r| r.list.loaded());
        Self {
            status: r.map_or(PartStatus::Loading, |r| PartStatus::of(&r.list)),
            cards: list
                .map(|all| all.iter().map(AlbumCard::from).collect())
                .unwrap_or_default(),
            total: r.map_or(0, |r| r.total),
            more: r.is_some_and(|r| r.more.is_some()),
            loading_more: r.is_some_and(|r| r.loading_more),
        }
    }

    /// An artist can have none: no empty section then.
    pub fn is_empty(&self) -> bool {
        self.status == PartStatus::Ready && self.cards.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArtistVm {
    pub id: ArtistId,
    /// Empty until known.
    pub name: String,
    pub image_url: Option<String>,
    /// `None` until the artist is known.
    pub followed: Option<bool>,
    pub songs: PartStatus,
    pub rows: Vec<TrackRowData>,
    pub tracks: Arc<Vec<Track>>,
    pub more_songs: bool,
    pub loading_songs: bool,
    pub albums: ReleasesVm,
    pub singles: ReleasesVm,
    /// Empty also when they can't be had.
    pub similar: Vec<ArtistCard>,
    pub biography: Option<Biography>,
}

impl ArtistVm {
    /// `None` when the route is not an artist.
    pub fn from_state(s: &AppState, route: &Route, liked: &HashSet<TrackId>) -> Option<Self> {
        let Route::Artist(id) = route else {
            return None;
        };
        let page = s.library.artist.as_ref().filter(|p| p.id == *id);
        let profile = page.and_then(|p| p.profile.as_ref());
        let current = s.playback.track.as_ref();
        let artist = page.and_then(|p| p.artist.loaded());
        let tracks = page
            .and_then(|p| p.songs.loaded().cloned())
            .unwrap_or_default();
        Some(Self {
            id: id.clone(),
            name: artist.map(|a| a.name.clone()).unwrap_or_default(),
            image_url: artist.and_then(|a| image_url(&a.images, COVER_LARGE)),
            followed: artist.map(|_| s.library.follows(id)),
            songs: page.map_or(PartStatus::Loading, |p| PartStatus::of(&p.songs)),
            rows: tracks
                .iter()
                .enumerate()
                .map(|(i, t)| track_row(i + 1, t, current, liked))
                .collect(),
            tracks,
            more_songs: page.is_some_and(|p| p.more_songs.is_some()),
            loading_songs: page.is_some_and(|p| p.loading_songs),
            albums: ReleasesVm::of(page.map(|p| &p.albums)),
            singles: ReleasesVm::of(page.map(|p| &p.singles)),
            similar: profile
                .map(|p| p.similar.iter().map(ArtistCard::from).collect())
                .unwrap_or_default(),
            biography: profile
                .and_then(|p| p.biography.as_deref())
                .map(Biography::new),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_app::ArtistPage;
    use duckify_domain::testing::fake_track;

    #[test]
    fn parts_show_as_they_arrive_and_only_for_the_open_artist() {
        let route = Route::Artist("ar1".into());
        let vm = |s: &AppState, r: &Route| ArtistVm::from_state(s, r, &HashSet::new());
        let mut s = AppState::default();
        assert!(vm(&s, &Route::Home).is_none());
        assert_eq!(vm(&s, &route).unwrap().songs, PartStatus::Loading);

        let mut page = ArtistPage::loading("ar1".into());
        page.artist = Loadable::Loaded(Artist {
            id: "ar1".into(),
            name: "Prvi".into(),
            images: vec![],
            genres: vec![],
        });
        page.songs = Loadable::Loaded(Arc::new(vec![fake_track("t1", "Pesma", "ar1", "al1")]));
        page.albums.list = Loadable::Failed("x".into());
        s.library.artist = Some(page);
        s.playback.track = Some("t1".into());
        let ready = vm(&s, &route).unwrap();
        assert_eq!(ready.name, "Prvi");
        assert_eq!(ready.followed, Some(false));
        assert_eq!((ready.songs, ready.rows.len()), (PartStatus::Ready, 1));
        assert!(ready.rows[0].active);
        assert_eq!(ready.albums.status, PartStatus::Failed);
        assert_eq!(ready.singles.status, PartStatus::Loading);
        assert!(ready.similar.is_empty() && ready.biography.is_none());

        let other = vm(&s, &Route::Artist("ar2".into())).unwrap();
        assert!(other.name.is_empty() && other.rows.is_empty());
        assert_eq!(other.followed, None);
    }

    #[test]
    fn only_a_long_biography_is_shortened_and_between_words() {
        let short = |text: &str| Biography::new(text).short;
        assert_eq!(short("Kratka."), None);
        // Hiding a few words is not worth a button.
        assert_eq!(short(&"č".repeat(SHORT_BIOGRAPHY + WORTH_HIDING)), None);
        let long = "Četiri, ".repeat(100);
        let start = short(&long).unwrap();
        assert!(start.ends_with("Četiri…"), "{start}");
        assert!(start.chars().count() <= SHORT_BIOGRAPHY + 1);
        assert_eq!(
            short(&"č".repeat(1000)).unwrap().chars().count(),
            SHORT_BIOGRAPHY + 1
        );
    }

    #[test]
    fn album_card_tells_year_and_kind() {
        let mut album = Album {
            id: "al1".into(),
            name: "Ploča".into(),
            kind: AlbumKind::Single,
            artists: vec![],
            images: vec![],
            release_date: Some("2001-03-12".into()),
            total_tracks: 1,
        };
        let kind = duckify_i18n::t("list.kind_single");
        assert_eq!(AlbumCard::from(&album).subtitle, format!("2001 · {kind}"));
        album.release_date = None;
        assert_eq!(AlbumCard::from(&album).subtitle, kind);
    }
}
