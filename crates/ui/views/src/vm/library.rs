//! Library folders. Spotify's Web API does not expose playlist folders, so they
//! are kept by Duckify on this computer (`library.json` in the config folder).
//! A playlist is in at most one folder; one not in any folder sits at the top level.
//! The playlists pinned to the sidebar are kept here too.

use duckify_domain::PlaylistId;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryLayout {
    #[serde(default)]
    pub folders: Vec<Folder>,
    #[serde(default)]
    next_id: u64,
    /// The user's own order of all playlists, in and out of folders. Empty until
    /// the first one is moved; until then Spotify's order holds.
    #[serde(default)]
    order: Vec<PlaylistId>,
    /// Playlists pinned to the sidebar, the last pinned at the end. One that is not in
    /// the library any more may still be here; it does not show.
    #[serde(default)]
    pins: Vec<PlaylistId>,
    /// The pinned playlists are folded away.
    #[serde(default)]
    pins_folded: bool,
}

/// A place in the library where a playlist can stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistPlace {
    /// `None` = top level.
    pub folder: Option<u64>,
    /// The playlist right after it (`None` = last).
    pub before: Option<PlaylistId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub playlists: Vec<PlaylistId>,
    /// Shown expanded in the sidebar.
    #[serde(default = "yes")]
    pub open: bool,
}

fn yes() -> bool {
    true
}

impl LibraryLayout {
    /// Reads the layout; a missing or unreadable file is an empty layout.
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| {
                serde_json::from_slice(&b)
                    .map_err(|e| tracing::warn!(error = %e, "library layout unreadable"))
                    .ok()
            })
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        let r = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| {
                let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
                // Prvo pored, pa preimenovanje: prekid usred upisa ne sme da obriše
                // korisnikove foldere.
                let tmp = path.with_extension("tmp");
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(&tmp, path)
            });
        if let Err(e) = r {
            tracing::warn!(error = %e, "library layout not saved");
        }
    }

    /// New folder at the top; returns its id.
    pub fn create_folder(&mut self, name: String) -> u64 {
        self.next_id = self
            .next_id
            .max(self.folders.iter().map(|f| f.id).max().unwrap_or(0))
            + 1;
        let id = self.next_id;
        self.folders.insert(
            0,
            Folder {
                id,
                name,
                playlists: Vec::new(),
                open: true,
            },
        );
        id
    }

    /// Unique default name: "New folder", "New folder 2", ...
    pub fn fresh_name(&self, base: &str) -> String {
        let taken = |n: &str| self.folders.iter().any(|f| f.name == n);
        if !taken(base) {
            return base.to_string();
        }
        (2..)
            .map(|i| format!("{base} {i}"))
            .find(|n| !taken(n))
            .unwrap_or_else(|| base.to_string())
    }

    pub fn rename(&mut self, id: u64, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        if let Some(f) = self.folders.iter_mut().find(|f| f.id == id) {
            f.name = name.to_string();
        }
    }

    /// Deletes a folder; its playlists go back to the top level.
    pub fn delete(&mut self, id: u64) {
        self.folders.retain(|f| f.id != id);
    }

    pub fn toggle(&mut self, id: u64) {
        if let Some(f) = self.folders.iter_mut().find(|f| f.id == id) {
            f.open = !f.open;
        }
    }

    /// Moves a playlist into `folder` (`None` = top level).
    pub fn move_playlist(&mut self, id: &PlaylistId, folder: Option<u64>) {
        for f in &mut self.folders {
            f.playlists.retain(|p| p != id);
        }
        if let Some(f) = folder.and_then(|fid| self.folders.iter_mut().find(|f| f.id == fid)) {
            f.playlists.push(id.clone());
            f.open = true;
        }
    }

    /// Puts a playlist at `place`. `shown` is every playlist in the order the
    /// library shows them now.
    pub fn place_playlist(
        &mut self,
        id: &PlaylistId,
        place: &PlaylistPlace,
        shown: impl IntoIterator<Item = PlaylistId>,
    ) {
        if self.folder_of(id) != place.folder {
            self.move_playlist(id, place.folder);
        }
        let mut order: Vec<_> = shown.into_iter().filter(|p| p != id).collect();
        let at = place
            .before
            .as_ref()
            .and_then(|before| order.iter().position(|p| p == before))
            .unwrap_or(order.len());
        order.insert(at, id.clone());
        self.order = order;
    }

    /// Sorts Spotify's list into the user's order. Playlists that came later
    /// stay in front, where Spotify puts new ones.
    pub fn sort<T>(&self, playlists: &mut [T], id: impl Fn(&T) -> &PlaylistId) {
        if !self.order.is_empty() {
            playlists.sort_by_cached_key(|p| self.order.iter().position(|o| o == id(p)));
        }
    }

    pub fn pins(&self) -> &[PlaylistId] {
        &self.pins
    }

    pub fn is_pinned(&self, id: &PlaylistId) -> bool {
        self.pins.contains(id)
    }

    /// Pins a playlist to the sidebar, and unfolds the pinned ones so that it shows.
    pub fn pin(&mut self, id: PlaylistId) {
        if !self.is_pinned(&id) {
            self.pins.push(id);
        }
        self.pins_folded = false;
    }

    pub fn unpin(&mut self, id: &PlaylistId) {
        self.pins.retain(|p| p != id);
    }

    /// Puts the pinned playlists that show into this order. Those that do not show keep
    /// their places among them.
    pub fn order_pins(&mut self, shown: &[PlaylistId]) {
        let mut next = shown.iter();
        for pin in self.pins.iter_mut().filter(|p| shown.contains(p)) {
            if let Some(id) = next.next() {
                *pin = id.clone();
            }
        }
    }

    pub fn pins_folded(&self) -> bool {
        self.pins_folded
    }

    pub fn toggle_pins(&mut self) {
        self.pins_folded = !self.pins_folded;
    }

    /// Folder holding the playlist, if any.
    pub fn folder_of(&self, id: &PlaylistId) -> Option<u64> {
        self.folders
            .iter()
            .find(|f| f.playlists.contains(id))
            .map(|f| f.id)
    }

    pub fn folder(&self, id: u64) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_lives_in_one_folder() {
        let mut l = LibraryLayout::default();
        let a = l.create_folder("A".into());
        let b = l.create_folder("B".into());
        let p = PlaylistId::new("p");
        l.move_playlist(&p, Some(a));
        l.move_playlist(&p, Some(b));
        assert_eq!(l.folder_of(&p), Some(b));
        assert!(l.folder(a).unwrap().playlists.is_empty());
        l.move_playlist(&p, None);
        assert_eq!(l.folder_of(&p), None);
    }

    #[test]
    fn delete_returns_playlists_and_names_are_unique() {
        let mut l = LibraryLayout::default();
        let a = l.create_folder(l.fresh_name("New folder"));
        assert_eq!(l.fresh_name("New folder"), "New folder 2");
        let p = PlaylistId::new("p");
        l.move_playlist(&p, Some(a));
        l.delete(a);
        assert_eq!(l.folder_of(&p), None);
        let b = l.create_folder("x".into());
        assert_ne!(a, b);
    }

    fn ids(names: &str) -> Vec<PlaylistId> {
        names.split(' ').map(PlaylistId::new).collect()
    }

    fn sorted(l: &LibraryLayout, spotify: &str) -> Vec<PlaylistId> {
        let mut all = ids(spotify);
        l.sort(&mut all, |p| p);
        all
    }

    fn place(folder: Option<u64>, before: Option<&str>) -> PlaylistPlace {
        PlaylistPlace {
            folder,
            before: before.map(PlaylistId::new),
        }
    }

    #[test]
    fn a_placed_playlist_keeps_its_place() {
        let mut l = LibraryLayout::default();
        assert_eq!(sorted(&l, "a b c d"), ids("a b c d"));
        l.place_playlist(
            &PlaylistId::new("d"),
            &place(None, Some("b")),
            ids("a b c d"),
        );
        assert_eq!(sorted(&l, "a b c d"), ids("a d b c"));
        l.place_playlist(&PlaylistId::new("a"), &place(None, None), ids("a d b c"));
        assert_eq!(sorted(&l, "a b c d"), ids("d b c a"));
        // A new playlist comes first; a deleted one is not missed.
        assert_eq!(sorted(&l, "new a b d"), ids("new d b a"));
    }

    #[test]
    fn a_place_can_be_in_a_folder() {
        let mut l = LibraryLayout::default();
        let f = l.create_folder("F".into());
        let c = PlaylistId::new("c");
        l.move_playlist(&PlaylistId::new("a"), Some(f));
        l.place_playlist(&c, &place(Some(f), Some("a")), ids("a b c"));
        assert_eq!(l.folder_of(&c), Some(f));
        assert_eq!(sorted(&l, "a b c"), ids("c a b"));
        l.place_playlist(&c, &place(None, None), ids("c a b"));
        assert_eq!(l.folder_of(&c), None);
    }

    #[test]
    fn a_file_without_an_order_still_loads() {
        let l: LibraryLayout =
            serde_json::from_str(r#"{"folders":[{"id":1,"name":"F","playlists":["a"]}]}"#).unwrap();
        assert_eq!(l.folder_of(&PlaylistId::new("a")), Some(1));
        assert_eq!(sorted(&l, "b a"), ids("b a"));
    }

    #[test]
    fn a_new_pin_goes_last_and_unfolds_the_others() {
        let mut l = LibraryLayout::default();
        for id in ids("b a b") {
            l.pin(id);
        }
        assert_eq!(l.pins(), ids("b a"));
        l.toggle_pins();
        assert!(l.pins_folded());
        l.pin(PlaylistId::new("c"));
        assert!(!l.pins_folded());
        l.unpin(&PlaylistId::new("b"));
        assert_eq!(l.pins(), ids("a c"));
    }

    #[test]
    fn pins_take_another_order_around_one_that_does_not_show() {
        let mut l = LibraryLayout::default();
        for id in ids("a gone b c") {
            l.pin(id);
        }
        l.order_pins(&ids("c a b"));
        assert_eq!(l.pins(), ids("c gone a b"));
    }

    #[test]
    fn survives_a_round_trip() {
        let dir = std::env::temp_dir().join(format!("duckify-layout-{}", std::process::id()));
        let path = dir.join("library.json");
        let mut l = LibraryLayout::default();
        let a = l.create_folder("Rock".into());
        l.move_playlist(&PlaylistId::new("p"), Some(a));
        l.rename(a, "  Rok ");
        l.place_playlist(&PlaylistId::new("p"), &place(Some(a), None), ids("p q"));
        l.pin(PlaylistId::new("p"));
        l.toggle_pins();
        l.save(&path);
        let back = LibraryLayout::load(&path);
        assert_eq!(back, l);
        assert_eq!(back.folder(a).unwrap().name, "Rok");
        let _ = std::fs::remove_dir_all(dir);
    }
}
