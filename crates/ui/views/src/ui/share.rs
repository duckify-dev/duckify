//! The share and "more" buttons of a page, and sharing by right-click.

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

/// Opens the system's share window at once, or copies the link where there is none.
/// `None` for a list without a link.
pub fn button(
    list: &PlayContext,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> Option<IconButton> {
    let shell = shell.clone();
    let link = ShareLink::list(shell.read(cx).state(), list)?;
    let button = icon_button("page-share", IconName::Share, t);
    Some(button.on_click(move |w, cx| {
        let link = link.clone();
        shell.update(cx, |s, cx| {
            if ShellVm::can_share(cx) {
                s.share(link, w, cx);
            } else {
                s.copy_link(link, cx);
            }
        });
    }))
}

/// The three dots of a page: the same menu as a right-click on what the page shows.
pub fn more_button(list: &PlayContext, shell: &Entity<ShellVm>, t: &Theme) -> Option<IconButton> {
    let shell = shell.clone();
    let kind = match list {
        PlayContext::Album(id) => MenuKind::Album(id.clone()),
        PlayContext::Artist(id) => MenuKind::Artist(id.clone()),
        PlayContext::Playlist(id) => MenuKind::Playlist(id.clone()),
        _ => return None,
    };
    let button = icon_button("page-more", IconName::More, t);
    Some(button.on_click(move |w, cx| {
        let at = w.mouse_position();
        shell.update(cx, |s, cx| s.open_menu(kind.clone(), at, cx));
    }))
}

fn icon_button(id: &'static str, icon: IconName, t: &Theme) -> IconButton {
    let m = &t.metrics;
    IconButton::new(id, icon)
        .size(m.pill_height)
        .icon_size(m.icon_md)
        .color(t.colors.text_muted)
}
