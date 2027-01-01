//! Saved albums, and followed artists and podcasts: their tabs of the library page, the cards that
//! show them anywhere, and the buttons that save and follow.

use super::home::{section_title, tile, tile_title, TILE};
use super::{load_failed, loading_indicator, message};
use crate::shell_vm::{MenuKind, ShellVm};
use crate::vm::{
    followed_artists, saved_albums, saved_shows, AlbumCard, ArtistCard, CollectionVm, LibraryTab,
    PartStatus, Route,
};
use duckify_components::{Cover, IconName, PillButton, PillStyle};
use duckify_domain::{AlbumId, ArtistId};
use duckify_theme::Theme;
use gpui::{div, prelude::*, AnyElement, App, Div, Entity, MouseButton, SharedString, Stateful};

fn with_menu(card: Stateful<Div>, kind: MenuKind, shell: &Entity<ShellVm>) -> AnyElement {
    let shell = shell.clone();
    card.on_mouse_down(MouseButton::Right, move |e, _, cx| {
        let (kind, pos) = (kind.clone(), e.position);
        shell.update(cx, |s, cx| s.open_menu(kind, pos, cx));
    })
    .into_any_element()
}

/// `list`: an album can be on the screen twice.
pub fn album_tile(list: &str, a: &AlbumCard, shell: &Entity<ShellVm>, t: &Theme) -> AnyElement {
    let (open, id) = (shell.clone(), a.id.clone());
    let card = tile(
        SharedString::from(format!("{list}-{}", a.id)),
        Cover::new(a.id.to_string(), TILE)
            .url(a.cover_url.clone())
            .radius(t.metrics.radius_lg),
        tile_title(a.name.clone(), t),
        a.subtitle.clone(),
        false,
        t,
    )
    .on_click(move |_, _, cx| open.update(cx, |s, cx| s.navigate(Route::Album(id.clone()), cx)));
    with_menu(card, MenuKind::Album(a.id.clone()), shell)
}

/// `list`: an artist can be on the screen twice.
pub fn artist_tile(list: &str, a: &ArtistCard, shell: &Entity<ShellVm>, t: &Theme) -> AnyElement {
    let (open, id) = (shell.clone(), a.id.clone());
    let card = tile(
        SharedString::from(format!("{list}-{}", a.id)),
        Cover::new(a.id.to_string(), TILE)
            .url(a.image_url.clone())
            .radius(TILE / 2.),
        tile_title(a.name.clone(), t),
        duckify_i18n::t("artist.kind"),
        false,
        t,
    )
    .text_center()
    .on_click(move |_, _, cx| open.update(cx, |s, cx| s.navigate(Route::Artist(id.clone()), cx)));
    with_menu(card, MenuKind::Artist(a.id.clone()), shell)
}

/// "Save" on the page of an album, or "Saved"; a podcast is followed.
pub fn save_button(id: AlbumId, saved: bool, shell: &Entity<ShellVm>) -> PillButton {
    let shell = shell.clone();
    let (label, icon) = match (id.is_show(), saved) {
        (false, true) => ("list.saved", IconName::HeartFilled),
        (false, false) => ("list.save", IconName::Heart),
        (true, true) => ("artist.following", IconName::Check),
        (true, false) => ("artist.follow", IconName::Plus),
    };
    PillButton::new("album-save", duckify_i18n::t(label))
        .icon(icon)
        .on_click(move |_, cx| shell.update(cx, |s, cx| s.toggle_album(&id, cx)))
}

/// "Follow" on the page of an artist, or "Following".
pub fn follow_button(id: ArtistId, followed: bool, shell: &Entity<ShellVm>) -> PillButton {
    let shell = shell.clone();
    let (label, icon) = if followed {
        ("artist.following", IconName::Check)
    } else {
        ("artist.follow", IconName::Plus)
    };
    PillButton::new("artist-follow", duckify_i18n::t(label))
        .icon(icon)
        .on_click(move |_, cx| shell.update(cx, |s, cx| s.toggle_follow(&id, cx)))
}

/// Playlists, Albums, Artists, Podcasts.
pub fn tabs(selected: LibraryTab, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    div()
        .flex()
        .gap(t.metrics.space_2)
        .children(LibraryTab::ALL.map(|tab| {
            let shell = shell.clone();
            PillButton::new(
                SharedString::from(format!("library-tab-{tab:?}")),
                tab.label(),
            )
            .compact()
            .style(if tab == selected {
                PillStyle::Primary
            } else {
                PillStyle::Secondary
            })
            .on_click(move |_, cx| shell.update(cx, |s, cx| s.show_library_tab(tab, cx)))
        }))
}

/// "Library (n)" and the tabs.
pub fn library_header(
    count: Option<usize>,
    tab: LibraryTab,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> Div {
    let m = &t.metrics;
    section_title(duckify_i18n::t("home.library"), t)
        .children(count.map(|n| {
            div()
                .text_size(m.text_title)
                .text_color(t.colors.text_muted)
                .child(format!("({n})"))
        }))
        .child(tabs(tab, shell, t).pl(m.space_3))
}

/// The tab with albums, podcasts or artists: how many there are, and the cards.
pub fn tab(
    tab: LibraryTab,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> (Option<usize>, AnyElement) {
    let vm = shell.read(cx);
    let (state, shown) = (vm.state(), vm.library_shown());
    let words = vm.library_words(cx);
    let albums = match tab {
        LibraryTab::Albums => Some((saved_albums(state, &words, shown), "library.no_albums")),
        LibraryTab::Podcasts => Some((saved_shows(state, &words, shown), "library.no_podcasts")),
        LibraryTab::Artists | LibraryTab::Playlists => None,
    };
    if let Some((list, empty)) = albums {
        return grid(list, empty, shell, t, |a| {
            album_tile("lib-album", a, shell, t)
        });
    }
    match followed_artists(state, &words, shown) {
        Some(list) => grid(list, "library.no_artists", shell, t, |a| {
            artist_tile("lib-artist", a, shell, t)
        }),
        None => (None, permission_note(shell, t)),
    }
}

/// Nothing in this tab matches the search.
pub fn not_found(t: &Theme) -> AnyElement {
    message(t, duckify_i18n::t("library.not_found")).into_any_element()
}

fn grid<T>(
    vm: CollectionVm<T>,
    empty: &str,
    shell: &Entity<ShellVm>,
    t: &Theme,
    card: impl Fn(&T) -> AnyElement,
) -> (Option<usize>, AnyElement) {
    let m = &t.metrics;
    let body = match vm.status {
        PartStatus::Loading => {
            return (
                None,
                loading_indicator(t, "collection-loading").into_any_element(),
            )
        }
        PartStatus::Failed => return (None, load_failed(t).px(m.space_6).into_any_element()),
        PartStatus::Ready if vm.total == 0 => message(t, duckify_i18n::t(empty)).into_any_element(),
        PartStatus::Ready if vm.found == 0 => not_found(t),
        PartStatus::Ready => {
            let more = shell.clone();
            div()
                .flex()
                .flex_col()
                .gap(m.space_4)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_start()
                        .gap(m.space_2)
                        .px(m.space_4)
                        .children(vm.cards.iter().map(card)),
                )
                .when(vm.has_more(), |d| {
                    d.child(div().flex().justify_center().child(
                        PillButton::new("library-more", duckify_i18n::t("artist.more")).on_click(
                            move |_, cx| more.update(cx, |s, cx| s.show_more_library(cx)),
                        ),
                    ))
                })
                .into_any_element()
        }
    };
    (Some(vm.total), body)
}

/// Shown instead of the artists while the login does not allow reading them.
fn permission_note(shell: &Entity<ShellVm>, t: &Theme) -> AnyElement {
    let (m, shell) = (&t.metrics, shell.clone());
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(m.space_4)
        .px(m.space_6)
        .child(
            div()
                .text_size(m.text_base)
                .text_color(t.colors.text_muted)
                .child(duckify_i18n::t("library.artists_permission")),
        )
        .child(
            PillButton::new("allow-following", duckify_i18n::t("follow.allow"))
                .style(PillStyle::Primary)
                .on_click(move |_, cx| {
                    shell
                        .read(cx)
                        .app()
                        .allow(duckify_domain::ports::Permission::Following)
                }),
        )
        .into_any_element()
}
