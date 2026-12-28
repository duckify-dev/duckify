//! Saved albums and followed artists in the library.

use super::{AlbumCard, ArtistCard, PartStatus};
use duckify_app::{AppState, FollowAccess, Loadable};
use duckify_domain::Album;

/// What the library page shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibraryTab {
    #[default]
    Playlists,
    Albums,
    Artists,
}

impl LibraryTab {
    pub const ALL: [Self; 3] = [Self::Playlists, Self::Albums, Self::Artists];

    pub fn label(self) -> String {
        duckify_i18n::t(match self {
            Self::Playlists => "library.playlists",
            Self::Albums => "library.albums",
            Self::Artists => "library.artists",
        })
    }
}

/// Cards of one tab, at most as many as asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct CollectionVm<T> {
    pub status: PartStatus,
    pub cards: Vec<T>,
    /// All of them, also those not shown yet.
    pub total: usize,
}

impl<T> CollectionVm<T> {
    fn new<S>(list: &Loadable<std::sync::Arc<Vec<S>>>, shown: usize, card: fn(&S) -> T) -> Self {
        let all = list.loaded().map(|l| l.as_slice()).unwrap_or_default();
        Self {
            status: PartStatus::of(list),
            cards: all.iter().take(shown).map(card).collect(),
            total: all.len(),
        }
    }

    pub fn has_more(&self) -> bool {
        self.cards.len() < self.total
    }
}

/// In the library an album says whose it is.
fn album_card(a: &Album) -> AlbumCard {
    let names: Vec<_> = a.artists.iter().map(|a| a.name.as_str()).collect();
    AlbumCard {
        subtitle: names.join(", "),
        ..AlbumCard::from(a)
    }
}

pub fn saved_albums(s: &AppState, shown: usize) -> CollectionVm<AlbumCard> {
    CollectionVm::new(&s.library.saved_albums, shown, album_card)
}

/// `None` = the login does not allow reading them.
pub fn followed_artists(s: &AppState, shown: usize) -> Option<CollectionVm<ArtistCard>> {
    let allowed = matches!(
        s.library.follow_access,
        FollowAccess::Unknown | FollowAccess::Allowed
    );
    allowed.then(|| CollectionVm::new(&s.library.followed, shown, |a| ArtistCard::from(a)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::{AlbumKind, Artist, ArtistRef};
    use std::sync::Arc;

    #[test]
    fn albums_name_their_artists_and_show_in_steps() {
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
        assert_eq!(saved_albums(&s, 2).status, PartStatus::Loading);
        let all = ["1", "2", "3"].map(album).to_vec();
        s.library.saved_albums = Loadable::Loaded(Arc::new(all));
        let vm = saved_albums(&s, 2);
        assert_eq!((vm.cards.len(), vm.total, vm.has_more()), (2, 3, true));
        assert_eq!(vm.cards[0].subtitle, "A, B");
        assert!(!saved_albums(&s, 3).has_more());
    }

    #[test]
    fn artists_need_the_permission() {
        let mut s = AppState::default();
        let artist = Artist {
            id: "a".into(),
            name: "A".into(),
            images: vec![],
            genres: vec![],
        };
        s.library.followed = Loadable::Loaded(Arc::new(vec![artist]));
        s.library.follow_access = FollowAccess::Allowed;
        assert_eq!(followed_artists(&s, 9).unwrap().total, 1);
        for access in [FollowAccess::Needed, FollowAccess::Asking] {
            s.library.follow_access = access;
            assert!(followed_artists(&s, 9).is_none());
        }
    }
}
