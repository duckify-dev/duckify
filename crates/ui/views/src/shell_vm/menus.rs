//! The context menu: opening, closing and sharing from it.

use super::*;

impl ShellVm {
    pub fn menu(&self) -> Option<&Menu> {
        self.menu.as_ref()
    }

    pub fn open_menu(&mut self, kind: MenuKind, position: Point<Pixels>, cx: &mut Context<Self>) {
        if matches!(kind, MenuKind::Album(_) | MenuKind::Artist(_)) {
            // The menu says whether it is in the library.
            self.app.load_collection();
        }
        self.menu = Some(Menu { kind, position });
        cx.notify();
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    /// Whether the system has its own window for sharing.
    pub fn can_share(cx: &gpui::App) -> bool {
        crate::hook(cx, |h| h.share.clone()).is_some()
    }

    /// Opens the system's share window where the menu was, or at the pointer. If it does
    /// not open, the link is copied instead.
    pub fn share(&mut self, link: ShareLink, window: &mut Window, cx: &mut Context<Self>) {
        let at = self
            .menu
            .take()
            .map_or(window.mouse_position(), |m| m.position);
        cx.notify();
        let Some(open) = crate::hook(cx, |h| h.share.clone()) else {
            return;
        };
        let app = self.app.clone();
        // The system may handle other events before the call returns, and GPUI cannot do
        // that in the middle of this click.
        cx.spawn_in(window, async move |_, cx| {
            let handle = cx.update(|window, _| {
                HasWindowHandle::window_handle(window)
                    .map(|h| h.as_raw())
                    .map_err(|e| e.to_string())
            });
            // The window can be closed by now.
            let Ok(handle) = handle else { return };
            let opened = handle.and_then(|h| open(h, (at.x.into(), at.y.into()), &link));
            if let Err(e) = opened {
                tracing::warn!(error = %e, "the share window did not open");
                let copy = ClipboardItem::new_string(link.url);
                if cx.update(|_, cx| cx.write_to_clipboard(copy)).is_ok() {
                    app.notice(duckify_i18n::t("notice.share_failed"));
                }
            }
        })
        .detach();
    }

    pub fn copy_link(&mut self, link: ShareLink, cx: &mut Context<Self>) {
        self.menu = None;
        cx.write_to_clipboard(ClipboardItem::new_string(link.url));
        self.app.toast(duckify_i18n::t("notice.link_copied"));
        cx.notify();
    }

    /// "Add to playlist" in a track menu: shows the playlist picker in place.
    pub fn pick_playlist(&mut self, cx: &mut Context<Self>) {
        if let Some(Menu {
            kind: MenuKind::Track { picking, .. },
            ..
        }) = self.menu.as_mut()
        {
            *picking = !*picking;
            cx.notify();
        }
    }

    /// Another step of the menu of several songs, in place.
    pub fn show_tracks_step(&mut self, to: TracksStep, cx: &mut Context<Self>) {
        let kind = self.menu.as_mut().map(|m| &mut m.kind);
        if let Some(MenuKind::Tracks { step, .. }) = kind {
            *step = to;
            cx.notify();
        }
    }

    /// Right-click on a song: the menu of all selected ones if it is among them, otherwise
    /// `kind`, its own.
    pub fn open_song_menu(
        &mut self,
        list: &ListId,
        index: usize,
        kind: MenuKind,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.selection.contains(list, index) {
            self.selection.clear();
            return self.open_menu(kind, at, cx);
        }
        let songs = self.selection.songs();
        if songs.len() < 2 {
            return self.open_menu(kind, at, cx);
        }
        let from_playlist = match &list.context {
            PlayContext::Playlist(id) if self.can_edit(id) => Some(id.clone()),
            _ => None,
        };
        let kind = MenuKind::Tracks {
            tracks: Arc::new(songs),
            from_playlist,
            step: TracksStep::Actions,
        };
        self.open_menu(kind, at, cx);
    }

    /// More songs were loaded into a selection of everything than its open menu is about.
    pub fn menu_outgrown(&self) -> bool {
        match self.menu.as_ref().map(|m| &m.kind) {
            Some(MenuKind::Tracks { tracks, .. }) => {
                self.selection.is_all() && self.selection.count() > tracks.len()
            }
            _ => false,
        }
    }

    pub fn grow_menu(&mut self, cx: &mut Context<Self>) {
        if !self.menu_outgrown() {
            return;
        }
        let kind = self.menu.as_mut().map(|m| &mut m.kind);
        if let Some(MenuKind::Tracks { tracks, .. }) = kind {
            *tracks = Arc::new(self.selection.songs());
            cx.notify();
        }
    }
}
