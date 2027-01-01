//! What the user does with the library: folders, playlists, likes.

use super::*;
use crate::vm::SidebarVm;
use duckify_domain::Playlist;

impl ShellVm {
    pub fn toggle_like(&mut self, id: TrackId, cx: &mut Context<Self>) {
        // Prikaz menja servis (odmah, pa vraća ako server odbije); ovde samo šaljemo.
        if self.liked().contains(&id) {
            self.app.unsave_tracks(vec![id]);
        } else {
            self.app.save_tracks(vec![id]);
        }
        cx.notify();
    }

    /// Saves the album in the library, or takes it out.
    pub fn toggle_album(&mut self, id: &AlbumId, cx: &mut Context<Self>) {
        if let Some(album) = self.state.album(id).cloned() {
            let save = !self.state.library.has_album(id);
            self.app.save_album(album, save);
        }
        self.close_menu(cx);
    }

    pub fn toggle_follow(&mut self, id: &ArtistId, cx: &mut Context<Self>) {
        if let Some(artist) = self.state.artist(id).cloned() {
            let follow = !self.state.library.follows(id);
            self.app.follow_artist(artist, follow);
        }
        self.close_menu(cx);
    }

    pub fn library_tab(&self) -> LibraryTab {
        self.library_tab
    }

    pub fn show_library_tab(&mut self, tab: LibraryTab, cx: &mut Context<Self>) {
        self.library_tab = tab;
        self.library_shown = LIBRARY_STEP;
        cx.notify();
    }

    /// What the library page is searched for.
    pub fn library_words(&self, cx: &gpui::App) -> Words {
        let field = self
            .list_search()
            .filter(|_| *self.route() == Route::Library);
        field.map_or_else(Words::default, |f| Words::new(f.read(cx).text()))
    }

    /// Something new in the library has to show, whatever is searched for.
    fn end_library_search(&self, cx: &mut Context<Self>) {
        if let Some(field) = self
            .list_search()
            .filter(|_| *self.route() == Route::Library)
        {
            field.clone().update(cx, |f, cx| f.set_text("", cx));
        }
    }

    /// How many albums or artists the library page shows.
    pub fn library_shown(&self) -> usize {
        self.library_shown
    }

    pub fn show_more_library(&mut self, cx: &mut Context<Self>) {
        self.library_shown += LIBRARY_STEP;
        cx.notify();
    }

    pub fn layout(&self) -> &LibraryLayout {
        &self.layout
    }

    pub(super) fn edit_layout(
        &mut self,
        f: impl FnOnce(&mut LibraryLayout),
        cx: &mut Context<Self>,
    ) {
        f(&mut self.layout);
        if let Some(p) = &self.layout_path {
            self.layout.save(p);
        }
        cx.notify();
    }

    /// Saves the songs in Liked Songs or takes them out.
    pub fn like_songs(&mut self, ids: Vec<TrackId>, like: bool, cx: &mut Context<Self>) {
        self.menu = None;
        if like {
            self.app.save_tracks(ids);
        } else {
            self.app.unsave_tracks(ids);
        }
        cx.notify();
    }

    pub fn renaming(&self) -> Option<u64> {
        self.renaming
    }

    /// New folder at the top of the library, with its name ready to edit.
    pub fn create_folder(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        self.end_library_search(cx);
        let mut id = 0;
        self.edit_layout(
            |l| {
                let name = l.fresh_name(&duckify_i18n::t("sidebar.new_folder"));
                id = l.create_folder(name);
            },
            cx,
        );
        self.renaming = Some(id);
    }

    pub fn start_rename(&mut self, id: u64, cx: &mut Context<Self>) {
        self.menu = None;
        self.renaming = Some(id);
        cx.notify();
    }

    pub fn finish_rename(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        if let Some(id) = self.renaming.take() {
            match name {
                Some(n) => self.edit_layout(|l| l.rename(id, &n), cx),
                None => cx.notify(),
            }
        }
    }

    pub fn delete_folder(&mut self, id: u64, cx: &mut Context<Self>) {
        self.menu = None;
        self.edit_layout(|l| l.delete(id), cx);
    }

    pub fn toggle_folder(&mut self, id: u64, cx: &mut Context<Self>) {
        self.edit_layout(|l| l.toggle(id), cx);
    }

    /// Moves a playlist into a folder (`None` = top level).
    pub fn move_playlist(&mut self, id: PlaylistId, folder: Option<u64>, cx: &mut Context<Self>) {
        self.menu = None;
        if self.layout.folder_of(&id) != folder {
            self.edit_layout(|l| l.move_playlist(&id, folder), cx);
        } else {
            cx.notify();
        }
    }

    pub fn pins_scroll(&self) -> &gpui::ScrollHandle {
        &self.pins_scroll
    }

    /// Pins the playlist to the sidebar, or takes it off.
    pub fn toggle_pin(&mut self, id: PlaylistId, cx: &mut Context<Self>) {
        self.menu = None;
        if self.layout.is_pinned(&id) {
            self.edit_layout(|l| l.unpin(&id), cx);
            return;
        }
        // The new one goes last, maybe out of sight.
        let library = &self.state.library;
        let pins = self.layout.pins().iter();
        let last = pins.filter(|p| library.playlist(p).is_some()).count();
        self.pins_scroll.scroll_to_item(last);
        self.edit_layout(|l| l.pin(id), cx);
    }

    /// Folds the pinned playlists away, or shows them again.
    pub fn toggle_pins(&mut self, cx: &mut Context<Self>) {
        self.edit_layout(LibraryLayout::toggle_pins, cx);
    }

    /// Not while the lyrics fill the window: the button is not there then.
    pub fn settings_hovered(&self) -> bool {
        self.settings_hovered && !self.lyrics_full()
    }

    pub fn hover_settings(&mut self, over: bool, cx: &mut Context<Self>) {
        if self.settings_hovered != over {
            self.settings_hovered = over;
            cx.notify();
        }
    }

    pub fn pin_drag(&self) -> Option<&PinDrag> {
        self.pin_drag.as_ref()
    }

    pub fn start_pin_drag(&mut self, id: PlaylistId, cx: &mut Context<Self>) {
        self.pin_drag = Some(PinDrag { id, to: None });
        cx.notify();
    }

    pub fn drag_pin_to(&mut self, to: Option<usize>, cx: &mut Context<Self>) {
        if let Some(drag) = &mut self.pin_drag {
            drag.to = to;
            cx.notify();
        }
    }

    /// The dragged pin was let go.
    pub fn drop_pin(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.pin_drag.take() else {
            return;
        };
        if drag.to.is_some() {
            let route = self.route().clone();
            let mut pins = SidebarVm::from_state(&self.state, &route, true, &self.layout).pins;
            drag.apply(&mut pins);
            let shown: Vec<_> = pins.into_iter().map(|p| p.id).collect();
            self.edit_layout(|l| l.order_pins(&shown), cx);
        }
        cx.notify();
    }

    /// The drag ended, wherever that was.
    pub fn end_pin_drag(&mut self) {
        self.pin_drag = None;
    }

    pub fn playlist_drag(&self) -> Option<&PlaylistDrag> {
        self.playlist_drag.as_ref()
    }

    pub fn start_playlist_drag(
        &mut self,
        id: PlaylistId,
        from: PlaylistPlace,
        cx: &mut Context<Self>,
    ) {
        self.playlist_drag = Some(PlaylistDrag::new(id, from));
        cx.notify();
    }

    pub fn drag_playlist_over(&mut self, over: &DragOver, cx: &mut Context<Self>) {
        if let Some(drag) = &mut self.playlist_drag {
            let moved = drag.moved(over);
            if *drag != moved {
                *drag = moved;
                cx.notify();
            }
        }
    }

    /// The dragged playlist was let go over the library.
    pub fn drop_playlist(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.playlist_drag.take() else {
            return;
        };
        if let Some(place) = drag.landing() {
            let playlists = self.state.library.playlists.loaded();
            let mut shown: Vec<PlaylistId> = playlists
                .map(|all| all.iter().map(|p| p.id.clone()).collect())
                .unwrap_or_default();
            self.layout.sort(&mut shown, |p| p);
            self.edit_layout(|l| l.place_playlist(drag.id(), &place, shown), cx);
        }
        cx.notify();
    }

    /// The drag ended, wherever that was.
    pub fn end_playlist_drag(&mut self) {
        self.playlist_drag = None;
    }

    /// New private playlist named "My Playlist #n", with `tracks` in it.
    pub fn create_playlist(&mut self, tracks: Vec<TrackId>, cx: &mut Context<Self>) {
        self.menu = None;
        self.end_library_search(cx);
        let n = self.state.library.playlists.loaded().map_or(0, Vec::len) + 1;
        let name = duckify_i18n::tf("sidebar.new_playlist", &[("n", &n)]);
        self.app.create_playlist(name, tracks);
        cx.notify();
    }

    pub fn add_to_playlist(
        &mut self,
        playlist: PlaylistId,
        tracks: Vec<TrackId>,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.app.add_to_playlist(playlist, tracks);
        cx.notify();
    }

    /// "Add" on a song suggested by smart shuffle: into the playlist (or liked songs)
    /// that plays; if that is not possible, asks which playlist.
    pub fn add_suggested(&mut self, id: TrackId, at: Point<Pixels>, cx: &mut Context<Self>) {
        match self.state().queue.context.clone() {
            PlayContext::Playlist(p) if self.can_edit(&p) => {
                self.app.add_to_playlist(p, vec![id.clone()]);
                self.app.keep_suggested(id);
            }
            PlayContext::SavedTracks => {
                self.app.save_tracks(vec![id.clone()]);
                self.app.keep_suggested(id);
            }
            _ => {
                let Some(track) = self.state().tracks.get(&id).cloned() else {
                    return;
                };
                let kind = MenuKind::Track {
                    track: Box::new(track),
                    from_playlist: None,
                    queue_location: None,
                    picking: true,
                };
                self.open_menu(kind, at, cx);
            }
        }
        cx.notify();
    }

    /// Whether the user may change what is in the playlist.
    pub fn can_edit(&self, id: &PlaylistId) -> bool {
        let playlist = self.state.library.playlist(id);
        playlist.is_some_and(|p| p.collaborative || self.is_owner(p))
    }

    /// Whether the playlist is the user's own, so they may edit it.
    pub fn owns(&self, id: &PlaylistId) -> bool {
        let playlist = self.state.library.playlist(id);
        playlist.is_some_and(|p| self.is_owner(p))
    }

    pub(super) fn is_owner(&self, playlist: &Playlist) -> bool {
        matches!(&self.state.session, SessionStatus::LoggedIn(me) if me.id == playlist.owner.id)
    }

    /// Playlists songs can be added to, with their names.
    pub fn editable_playlists(&self) -> Vec<(PlaylistId, String)> {
        let playlists = self.state.library.playlists.loaded();
        playlists
            .into_iter()
            .flatten()
            .filter(|p| p.collaborative || self.is_owner(p))
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect()
    }

    /// Turns the open playlist menu into the "Delete playlist?" question.
    pub fn ask_delete_playlist(&mut self, id: PlaylistId, cx: &mut Context<Self>) {
        if let Some(m) = self.menu.as_mut() {
            m.kind = MenuKind::DeletePlaylist(id);
            cx.notify();
        }
    }

    /// Takes the playlist out of the library; leaves its page if it is open.
    pub fn delete_playlist(&mut self, id: PlaylistId, cx: &mut Context<Self>) {
        self.menu = None;
        if self.layout.folder_of(&id).is_some() || self.layout.is_pinned(&id) {
            self.edit_layout(
                |l| {
                    l.move_playlist(&id, None);
                    l.unpin(&id);
                },
                cx,
            );
        }
        if *self.route() == Route::Playlist(id.clone()) {
            self.navigate(Route::Home, cx);
        }
        self.app.delete_playlist(id);
        cx.notify();
    }

    pub fn remove_from_playlist(
        &mut self,
        playlist: PlaylistId,
        tracks: Vec<TrackId>,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.app.remove_from_playlist(playlist, tracks);
        cx.notify();
    }
    /// Opens the playlist, loads it whole and shows what is in it more than once.
    pub fn find_duplicates(&mut self, id: PlaylistId, cx: &mut Context<Self>) {
        self.menu = None;
        self.navigate(Route::Playlist(id.clone()), cx);
        self.duplicates = Some(DuplicateSearch::new(id));
        self.follow_duplicates();
        self.load_rest(cx);
        cx.notify();
    }

    pub(super) fn follow_duplicates(&mut self) {
        if let Some(search) = &mut self.duplicates {
            search.follow(&self.state);
        }
    }

    pub fn close_duplicates(&mut self, cx: &mut Context<Self>) {
        self.duplicates = None;
        cx.notify();
    }

    pub fn toggle_duplicate(&mut self, place: usize, cx: &mut Context<Self>) {
        if let Some(search) = &mut self.duplicates {
            search.toggle(place);
            cx.notify();
        }
    }

    pub fn remove_duplicates(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &self.duplicates else {
            return;
        };
        if let Some((seen, places)) = search.picked() {
            self.app
                .remove_places(search.playlist.clone(), seen, places);
            self.close_duplicates(cx);
        }
    }
}
