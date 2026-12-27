//! A playlist being dragged in the library, and where it would land.
//!
//! The library always shows one gap. It starts where the playlist was taken from
//! and follows the pointer; over a closed folder it stays, because there the
//! playlist goes into the folder.

use super::PlaylistPlace;
use duckify_domain::PlaylistId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistDrag {
    id: PlaylistId,
    /// Where it was taken from.
    origin: PlaylistPlace,
    /// Where the gap is.
    gap: PlaylistPlace,
    /// The closed folder under the pointer.
    into: Option<u64>,
}

/// What the pointer is over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DragOver {
    Place(PlaylistPlace),
    /// A closed folder.
    Folder(u64),
    /// No longer over this closed folder.
    LeftFolder(u64),
    /// Outside the library: letting go there changes nothing.
    Outside,
}

impl PlaylistDrag {
    pub fn new(id: PlaylistId, origin: PlaylistPlace) -> Self {
        Self {
            id,
            gap: origin.clone(),
            origin,
            into: None,
        }
    }

    pub fn id(&self) -> &PlaylistId {
        &self.id
    }

    pub fn gap(&self) -> &PlaylistPlace {
        &self.gap
    }

    pub fn into_folder(&self) -> Option<u64> {
        self.into
    }

    /// The drag after the pointer came over `over`.
    pub fn moved(&self, over: &DragOver) -> Self {
        let mut to = self.clone();
        match over {
            DragOver::Place(place) => {
                to.gap = place.clone();
                to.into = None;
            }
            DragOver::Folder(id) => to.into = Some(*id),
            DragOver::LeftFolder(id) if to.into == Some(*id) => to.into = None,
            DragOver::LeftFolder(_) => {}
            DragOver::Outside => {
                to.gap = to.origin.clone();
                to.into = None;
            }
        }
        to
    }

    /// Where the playlist goes when let go now; `None` = it stays where it was.
    pub fn landing(&self) -> Option<PlaylistPlace> {
        match self.into {
            Some(folder) => Some(PlaylistPlace {
                folder: Some(folder),
                before: None,
            }),
            None => (self.gap != self.origin).then(|| self.gap.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(folder: Option<u64>, before: &str) -> PlaylistPlace {
        PlaylistPlace {
            folder,
            before: Some(PlaylistId::new(before)),
        }
    }

    fn drag() -> PlaylistDrag {
        PlaylistDrag::new(PlaylistId::new("p"), place(None, "next"))
    }

    #[test]
    fn lands_in_the_gap() {
        assert_eq!(drag().landing(), None);
        let moved = drag().moved(&DragOver::Place(place(Some(1), "x")));
        assert_eq!(moved.landing(), Some(place(Some(1), "x")));
        let back = moved.moved(&DragOver::Place(place(None, "next")));
        assert_eq!(back.landing(), None);
    }

    #[test]
    fn outside_the_library_it_goes_back() {
        let out = drag()
            .moved(&DragOver::Place(place(None, "x")))
            .moved(&DragOver::Outside);
        assert_eq!(out, drag());
    }

    #[test]
    fn a_folder_takes_it_only_while_under_the_pointer() {
        let over = drag()
            .moved(&DragOver::Place(place(None, "x")))
            .moved(&DragOver::Folder(7));
        // The gap does not move, so the folder does not slip away.
        assert_eq!(over.gap(), &place(None, "x"));
        let landing = over.landing().unwrap();
        assert_eq!((landing.folder, landing.before), (Some(7), None));
        assert_eq!(over.moved(&DragOver::LeftFolder(8)), over);
        let left = over.moved(&DragOver::LeftFolder(7));
        assert_eq!(left.landing(), Some(place(None, "x")));
    }
}
