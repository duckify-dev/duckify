//! The share button of a page, and sharing by right-click.

use crate::shell_vm::{MenuKind, ShellVm};
use crate::vm::ShareLink;
use duckify_app::{AppState, PlayContext};
use duckify_components::{IconButton, IconName};
use duckify_domain::PlaylistId;
use duckify_theme::Theme;
use gpui::{App, Entity};

/// The right-click menu of a playlist that may not be in the library: it can then only
/// be shared.
pub fn playlist_menu(s: &AppState, id: &PlaylistId) -> Option<MenuKind> {
    let mut library = s.library.playlists.loaded().into_iter().flatten();
    if library.any(|p| p.id == *id) {
        return Some(MenuKind::Playlist(id.clone()));
    }
    ShareLink::playlist(s, id).map(MenuKind::Share)
}

/// Opens a menu with "Share" and "Copy link"; `None` for a list without a link.
pub fn button(
    list: &PlayContext,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> Option<IconButton> {
    let m = &t.metrics;
    let shell = shell.clone();
    let link = ShareLink::list(shell.read(cx).state(), list)?;
    Some(
        IconButton::new("page-share", IconName::Share)
            .size(m.pill_height)
            .icon_size(m.icon_md)
            .color(t.colors.text_muted)
            .on_click(move |w, cx| {
                let (at, kind) = (w.mouse_position(), MenuKind::Share(link.clone()));
                shell.update(cx, |s, cx| s.open_menu(kind, at, cx));
            }),
    )
}
