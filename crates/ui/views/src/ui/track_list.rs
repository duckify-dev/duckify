//! Ekran liste pesama: zaglavlje sa omotom i dugmićima, zatim redovi.

use super::selection::{ListId, Pick};
use super::track_drag::{song_in_row, DraggedTrack};
use super::{collection, links, loading_indicator, lock, message};
use crate::shell_vm::{MenuKind, ShellVm};
use crate::vm::{ListView, Sort, SortBy, TrackListVm};
use duckify_app::PlayContext;
use duckify_components::{
    behind, columns, Cover, DragPreview, DragScroll, DropSlot, IconButton, IconName, PillButton,
    PillStyle, TextField, TrackRow, TrackRowData,
};
use duckify_domain::Track;
use duckify_theme::Theme;
use gpui::{
    div, ease_out_quint, list, prelude::*, px, Animation, AnimationExt, AnyElement, App, Axis, Div,
    Entity, FocusHandle, Focusable, FontWeight, ListState, MouseButton, Pixels, SharedString,
    Window,
};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Na stranici albuma sve pesme imaju isti album, pa se kolona izostavlja.
fn show_album(context: &PlayContext) -> bool {
    !matches!(context, PlayContext::Album(_))
}

/// Natpis kolone. Klik na nju ređa listu, ako lista to može (`order`).
fn column_label(
    by: SortBy,
    order: Option<(Option<Sort>, &Entity<ShellVm>)>,
    t: &Theme,
) -> AnyElement {
    let Some((now, shell)) = order else {
        return div().child(by.label()).into_any_element();
    };
    let (shell, text) = (shell.clone(), t.colors.text);
    let used = now.filter(|s| s.by == by);
    div()
        .id(SharedString::from(format!("sort-{by:?}")))
        .flex()
        .gap(t.metrics.space_1)
        .cursor_pointer()
        .hover(move |s| s.text_color(text))
        .when(used.is_some(), |d| d.text_color(t.colors.accent_text))
        .on_click(move |_, _, cx| {
            shell.update(cx, |s, cx| s.sort_list(Sort::clicked(now, by), cx));
        })
        .child(by.label())
        .children(used.map(Sort::arrow))
        .into_any_element()
}

/// Width of the open search field.
const SEARCH_WIDTH: Pixels = px(280.);

/// The search of the page is a field, not only its icon.
fn search_open(field: &Entity<TextField>, window: &Window, cx: &App) -> bool {
    !field.read(cx).text().is_empty() || field.focus_handle(cx).is_focused(window)
}

/// The search of the page: an icon that opens into the field. Enter leaves the field and
/// keeps the search. The first Escape clears it, the next one leaves. Left without a
/// text, the field closes.
pub(super) fn page_search(
    shell: &Entity<ShellVm>,
    focus: &FocusHandle,
    t: &Theme,
    window: &Window,
    cx: &App,
) -> Option<AnyElement> {
    let m = &t.metrics;
    let field = shell.read(cx).list_search()?.clone();
    if !search_open(&field, window, cx) {
        let handle = field.focus_handle(cx);
        let icon = IconButton::new("page-search", IconName::Search)
            .size(m.search_height)
            .icon_size(m.icon_md)
            .color(t.colors.text)
            .on_click(move |window, cx| handle.focus(window, cx));
        return Some(icon.into_any_element());
    }
    let (typed, focus) = (field.clone(), focus.clone());
    let open = div()
        .w(SEARCH_WIDTH)
        .min_w(Pixels::ZERO)
        .capture_key_down(move |e, window, cx| {
            let empty = typed.read(cx).text().is_empty();
            let key = e.keystroke.key.as_str();
            if key == "enter" || (key == "escape" && empty) {
                cx.stop_propagation();
                focus.focus(window, cx);
            }
        })
        .child(field);
    if cx.reduce_motion() {
        return Some(open.into_any_element());
    }
    let closed = m.search_height;
    let opening = Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint());
    let open = open.with_animation("page-search-open", opening, move |d, v| {
        d.w(closed + (SEARCH_WIDTH - closed) * v)
    });
    Some(open.into_any_element())
}

/// Least room for the search and the order next to the other buttons. With less they
/// go under them. It does not depend on the search being open, so nothing jumps then.
const TOOLS_WIDTH: Pixels = px(210.);

/// A page narrower than this has the buttons under the cover.
const NARROW: Pixels = px(640.);

/// Search and order of the playlist or podcast, at the end of the row with its buttons.
fn tools(
    vm: &TrackListVm,
    shell: &Entity<ShellVm>,
    focus: &FocusHandle,
    t: &Theme,
    window: &Window,
    cx: &App,
) -> Div {
    let m = &t.metrics;
    let menu = shell.clone();
    let open_menu = move |window: &mut Window, cx: &mut App| {
        let at = window.mouse_position();
        menu.update(cx, |s, cx| s.open_menu(MenuKind::SortList, at, cx));
    };
    let field = shell.read(cx).list_search();
    let order = if field.is_some_and(|f| search_open(f, window, cx)) {
        // The field needs the room.
        IconButton::new("list-sort-icon", IconName::Sort)
            .size(m.search_height)
            .icon_size(m.icon_md)
            .color(t.colors.text)
            .pressed(vm.view.sort.is_some())
            .on_click(open_menu)
            .into_any_element()
    } else {
        let label = match vm.view.sort {
            Some(sort) if sort.by == SortBy::Added && vm.context.is_podcast() => {
                format!("{} {}", duckify_i18n::t("list.sort_released"), sort.arrow())
            }
            Some(sort) => format!("{} {}", sort.by.label(), sort.arrow()),
            None => duckify_i18n::t("list.sort_own"),
        };
        PillButton::new("list-sort", label)
            .icon(IconName::Sort)
            .compact()
            .on_click(open_menu)
            .into_any_element()
    };
    div()
        .flex()
        .flex_grow(1.)
        .flex_basis(TOOLS_WIDTH)
        .min_w(Pixels::ZERO)
        .items_center()
        .justify_end()
        .gap(m.space_3)
        .children(page_search(shell, focus, t, window, cx))
        .child(order)
}

/// Zaglavlje kolona (#, Naslov, Album, Trajanje).
fn column_header(
    show_album: bool,
    order: Option<(Option<Sort>, &Entity<ShellVm>)>,
    t: &Theme,
) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(m.space_3)
        .h(m.row_height - m.space_3 * 1.5)
        .px(m.space_3)
        .border_b_1()
        .border_color(c.separator)
        .text_size(m.text_xs)
        .text_color(c.text_muted)
        .child(
            div()
                .w(columns::NUMBER)
                .flex_none()
                .flex()
                .justify_end()
                .child("#"),
        )
        .child(
            div()
                .flex_grow(columns::TITLE_GROW)
                .flex_basis(Pixels::ZERO)
                .flex()
                .child(column_label(SortBy::Title, order, t)),
        )
        .when(show_album, |d| {
            d.child(
                div()
                    .flex_grow(columns::ALBUM_GROW)
                    .flex_basis(Pixels::ZERO)
                    .child(duckify_i18n::t("list.col_album")),
            )
        })
        .child(div().w(columns::LIKE).flex_none())
        .child(
            div()
                .w(columns::DURATION)
                .flex_none()
                .flex()
                .justify_end()
                .child(column_label(SortBy::Duration, order, t)),
        )
}

/// What playing song `i` puts in the queue, and where it starts: the list it is in, or
/// only that song when they just stand together, as search results do. Autoplay goes on
/// from there.
fn to_play<'a>(tracks: &'a [Track], i: usize, context: &PlayContext) -> (&'a [Track], usize) {
    match (context, tracks.get(i)) {
        (PlayContext::None, Some(track)) => (std::slice::from_ref(track), 0),
        _ => (tracks, i),
    }
}

/// Jedan red sa akcijama (dupli klik pušta, srce menja omiljene).
fn track_row(
    id_prefix: &'static str,
    i: usize,
    row: &TrackRowData,
    tracks: &Arc<Vec<Track>>,
    context: &PlayContext,
    shell: &Entity<ShellVm>,
    cx: &App,
) -> TrackRow {
    let (s1, s2, s3, s4) = (shell.clone(), shell.clone(), shell.clone(), shell.clone());
    let list = ListId {
        part: id_prefix,
        context: context.clone(),
    };
    let selected = shell.read(cx).selection().contains(&list, i);
    let menu_list = list.clone();
    let (tr, ctx) = (tracks.clone(), context.clone());
    let id = tracks.get(i).map(|t| t.id.clone());
    let track = tracks.get(i).cloned();
    let from_playlist = match context {
        PlayContext::Playlist(p) => Some(p.clone()),
        _ => None,
    };
    let line = TrackRow::new((id_prefix, i), row.clone())
        .show_album(show_album(context))
        .selected(selected)
        .on_pick(move |keys, _, cx| {
            let pick = Pick::from_modifiers(keys, cx);
            s4.update(cx, |s, cx| s.pick_song(&list, i, pick, cx));
        })
        .on_play(move |_, cx| {
            let (songs, start) = to_play(&tr, i, &ctx);
            s1.read(cx).play(songs, start, ctx.clone())
        })
        .on_menu(move |pos, _, cx| {
            if let Some(track) = track.clone() {
                let kind = MenuKind::Track {
                    track: Box::new(track),
                    from_playlist: from_playlist.clone(),
                    queue_location: None,
                    picking: false,
                };
                s3.update(cx, |s, cx| s.open_song_menu(&menu_list, i, kind, pos, cx));
            }
        });
    match id.filter(|id| !id.is_episode()) {
        Some(id) => line.on_like(move |_, cx| s2.update(cx, |s, cx| s.toggle_like(id.clone(), cx))),
        None => line,
    }
}

/// Redovi pesama sa zaglavljem kolona, svi odjednom; za kratke liste (pretraga).
pub fn rows(
    id_prefix: &'static str,
    rows: &[TrackRowData],
    tracks: &Arc<Vec<Track>>,
    context: PlayContext,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    let list = ListId {
        part: id_prefix,
        context: context.clone(),
    };
    shell
        .read(cx)
        .selection()
        .follow(&list, &ListView::default(), tracks, false);
    div()
        .flex()
        .flex_col()
        .child(column_header(show_album(&context), None, t).mb(t.metrics.space_2))
        .children(
            rows.iter()
                .enumerate()
                .map(|(i, row)| track_row(id_prefix, i, row, tracks, &context, shell, cx)),
        )
        .into_any_element()
}

/// Gornji deo ekrana: veliki omot, naslov, Pusti / Nasumično.
fn hero(
    vm: &TrackListVm,
    shell: &Entity<ShellVm>,
    focus: &FocusHandle,
    t: &Theme,
    window: &Window,
    cx: &App,
) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    let tools = (vm.findable && vm.error.is_none()).then(|| tools(vm, shell, focus, t, window, cx));
    let podcast = vm.context.is_podcast();
    let waits = vm.waits.map(|(loaded, total)| {
        let key = if podcast {
            "list.loading_episodes"
        } else {
            "list.loading_rest"
        };
        duckify_i18n::tf(key, &[("n", &loaded), ("total", &total)])
    });

    let (s_play, s_shuffle) = (shell.clone(), shell.clone());
    let (tr1, tr2) = (vm.tracks.clone(), vm.tracks.clone());
    let (ctx1, ctx2) = (vm.context.clone(), vm.context.clone());
    let playlist = match &vm.context {
        PlayContext::Playlist(p) => Some(p.clone()),
        _ => None,
    };
    let own = playlist.filter(|id| shell.read(cx).owns(id));
    let edit = own.map(|id| {
        let shell = shell.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            // The window would take the focus from the name field.
            cx.stop_propagation();
            shell.update(cx, |s, cx| s.edit_playlist(id.clone(), window, cx));
        }
    });
    let cover_radius = m.radius_inner;
    let cover: gpui::AnyElement = if vm.context == PlayContext::SavedTracks {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(m.header_cover)
            .rounded(cover_radius)
            .bg(gpui::linear_gradient(
                135.,
                gpui::linear_color_stop(c.accent, 0.),
                gpui::linear_color_stop(c.accent_text, 1.),
            ))
            .child(behind(
                c.accent.blend(c.accent_text.opacity(0.5)),
                cover_radius,
            ))
            .child(
                duckify_components::Icon::new(IconName::HeartFilled)
                    .size(px(72.))
                    .color(gpui::white()),
            )
            .into_any_element()
    } else {
        Cover::new(vm.cover_seed.clone(), m.header_cover)
            .url(vm.cover_url.clone())
            .radius(cover_radius)
            .into_any_element()
    };
    let mut actions = Some(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(m.space_3)
            .child(
                PillButton::new("list-play", duckify_i18n::t("list.play"))
                    .icon(IconName::Play)
                    .style(PillStyle::Primary)
                    .on_click(move |_, cx| s_play.read(cx).play_from_start(&tr1, ctx1.clone())),
            )
            .when(!podcast, |d| {
                d.child(
                    PillButton::new("list-shuffle", duckify_i18n::t("list.shuffle"))
                        .icon(IconName::Shuffle)
                        .on_click(move |_, cx| {
                            let s = s_shuffle.read(cx);
                            s.app().shuffle_on();
                            s.play_from_start(&tr2, ctx2.clone());
                        }),
                )
            })
            .children(match (&vm.context, vm.saved) {
                (PlayContext::Album(id), Some(saved)) => {
                    Some(collection::save_button(id.clone(), saved, shell))
                }
                _ => None,
            })
            .children(super::share::button(&vm.context, shell, t, cx))
            .children(super::share::more_button(&vm.context, shell, t))
            .children(tools),
    );
    // Next to the cover there is no room for the buttons: they go under it.
    let vm_shell = shell.read(cx);
    let side = vm_shell.queue_open() || vm_shell.devices_menu().is_some();
    let taken = m.sidebar_width + if side { m.queue_width } else { Pixels::ZERO };
    let narrow = window.viewport_size().width - taken < NARROW;
    let about = div()
        .flex()
        .items_end()
        .gap(m.space_6 + m.space_3)
        .child(
            div()
                .id("list-cover")
                .relative()
                .child(cover)
                .when_some(edit.clone(), |d, edit| d.cursor_pointer().on_click(edit)),
        )
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(Pixels::ZERO)
                .gap(m.space_2 + m.space_1)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(m.space_2)
                        .text_size(m.text_xs)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_muted)
                        .when(vm.private, |d| d.child(lock(t)))
                        .child(vm.kind.clone()),
                )
                .child(
                    div()
                        .id("list-title")
                        .text_size(m.text_display)
                        .font_weight(FontWeight::BOLD)
                        .text_color(c.text)
                        .truncate()
                        .when_some(edit.clone(), |d, edit| d.cursor_pointer().on_click(edit))
                        .child(vm.title.clone()),
                )
                .when(!vm.artists.is_empty(), |d| {
                    d.child(
                        links::artists("list-artists", &vm.artists, shell, t)
                            .text_size(m.text_base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_muted),
                    )
                })
                .children(vm.description.clone().map(|text| {
                    div()
                        .text_size(m.text_base)
                        .text_color(c.text_muted)
                        .line_clamp(2)
                        .child(text)
                }))
                .child(
                    div()
                        .text_size(m.text_base)
                        .text_color(c.text_muted)
                        .truncate()
                        .child(match waits {
                            Some(waits) => format!("{} · {waits}", vm.subtitle),
                            None => vm.subtitle.to_string(),
                        }),
                )
                .when_some(actions.take_if(|_| !narrow), |d, actions| {
                    d.child(actions.mt(m.space_4))
                }),
        );
    let card = div()
        .relative()
        .flex()
        .flex_col()
        .gap(m.space_4)
        .p(m.space_6)
        .rounded(m.radius_xl)
        .bg(c.card)
        .border(t.panel_border())
        .border_color(c.card_border)
        // Soft palette wash behind the playlist cover and title.
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(m.radius_xl)
                .bg(gpui::linear_gradient(
                    110.,
                    gpui::linear_color_stop(
                        gpui::Hsla {
                            a: 0.82,
                            ..c.header_tint
                        },
                        0.,
                    ),
                    gpui::linear_color_stop(
                        gpui::Hsla {
                            a: 0.12,
                            ..c.header_tint
                        },
                        1.,
                    ),
                )),
        )
        .child(about)
        .children(actions.map(|actions| actions.relative()));
    div().px(m.gap).pt(m.page_top()).child(card)
}

/// The songs of an open playlist or album, or Liked Songs.
const PAGE_LIST: &str = "track";

/// How many rows before the end the next page is requested.
const LOAD_AHEAD: usize = 20;

/// Broj stavki virtuelne liste: zaglavlje + jedan po redu.
pub fn item_count(vm: &TrackListVm) -> usize {
    1 + if vm.error.is_some() || vm.loading {
        0
    } else {
        vm.rows.len()
    }
}

/// Lista pesama koja crta samo vidljive redove. Stavka 0 je zaglavlje (omot,
/// naslov, kolone), ostale su redovi. Stanje (`ListState`) drži Shell.
pub fn render(
    vm: Rc<TrackListVm>,
    state: &ListState,
    shell: &Entity<ShellVm>,
    focus: &FocusHandle,
    t: &Theme,
    window: &mut Window,
    cx: &App,
) -> impl IntoElement {
    let m = t.metrics.clone();
    let (shell, focus, t) = (shell.clone(), focus.clone(), t.clone());
    let drag = shell.read(cx).track_drag().clone();
    let held = drag.update(&vm, state, m.bar_clearance(), window, cx);
    let id = ListId {
        part: PAGE_LIST,
        context: vm.context.clone(),
    };
    let selection = shell.read(cx).selection();
    let more = vm.more.is_some() || vm.waits.is_some();
    if selection.follow(&id, &vm.view, &vm.tracks, more) {
        // Everything is selected, also what is not here yet. A searched or sorted list
        // loads whole anyway.
        if let Some(src) = &vm.more {
            shell.read(cx).app().load_whole(src.clone());
        }
    }
    if shell.read(cx).menu_outgrown() {
        let shell = shell.clone();
        window.on_next_frame(move |_, cx| shell.update(cx, |s, cx| s.grow_menu(cx)));
    }
    // Places in an older copy of the list say nothing about the playlist, and neither do
    // those among found or sorted songs.
    let movable = !vm.refreshing
        && vm.view.is_plain()
        && matches!(&vm.context, PlayContext::Playlist(id) if shell.read(cx).can_edit(id));
    let (drop_shell, drop_out_shell) = (shell.clone(), shell.clone());
    let rows = list(state.clone(), move |i, window, cx| {
        let m = &t.metrics;
        if i == 0 {
            let below = if vm.error.is_some() {
                super::load_failed(&t)
                    .justify_center()
                    .py(m.space_8)
                    .into_any_element()
            } else if vm.loading {
                loading_indicator(&t, "track-list-loading").into_any_element()
            } else if vm.rows.is_empty() {
                // It may still be among the songs that are not here yet.
                let text = match (vm.view.searches(), vm.waits) {
                    (_, Some(_)) => "list.searching",
                    (true, None) if vm.context.is_podcast() => "list.episode_not_found",
                    (true, None) => "list.not_found",
                    (false, None) => "list.empty",
                };
                message(&t, duckify_i18n::t(text)).into_any_element()
            } else {
                let order = vm.findable.then_some((vm.view.sort, &shell));
                column_header(show_album(&vm.context), order, &t).into_any_element()
            };
            // Stavke liste ne dobijaju širinu same od sebe: w_full da zaglavlje
            // i kolone idu do desne ivice kao i redovi.
            // Blok (ne flex) kao i omotač reda: deca se rastežu do pune širine.
            return div()
                .w_full()
                .child(hero(&vm, &shell, &focus, &t, window, cx).w_full())
                .child(
                    // Top of the rounded card that holds the rows.
                    div().w_full().px(m.gap).pt(m.gap).child(
                        div()
                            .w_full()
                            .px(m.space_4)
                            .pt(m.space_3)
                            .bg(t.colors.card)
                            .border_color(t.colors.card_border)
                            .border_t(t.panel_border())
                            .border_x(t.panel_border())
                            .child(behind(t.colors.card, Pixels::ZERO))
                            .when(vm.rows.is_empty(), |d| {
                                d.pb(m.space_3)
                                    .rounded(m.radius_xl)
                                    .border_b(t.panel_border())
                            })
                            .when(!vm.rows.is_empty(), |d| {
                                d.rounded_t(m.radius_xl).pb(m.space_2)
                            })
                            .child(below),
                    ),
                )
                .into_any_element();
        }
        let row = i - 1;
        // Near the end of what is loaded: ask for the next page (deduplicated).
        if let Some(src) = vm
            .more
            .as_ref()
            .filter(|_| row + LOAD_AHEAD >= vm.rows.len())
        {
            shell.read(cx).app().load_more(src.clone());
        }
        if row >= vm.rows.len() {
            return div().into_any_element();
        }
        let last = row + 1 == vm.rows.len();
        let content = match song_in_row(row, held.as_ref()) {
            Some(i) => {
                let Some(data) = vm.rows.get(i) else {
                    return div().into_any_element();
                };
                // Songs count from where they stand now.
                let mut data = data.clone();
                data.number = row + 1;
                let line = track_row(PAGE_LIST, i, &data, &vm.tracks, &vm.context, &shell, cx);
                if movable {
                    grabbed(i, line, &data, &vm, &shell, &t).into_any_element()
                } else {
                    line.into_any_element()
                }
            }
            None => DropSlot::new(None, Some(m.row_height), m.radius_lg).into_any_element(),
        };
        div()
            .w_full()
            .px(m.gap)
            .child(
                div()
                    .w_full()
                    .px(m.space_4)
                    .bg(t.colors.card)
                    .border_color(t.colors.card_border)
                    .border_x(t.panel_border())
                    .child(behind(t.colors.card, Pixels::ZERO))
                    .when(last, |d| {
                        d.rounded_b(m.radius_xl)
                            .pb(m.space_4)
                            .border_b(t.panel_border())
                    })
                    .child(content),
            )
            .into_any_element()
    })
    .size_full()
    .pb(m.bar_clearance());
    div()
        .relative()
        .size_full()
        // Let go anywhere: the song lands where the silhouette is.
        .capture_any_mouse_up(move |e, _, cx| {
            if e.button == MouseButton::Left && held.is_some() {
                drop_shell.update(cx, |s, cx| s.drop_in_playlist(cx));
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            if held.is_some() {
                drop_out_shell.update(cx, |s, cx| s.drop_in_playlist(cx));
            }
        })
        .child(rows)
        .when(held.is_some_and(|h| !h.dropped), |d| {
            d.child(
                DragScroll::new("track-drag-scroll", state, Axis::Vertical)
                    .end_inset(m.bar_clearance()),
            )
        })
}

/// The whole row can be grabbed, also by its cover or title.
fn grabbed(
    index: usize,
    row: TrackRow,
    data: &TrackRowData,
    vm: &Rc<TrackListVm>,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> impl IntoElement {
    let (shell, vm, data) = (shell.clone(), vm.clone(), data.clone());
    let (width, cover) = (t.metrics.queue_width, t.metrics.row_cover);
    div()
        .id(("track-grab", index))
        .on_drag(DraggedTrack, move |_, held_at, _, cx| {
            shell.read(cx).track_drag().grab(index, &vm);
            let preview = DragPreview::row(data.title.clone(), width, cover)
                .cover(data.cover_seed.clone(), data.cover_url.clone())
                .subtitle(data.artist.clone())
                .scaled(0.8, held_at);
            cx.new(|_| preview)
        })
        .child(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckify_domain::testing::fake_track;

    #[test]
    fn a_search_result_plays_alone_and_a_list_as_a_whole() {
        let tracks = ["a", "b", "c"].map(|id| fake_track(id, id, "Artist", "al"));
        assert_eq!(to_play(&tracks, 1, &PlayContext::None), (&tracks[1..2], 0));
        let artist = PlayContext::Artist("artist".into());
        for list in [PlayContext::SavedTracks, artist] {
            assert_eq!(to_play(&tracks, 1, &list), (&tracks[..], 1));
        }
        assert_eq!(to_play(&tracks, 9, &PlayContext::None), (&tracks[..], 9));
    }
}
