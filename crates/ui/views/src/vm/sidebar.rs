//! Sidebar: sekcije i plejliste. Uvek je izabrana najviše jedna stavka.

use super::{LibraryLayout, Route, Words};
use duckify_app::{AppState, Loadable};
use duckify_domain::PlaylistId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavSection {
    Home,
    Saved,
    Library,
    Search,
    Settings,
}

impl NavSection {
    pub fn route(self) -> Route {
        match self {
            Self::Home => Route::Home,
            Self::Saved => Route::Saved,
            Self::Library => Route::Library,
            Self::Search => Route::Search,
            Self::Settings => Route::Settings,
        }
    }

    pub fn label(self) -> String {
        duckify_i18n::t(match self {
            Self::Home => "nav.home",
            Self::Saved => "nav.saved",
            Self::Library => "nav.library",
            Self::Search => "nav.search",
            Self::Settings => "nav.settings",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavEntry {
    pub section: NavSection,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistEntry {
    pub id: PlaylistId,
    pub name: String,
    /// Known to be private.
    pub private: bool,
    /// "Playlist · owner".
    pub subtitle: String,
    pub selected: bool,
    pub cover_url: Option<String>,
    pub cover_url_large: Option<String>,
    /// Folder holding it (`None` = top level).
    pub folder: Option<u64>,
}

/// One row of the library in the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryEntry {
    Saved {
        selected: bool,
    },
    Folder {
        id: u64,
        name: String,
        open: bool,
        children: Vec<PlaylistEntry>,
    },
    Playlist(PlaylistEntry),
}

/// A pinned playlist being dragged, and where it would land.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinDrag {
    pub id: PlaylistId,
    /// Its new index among the pinned playlists that show; `None` = too far from them,
    /// so it stays where it was.
    pub to: Option<usize>,
}

impl PinDrag {
    /// Puts the pinned playlists in the order they would have if it was let go now.
    pub fn apply(&self, pins: &mut Vec<PlaylistEntry>) {
        let from = pins.iter().position(|p| p.id == self.id);
        if let (Some(from), Some(to)) = (from, self.to) {
            let pin = pins.remove(from);
            pins.insert(to.min(pins.len()), pin);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarVm {
    pub nav: Vec<NavEntry>,
    /// Every playlist in Spotify's order.
    pub playlists: Vec<PlaylistEntry>,
    /// Liked Songs, folders, then top-level playlists.
    pub library: Vec<LibraryEntry>,
    /// Those pinned to the rail, in the order they were pinned.
    pub pins: Vec<PlaylistEntry>,
    pub pins_folded: bool,
    pub loading: bool,
    pub error: Option<String>,
}

impl SidebarVm {
    /// `settings_in_nav`: Settings sits at the bottom of the icon rail.
    pub fn from_state(
        s: &AppState,
        route: &Route,
        settings_in_nav: bool,
        layout: &LibraryLayout,
    ) -> Self {
        let mut sections = vec![NavSection::Home, NavSection::Saved, NavSection::Library];
        if settings_in_nav {
            sections.push(NavSection::Settings);
        }
        let nav = sections
            .into_iter()
            .map(|section| NavEntry {
                section,
                selected: &section.route() == route
                    || (section == NavSection::Settings && route.is_settings()),
            })
            .collect();
        let (playlists, loading, error) = match &s.library.playlists {
            Loadable::Loaded(ps) => (
                ps.iter()
                    .map(|p| PlaylistEntry {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        private: p.is_private(),
                        subtitle: duckify_i18n::tf(
                            "sidebar.by",
                            &[(
                                "owner",
                                &p.owner
                                    .display_name
                                    .clone()
                                    .unwrap_or_else(|| p.owner.id.to_string()),
                            )],
                        ),
                        folder: layout.folder_of(&p.id),
                        selected: matches!(route, Route::Playlist(id) if *id == p.id),
                        cover_url: super::image_url(&p.images, super::COVER_SMALL),
                        cover_url_large: super::image_url(&p.images, super::COVER_MEDIUM),
                    })
                    .collect(),
                false,
                None,
            ),
            Loadable::Loading | Loadable::NotLoaded => (Vec::new(), true, None),
            Loadable::Failed(e) => (Vec::new(), false, Some(e.clone())),
        };
        // A pinned playlist that is not in the library any more drops out.
        let pins = layout.pins().iter();
        let pins = pins
            .filter_map(|id| playlists.iter().find(|p| p.id == *id))
            .cloned()
            .collect();
        // The library follows the user's own order.
        let mut ordered: Vec<&PlaylistEntry> = playlists.iter().collect();
        layout.sort(&mut ordered, |p| &p.id);
        let mut library = vec![LibraryEntry::Saved {
            selected: *route == Route::Saved,
        }];
        library.extend(layout.folders.iter().map(|f| {
            LibraryEntry::Folder {
                id: f.id,
                name: f.name.clone(),
                open: f.open,
                // Playlists deleted on Spotify drop out.
                children: ordered
                    .iter()
                    .filter(|p| p.folder == Some(f.id))
                    .map(|p| (*p).clone())
                    .collect(),
            }
        }));
        library.extend(
            ordered
                .into_iter()
                .filter(|p| p.folder.is_none())
                .cloned()
                .map(LibraryEntry::Playlist),
        );
        Self {
            nav,
            playlists,
            library,
            pins,
            pins_folded: layout.pins_folded(),
            loading,
            error,
        }
    }

    /// The part of the library with these words in its names. A playlist found in a
    /// folder stands on its own, unless its folder is found too and shows it. The folder
    /// `renaming` stays, so that its name can be typed.
    pub fn find(&self, words: &Words, renaming: Option<u64>) -> Vec<LibraryEntry> {
        let (mut folders, mut playlists) = (Vec::new(), Vec::new());
        for e in &self.library {
            match e {
                LibraryEntry::Saved { .. } => {
                    if words.are_in(&[&duckify_i18n::t("nav.saved")]) {
                        folders.push(e.clone());
                    }
                }
                LibraryEntry::Folder {
                    id,
                    name,
                    open,
                    children,
                } => {
                    let found = renaming == Some(*id) || words.are_in(&[name]);
                    if found {
                        folders.push(e.clone());
                    }
                    if !(found && *open) {
                        playlists.extend(children);
                    }
                }
                LibraryEntry::Playlist(p) => playlists.push(p),
            }
        }
        let playlists = playlists.into_iter().filter(|p| words.are_in(&[&p.name]));
        folders.extend(playlists.cloned().map(LibraryEntry::Playlist));
        folders
    }

    pub fn selected_count(&self) -> usize {
        let lib = self
            .library
            .iter()
            .map(|e| match e {
                // Liked Songs is also a rail button; count it once.
                LibraryEntry::Saved { .. } => 0,
                LibraryEntry::Folder { children, .. } => {
                    children.iter().filter(|p| p.selected).count()
                }
                LibraryEntry::Playlist(p) => usize::from(p.selected),
            })
            .sum::<usize>();
        self.nav.iter().filter(|n| n.selected).count() + lib
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::testing::fake_playlist;

    #[test]
    fn only_one_selected() {
        let mut s = AppState::default();
        s.library.playlists =
            Loadable::Loaded(vec![fake_playlist("p1", "A"), fake_playlist("p2", "B")]);
        for route in [
            Route::Home,
            Route::Saved,
            Route::Playlist(PlaylistId::new("p2")),
            Route::Settings,
            Route::SettingsEqualizer,
            Route::SettingsCrossfade,
            Route::SettingsProxy,
            Route::SettingsHome,
            Route::SettingsShortcuts,
        ] {
            let vm = SidebarVm::from_state(&s, &route, true, &LibraryLayout::default());
            assert_eq!(vm.selected_count(), 1, "{route:?}");
        }
        let vm = SidebarVm::from_state(
            &s,
            &Route::Playlist(PlaylistId::new("p2")),
            false,
            &LibraryLayout::default(),
        );
        assert!(vm.playlists[1].selected && !vm.playlists[0].selected);
        assert_eq!(vm.nav.len(), 3);
    }

    #[test]
    fn the_library_follows_the_users_order() {
        let mut s = AppState::default();
        let all = ["p1", "p2", "p3"].map(|id| fake_playlist(id, id));
        s.library.playlists = Loadable::Loaded(all.to_vec());
        let mut layout = LibraryLayout::default();
        let first = super::super::PlaylistPlace {
            folder: None,
            before: Some(PlaylistId::new("p1")),
        };
        let shown = all.map(|p| p.id);
        layout.place_playlist(&PlaylistId::new("p3"), &first, shown);
        let vm = SidebarVm::from_state(&s, &Route::Home, false, &layout);
        let library: Vec<_> = vm
            .library
            .iter()
            .filter_map(|e| match e {
                LibraryEntry::Playlist(p) => Some(p.id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(library, ["p3", "p1", "p2"]);
        // "For you" and the menus keep Spotify's order.
        assert_eq!(vm.playlists[0].id.as_str(), "p1");
    }

    #[test]
    fn pins_keep_their_order_and_only_those_in_the_library_show() {
        let mut s = AppState::default();
        let mut layout = LibraryLayout::default();
        for id in ["p2", "gone", "p1"] {
            layout.pin(PlaylistId::new(id));
        }
        let pins = |s: &AppState| -> Vec<String> {
            let vm = SidebarVm::from_state(s, &Route::Home, true, &layout);
            vm.pins.iter().map(|p| p.id.to_string()).collect()
        };
        assert!(pins(&s).is_empty(), "nothing is loaded yet");
        let all = ["p1", "p2", "p3"].map(|id| fake_playlist(id, id));
        s.library.playlists = Loadable::Loaded(all.to_vec());
        assert_eq!(pins(&s), ["p2", "p1"]);
    }

    #[test]
    fn a_dragged_pin_lands_where_the_pointer_is() {
        let mut s = AppState::default();
        let all = ["a", "b", "c"].map(|id| fake_playlist(id, id));
        s.library.playlists = Loadable::Loaded(all.to_vec());
        let mut layout = LibraryLayout::default();
        for id in ["a", "b", "c"] {
            layout.pin(PlaylistId::new(id));
        }
        let pins = SidebarVm::from_state(&s, &Route::Home, true, &layout).pins;
        let dropped = |id: &str, to| {
            let mut pins = pins.clone();
            let id = PlaylistId::new(id);
            PinDrag { id, to }.apply(&mut pins);
            pins.iter().map(|p| p.id.as_str()).collect::<String>()
        };
        assert_eq!(dropped("a", Some(2)), "bca");
        assert_eq!(dropped("c", Some(0)), "cab");
        assert_eq!(dropped("b", Some(1)), "abc");
        assert_eq!(dropped("a", Some(9)), "bca");
        assert_eq!(dropped("a", None), "abc");
        assert_eq!(dropped("gone", Some(0)), "abc");
    }

    #[test]
    fn private_playlists_are_marked() {
        let mut s = AppState::default();
        let (private, mut public) = (fake_playlist("p1", "A"), fake_playlist("p2", "B"));
        public.public = Some(true);
        s.library.playlists = Loadable::Loaded(vec![private, public]);
        let vm = SidebarVm::from_state(&s, &Route::Home, false, &LibraryLayout::default());
        assert!(vm.playlists[0].private && !vm.playlists[1].private);
    }

    #[test]
    fn folders_hold_their_playlists() {
        let mut s = AppState::default();
        s.library.playlists =
            Loadable::Loaded(vec![fake_playlist("p1", "A"), fake_playlist("p2", "B")]);
        let mut layout = LibraryLayout::default();
        let f = layout.create_folder("F".into());
        layout.move_playlist(&PlaylistId::new("p2"), Some(f));
        let vm = SidebarVm::from_state(&s, &Route::Home, false, &layout);
        assert!(matches!(vm.library[0], LibraryEntry::Saved { .. }));
        let LibraryEntry::Folder { children, .. } = &vm.library[1] else {
            panic!("folder expected");
        };
        assert_eq!(children.len(), 1);
        assert!(matches!(&vm.library[2], LibraryEntry::Playlist(p) if p.id.as_str() == "p1"));
        assert_eq!(vm.library.len(), 3);
    }
    #[test]
    fn search_finds_playlists_in_folders_and_folders() {
        let mut s = AppState::default();
        let all = [("p1", "Žurka"), ("p2", "Rok žurka"), ("p3", "Trčanje")];
        let all = all.map(|(id, name)| fake_playlist(id, name));
        s.library.playlists = Loadable::Loaded(all.to_vec());
        let mut layout = LibraryLayout::default();
        let rock = layout.create_folder("Rok".into());
        layout.move_playlist(&PlaylistId::new("p2"), Some(rock));
        layout.move_playlist(&PlaylistId::new("p3"), Some(rock));
        let find = |layout: &LibraryLayout, query: &str, renaming| {
            let vm = SidebarVm::from_state(&s, &Route::Library, false, layout);
            let found = vm.find(&Words::new(query), renaming).into_iter();
            let names = found.map(|e| match e {
                LibraryEntry::Saved { .. } => "saved".into(),
                LibraryEntry::Folder { name, children, .. } => {
                    format!("{name}({})", children.len())
                }
                LibraryEntry::Playlist(p) => p.id.to_string(),
            });
            names.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(find(&layout, "zurka", None), "p2 p1");
        assert_eq!(
            find(&layout, "rok", None),
            "Rok(2)",
            "the open folder shows p2"
        );
        assert_eq!(find(&layout, "zurka", Some(rock)), "Rok(2) p1");
        assert_eq!(find(&layout, "nothing", None), "");
        assert_eq!(find(&layout, &duckify_i18n::t("nav.saved"), None), "saved");
        layout.toggle(rock);
        assert_eq!(find(&layout, "rok", None), "Rok(2) p2");
    }
}
