//! Ekran pretrage: pesme, albumi i plejliste, podkasti, izvođači.

use super::{loading_indicator, message, section_label, track_list};
use crate::shell_vm::{MenuKind, ShellVm};
use crate::vm::{FailureText, SearchItem, SearchVm};
use duckify_app::{PlayContext, RecentSearch};
use duckify_components::{Cover, Icon, IconButton, IconName, PillButton, TextField};
use duckify_theme::Theme;
use gpui::{
    deferred, div, point, prelude::*, px, App, BoxShadow, Div, Entity, FocusHandle, FontWeight,
    MouseButton, Pixels, SharedString,
};

/// Height of an artist chip.
const ARTIST_CHIP: Pixels = px(34.);

/// A row of the recent searches, and its cover.
const RECENT_ROW: Pixels = px(48.);
const RECENT_COVER: Pixels = px(36.);
/// How many of them fit without scrolling; the half shows that there are more.
const RECENT_ROWS: f32 = 7.5;

/// One recent search: a click opens it again, the cross takes it off the list.
fn recent_row(
    item: &SearchItem,
    field: &Entity<TextField>,
    page: &FocusHandle,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> impl IntoElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let cover = match &item.found {
        RecentSearch::Query(_) => div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(RECENT_COVER)
            .rounded(RECENT_COVER / 2.)
            .bg(c.fill)
            .child(
                Icon::new(IconName::Search)
                    .size(m.icon_sm)
                    .color(c.text_muted),
            )
            .into_any_element(),
        found => {
            let cover = Cover::new(item.key.clone(), RECENT_COVER).url(item.cover_url.clone());
            match found {
                RecentSearch::Artist(_) => cover.radius(RECENT_COVER / 2.),
                _ => cover,
            }
            .into_any_element()
        }
    };
    let (open, field, page) = (shell.clone(), field.clone(), page.clone());
    let found = item.found.clone();
    let (forget, forgotten) = (shell.clone(), item.found.clone());
    let hover = c.hover;
    div()
        .id(SharedString::from(format!("recent-{}", item.key)))
        .flex()
        .items_center()
        .gap(m.space_3)
        .flex_none()
        .h(RECENT_ROW)
        .px(m.space_3)
        .rounded(m.radius_inner - m.space_2)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(move |_, window, cx| {
            // Leaving the field closes the list.
            page.focus(window, cx);
            if let RecentSearch::Query(q) = &found {
                field.update(cx, |f, cx| f.set_text(q.clone(), cx));
            }
            open.update(cx, |s, cx| s.open_found(found.clone(), cx))
        })
        .child(cover)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(1.))
                .min_w(Pixels::ZERO)
                .child(
                    div()
                        .truncate()
                        .text_size(m.text_small)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text)
                        .child(item.name.clone()),
                )
                .when(!item.subtitle.is_empty(), |d| {
                    d.child(
                        div()
                            .truncate()
                            .text_size(m.text_xs)
                            .text_color(c.text_muted)
                            .child(item.subtitle.clone()),
                    )
                }),
        )
        .child(
            IconButton::new("forget", IconName::Close)
                .on_click(move |_, cx| forget.read(cx).app().forget_search(forgotten.clone())),
        )
}

/// The recent searches in a small list under the search field. It is open as long as the
/// field is focused, so a press in it must not take the focus.
pub fn recent_list(
    recent: &[RecentSearch],
    field: &Entity<TextField>,
    page: &FocusHandle,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> impl IntoElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let (clear, hover) = (shell.clone(), c.text);
    let rows = recent
        .iter()
        .map(|found| recent_row(&SearchItem::recent(found), field, page, shell, t));
    deferred(
        div()
            .absolute()
            .top(m.search_height + m.space_2)
            .left_0()
            .w_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .flex()
            .flex_col()
            .gap(m.space_1)
            .p(m.space_2)
            .rounded(m.radius_inner)
            .border_1()
            .border_color(c.bar_border)
            .bg(c.raised)
            .shadow(vec![BoxShadow {
                color: c.bar_shadow,
                offset: point(px(0.), px(8.)),
                blur_radius: px(24.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(m.space_3)
                    .py(m.space_1)
                    .child(section_label(t, duckify_i18n::t("search.recent")))
                    .child(
                        section_label(t, duckify_i18n::t("search.clear_recent"))
                            .id("clear-recent")
                            .cursor_pointer()
                            .hover(move |s| s.text_color(hover))
                            .on_click(move |_, _, cx| clear.read(cx).app().clear_recent_searches()),
                    ),
            )
            .child(
                div()
                    .id("recent-searches")
                    .flex()
                    .flex_col()
                    .max_h(RECENT_ROW * RECENT_ROWS)
                    .overflow_y_scroll()
                    .children(rows),
            ),
    )
    .with_priority(1)
}

/// Cards of albums, playlists or podcasts that were found.
fn found_cards(items: &[SearchItem], shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    let hover = c.hover;
    div()
        .flex()
        .flex_wrap()
        .gap(m.space_4)
        .children(items.iter().map(|item| {
            let (key, name, sub, url) = (
                item.key.clone(),
                item.name.clone(),
                item.subtitle.clone(),
                item.cover_url.clone(),
            );
            let found = item.found.clone();
            let (shell, menu) = (shell.clone(), shell.clone());
            let clicked = item.found.clone();
            div()
                .id(SharedString::from(format!("res-{key}")))
                .flex()
                .items_center()
                .gap(m.space_3)
                .w(px(260.))
                .p(m.space_3)
                .rounded(m.radius_lg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(move |_, _, cx| shell.update(cx, |s, cx| s.open_found(found.clone(), cx)))
                .on_mouse_down(MouseButton::Right, move |e, _, cx| {
                    let kind = match &clicked {
                        RecentSearch::Album(a) => Some(MenuKind::Album(a.id.clone())),
                        RecentSearch::Playlist(p) => {
                            super::share::playlist_menu(menu.read(cx).state(), &p.id)
                        }
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        menu.update(cx, |s, cx| s.open_menu(kind, e.position, cx));
                    }
                })
                .child(Cover::new(key, m.row_cover + m.space_4).url(url))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.text)
                                .child(name),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(m.text_small)
                                .text_color(c.text_muted)
                                .child(sub),
                        ),
                )
        }))
}

/// Why the search failed. While Spotify would refuse it anyway, there is no button but the
/// time when it can be repeated.
fn failed(failure: &FailureText, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    let shell = shell.clone();
    div()
        .flex()
        .flex_col()
        .items_center()
        .text_center()
        .gap(m.space_3)
        .py(m.space_8)
        .text_size(m.text_base)
        .child(
            Icon::new(IconName::Warning)
                .size(m.icon_button)
                .color(c.text_muted),
        )
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(c.text)
                .child(failure.reason.clone()),
        )
        .child(match &failure.when {
            Some(when) => div()
                .text_color(c.text_muted)
                .child(when.clone())
                .into_any_element(),
            None => PillButton::new("search-again", duckify_i18n::t("search.again"))
                .on_click(move |_, cx| shell.read(cx).app().search_again())
                .into_any_element(),
        })
}

pub fn render(vm: &SearchVm, shell: &Entity<ShellVm>, t: &Theme, cx: &App) -> impl IntoElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let mut col = div()
        .flex()
        .flex_col()
        .gap(m.space_4)
        .px(m.gap)
        .py(m.space_6);
    if vm.loading {
        col = col.child(loading_indicator(t, "search-loading"));
    }
    if let Some(failure) = &vm.failure {
        return col.child(failed(failure, shell, t));
    }
    if let Some(msg) = vm.empty_message() {
        return col.child(message(t, msg));
    }
    if !vm.rows.is_empty() {
        // Only a link finds an episode, and nothing else with it.
        let episode = vm.tracks.iter().all(|t| t.id.is_episode());
        let label = if episode {
            "search.episode"
        } else {
            "search.tracks"
        };
        col = col
            .child(section_label(t, duckify_i18n::t(label)))
            .child(track_list::rows(
                "search",
                &vm.rows,
                &vm.tracks,
                PlayContext::None,
                shell,
                t,
                cx,
            ));
    }
    if !vm.items.is_empty() {
        col = col
            .child(section_label(t, duckify_i18n::t("search.albums_playlists")))
            .child(found_cards(&vm.items, shell, t));
    }
    if !vm.podcasts.is_empty() {
        col = col
            .child(section_label(t, duckify_i18n::t("search.podcasts")))
            .child(found_cards(&vm.podcasts, shell, t));
    }
    if !vm.artists.is_empty() {
        col = col
            .child(section_label(t, duckify_i18n::t("search.artists")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(m.space_3)
                    .children(vm.artists.iter().map(|a| {
                        let (shell, hover) = (shell.clone(), c.card_hover);
                        let found = RecentSearch::Artist(a.clone());
                        let (menu, kind) = (shell.clone(), MenuKind::Artist(a.id.clone()));
                        div()
                            .id(SharedString::from(format!("res-artist-{}", a.id)))
                            .on_mouse_down(MouseButton::Right, move |e, _, cx| {
                                let (kind, pos) = (kind.clone(), e.position);
                                menu.update(cx, |s, cx| s.open_menu(kind, pos, cx));
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(move |_, _, cx| {
                                shell.update(cx, |s, cx| s.open_found(found.clone(), cx))
                            })
                            .px(m.space_4)
                            .h(ARTIST_CHIP)
                            .flex()
                            .items_center()
                            .rounded(m.control_radius(ARTIST_CHIP))
                            .bg(c.fill)
                            .text_size(m.text_base)
                            .text_color(c.text)
                            .child(a.name.clone())
                    })),
            );
    }
    col
}
