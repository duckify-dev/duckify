//! Saved albums, and followed artists and podcasts in the library.

use super::{AlbumCard, ArtistCard, PartStatus, Words};
use duckify_app::{AppState, FollowAccess, Loadable};
use duckify_domain::{Album, Artist};
use std::sync::Arc;

/// What the library page shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibraryTab {
    #[default]
    Playlists,
    Albums,
    Artists,
    Podcasts,
}

impl LibraryTab {
    pub const ALL: [Self; 4] = [Self::Playlists, Self::Albums, Self::Artists, Self::Podcasts];

    pub fn label(self) -> String {
        duckify_i18n::t(match self {
            Self::Playlists => "library.playlists",
            Self::Albums => "library.albums",
            Self::Artists => "library.artists",
            Self::Podcasts => "library.podcasts",
        })
    }
}

/// Cards of one tab that match the search, at most as many as asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct CollectionVm<T> {
    pub status: PartStatus,
    pub cards: Vec<T>,
    /// All that match, also those not shown yet.
    pub found: usize,
    /// All in the library.
    pub total: usize,
}

impl<T> CollectionVm<T> {
    fn new<S>(
        list: &Loadable<Arc<Vec<S>>>,
        shown: usize,
        matches: impl Fn(&S) -> bool,
        card: fn(&S) -> T,
    ) -> Self {
        let all = list.loaded().map(|l| l.as_slice()).unwrap_or_default();
        let found: Vec<&S> = all.iter().filter(|s| matches(s)).collect();
        Self {
            status: PartStatus::of(list),
            cards: found.iter().take(shown).map(|s| card(s)).collect(),
            found: found.len(),
            total: all.len(),
        }
    }

    pub fn has_more(&self) -> bool {
        self.cards.len() < self.found
    }
}

fn artist_names(a: &Album) -> String {
    let names: Vec<_> = a.artists.iter().map(|a| a.name.as_str()).collect();
    names.join(", ")
}

/// A card that says whose the album is.
pub fn album_card(a: &Album) -> AlbumCard {
    AlbumCard {
        subtitle: artist_names(a),
        ..AlbumCard::from(a)
    }
}

/// An album is found by its name and by its artists.
pub fn saved_albums(s: &AppState, words: &Words, shown: usize) -> CollectionVm<AlbumCard> {
    let matches = |a: &Album| words.are_in(&[&a.name, &artist_names(a)]);
    CollectionVm::new(&s.library.saved_albums, shown, matches, album_card)
}

/// Podcasts are found by their name and by their publisher.
pub fn saved_shows(s: &AppState, words: &Words, shown: usize) -> CollectionVm<AlbumCard> {
    let matches = |a: &Album| words.are_in(&[&a.name, &artist_names(a)]);
    CollectionVm::new(&s.library.saved_shows, shown, matches, album_card)
}

/// `None` = the login does not allow reading them.
pub fn followed_artists(
    s: &AppState,
    words: &Words,
    shown: usize,
) -> Option<CollectionVm<ArtistCard>> {
    let allowed = matches!(
        s.library.follow_access,
        FollowAccess::Unknown | FollowAccess::Allowed
    );
    let matches = |a: &Artist| words.are_in(&[&a.name]);
    allowed.then(|| CollectionVm::new(&s.library.followed, shown, matches, |a| ArtistCard::from(a)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::{AlbumKind, ArtistRef};

    #[test]
    fn albums_name_their_artists_and_show_in_steps() {
        let any = Words::default();
        let album = |id: &str| Album {
            id: id.into(),
            name: id.into(),
            kind: AlbumKind::Album,
            artists: ["A", "B"]
                .map(|n| ArtistRef {
                    id: n.into(),
                    name: n.into(),
                })
                .into(),
            images: vec![],
            release_date: None,
            total_tracks: 1,
        };
        let mut s = AppState::default();
        assert_eq!(saved_albums(&s, &any, 2).status, PartStatus::Loading);
        let all = ["1", "2", "3"].map(album).to_vec();
        s.library.saved_albums = Loadable::Loaded(Arc::new(all));
        let vm = saved_albums(&s, &any, 2);
        assert_eq!((vm.cards.len(), vm.total, vm.has_more()), (2, 3, true));
        assert_eq!(vm.cards[0].subtitle, "A, B");
        assert!(!saved_albums(&s, &any, 3).has_more());

        // The search looks at all of them, not only at those on screen.
        let vm = saved_albums(&s, &Words::new("3"), 1);
        assert_eq!((vm.cards[0].name.as_str(), vm.found, vm.total), ("3", 1, 3));
        assert!(!vm.has_more());
        let vm = saved_albums(&s, &Words::new("b"), 2);
        assert_eq!((vm.found, vm.has_more()), (3, true), "by the artist");
    }

    #[test]
    fn artists_need_the_permission() {
        let any = Words::default();
        let mut s = AppState::default();
        let artist = Artist {
            id: "a".into(),
            name: "A".into(),
            images: vec![],
            genres: vec![],
        };
        s.library.followed = Loadable::Loaded(Arc::new(vec![artist]));
        s.library.follow_access = FollowAccess::Allowed;
        assert_eq!(followed_artists(&s, &any, 9).unwrap().total, 1);
        let vm = followed_artists(&s, &Words::new("x"), 9).unwrap();
        assert_eq!((vm.found, vm.total), (0, 1));
        for access in [FollowAccess::Needed, FollowAccess::Asking] {
            s.library.follow_access = access;
            assert!(followed_artists(&s, &any, 9).is_none());
        }
    }
}
