//! Ekran pretrage: pesme, albumi i plejliste, izvođači.

use super::{loading_indicator, message, section_label, track_list};
use crate::shell_vm::ShellVm;
use crate::vm::{SearchItem, SearchVm};
use duckify_app::{PlayContext, RecentSearch};
use duckify_components::{Cover, Icon, IconButton, IconName, PillButton, TextField};
use duckify_theme::Theme;
use gpui::{div, prelude::*, px, Entity, FontWeight, Pixels, SharedString};

/// Height of an artist chip.
const ARTIST_CHIP: Pixels = px(34.);

/// One recent search: a click opens it again, the cross takes it off the list.
fn recent_row(
    item: &SearchItem,
    field: &Entity<TextField>,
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
            .size(m.row_cover)
            .rounded(m.row_cover / 2.)
            .bg(c.fill)
            .child(
                Icon::new(IconName::Search)
                    .size(m.icon_sm)
                    .color(c.text_muted),
            )
            .into_any_element(),
        found => {
            let cover = Cover::new(item.key.clone(), m.row_cover).url(item.cover_url.clone());
            match found {
                RecentSearch::Artist(_) => cover.radius(m.row_cover / 2.),
                _ => cover,
            }
            .into_any_element()
        }
    };
    let (open, field, found) = (shell.clone(), field.clone(), item.found.clone());
    let (forget, forgotten) = (shell.clone(), item.found.clone());
    let hover = c.hover;
    div()
        .id(SharedString::from(format!("recent-{}", item.key)))
        .flex()
        .items_center()
        .gap(m.space_4)
        .h(m.row_height)
        .px(m.space_3)
        .rounded(m.radius_lg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(move |_, _, cx| {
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
                .gap(px(2.))
                .min_w(Pixels::ZERO)
                .child(
                    div()
                        .truncate()
                        .text_size(m.text_base)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text)
                        .child(item.name.clone()),
                )
                .when(!item.subtitle.is_empty(), |d| {
                    d.child(
                        div()
                            .truncate()
                            .text_size(m.text_small)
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

pub fn render(
    vm: &SearchVm,
    field: &Entity<TextField>,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> impl IntoElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let mut col = div().flex().flex_col().gap(m.space_4).p(m.space_6);
    if vm.loading {
        col = col.child(loading_indicator(t, "search-loading"));
    }
    if vm.error.is_some() {
        col = col.child(super::load_failed(t));
    }
    if let Some(msg) = vm.empty_message() {
        return col.child(message(t, msg));
    }
    if !vm.recent.is_empty() {
        let clear = shell.clone();
        return col
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(section_label(t, duckify_i18n::t("search.recent")))
                    .child(
                        PillButton::new("clear-recent", duckify_i18n::t("search.clear_recent"))
                            .compact()
                            .on_click(move |_, cx| clear.read(cx).app().clear_recent_searches()),
                    ),
            )
            .child(
                div().flex().flex_col().children(
                    vm.recent
                        .iter()
                        .map(|item| recent_row(item, field, shell, t)),
                ),
            );
    }
    if !vm.rows.is_empty() {
        col = col
            .child(section_label(t, duckify_i18n::t("search.tracks")))
            .child(track_list::rows(
                "search",
                &vm.rows,
                &vm.tracks,
                PlayContext::None,
                shell,
                t,
            ));
    }
    if !vm.items.is_empty() {
        let hover = c.hover;
        col = col
            .child(section_label(t, duckify_i18n::t("search.albums_playlists")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(m.space_4)
                    .children(vm.items.iter().map(|item| {
                        let (key, name, sub, url) = (
                            item.key.clone(),
                            item.name.clone(),
                            item.subtitle.clone(),
                            item.cover_url.clone(),
                        );
                        let found = item.found.clone();
                        let shell = shell.clone();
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
                            .on_click(move |_, _, cx| {
                                shell.update(cx, |s, cx| s.open_found(found.clone(), cx))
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
                    })),
            );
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
                        div()
                            .id(SharedString::from(format!("res-artist-{}", a.id)))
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
