//! Desni panel: sada svira + sledeće; pre sledećih, skrolom nagore, već puštene.

use super::queue_drag::{self, location, DraggedSong, Line};
use super::{links, section_label};
use crate::shell_vm::{MenuKind, ShellVm};
use crate::vm::{QueueEntry, QueueVm};
use duckify_app::{AppHandle, QueueLocation, QueueSection};
use duckify_components::{Cover, DragPreview, DragScroll, DropSlot, Icon, IconButton, IconName};
use duckify_domain::TrackId;
use duckify_theme::Theme;
use gpui::{
    div, prelude::*, relative, App, Axis, Div, Entity, FontWeight, MouseButton, Pixels,
    SharedString, Stateful, Window,
};

/// Name of the row's group: a suggested song shows its buttons on hover.
const ROW_GROUP: &str = "queue-row";

/// Sparkle and "Suggested", in front of the artist.
fn mixed_in_label(t: &Theme) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(m.space_1 * 2.)
        .text_size(m.text_small)
        .text_color(c.accent_text)
        .child(
            Icon::new(IconName::Sparkle)
                .size(m.text_xs)
                .color(c.accent_text),
        )
        .child(duckify_i18n::t("queue.mixed_in"))
}

/// "+" on a suggested song: adds it to the playlist that plays.
fn add_button(id: &TrackId, shell: &Entity<ShellVm>, t: &Theme) -> IconButton {
    let (id, shell) = (id.clone(), shell.clone());
    IconButton::new("queue-add-suggested", IconName::Plus)
        .size(t.metrics.bar_button)
        .icon_size(t.metrics.icon_sm)
        .on_click(move |w, cx| {
            let at = w.mouse_position();
            shell.update(cx, |s, cx| s.add_suggested(id.clone(), at, cx));
        })
}

/// "×" on a suggested song: takes it out of the queue.
fn drop_button(location: QueueLocation, shell: &Entity<ShellVm>, t: &Theme) -> IconButton {
    let shell = shell.clone();
    IconButton::new("queue-drop-suggested", IconName::Close)
        .size(t.metrics.bar_button)
        .icon_size(t.metrics.icon_sm)
        .on_click(move |_, cx| {
            shell.update(cx, |s, cx| s.remove_from_queue(location.clone(), cx));
        })
}

/// Where a row of the list leads to.
#[derive(Clone)]
enum Place {
    Upcoming(QueueLocation),
    /// Counted from the last played track (1).
    Played(usize),
}

/// Red u panelu; klik pušta tu pesmu (skok kroz red, unapred ili unazad).
fn entry_row(
    e: &QueueEntry,
    place: Place,
    app: &AppHandle,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> Stateful<Div> {
    let (c, m) = (t.colors, t.metrics.clone());
    let (app, id) = (app.clone(), e.id.clone());
    let (menu_shell, menu_track_id) = (shell.clone(), e.id.clone());
    let location = match &place {
        Place::Upcoming(location) => Some(location.clone()),
        Place::Played(_) => None,
    };
    let buttons = location.clone().filter(|_| e.mixed_in).map(|location| {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .right(m.space_2)
            .flex()
            .items_center()
            .invisible()
            .group_hover(ROW_GROUP, |s| s.visible())
            .child(add_button(&e.id, shell, t))
            .child(drop_button(location, shell, t))
    });
    let row_id = match &place {
        Place::Upcoming(location) => format!("queue-{}-{location:?}", e.id),
        Place::Played(back) => format!("queue-{}-back-{back}", e.id),
    };
    let row_id = gpui::ElementId::Name(row_id.into());
    let hover = c.hover;
    let held = location.clone().map(DraggedSong);
    let (drag, title, artist) = (
        shell.read(cx).queue_drag().clone(),
        SharedString::from(e.title.clone()),
        SharedString::from(e.artist.clone()),
    );
    let (seed, url, cover) = (e.cover_seed.clone(), e.cover_url.clone(), m.row_cover);
    let width = row_width(t);
    div()
        .id(row_id)
        // The whole row can be grabbed, also by its cover or title.
        .when_some(held, |d, held| {
            d.on_drag(held, move |held, held_at, _, cx| {
                drag.grab(held.0.clone());
                let preview = DragPreview::row(title.clone(), width, cover)
                    .cover(seed.clone(), url.clone())
                    .subtitle(artist.clone())
                    .scaled(0.8, held_at);
                cx.new(|_| preview)
            })
        })
        .group(ROW_GROUP)
        .relative()
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(move |_, _, _| match &place {
            Place::Upcoming(location) => app.skip_to(location.clone()),
            Place::Played(back) => app.back_to(*back, id.clone()),
        })
        .on_mouse_down(MouseButton::Right, move |event, _, cx| {
            let position = event.position;
            let track = menu_shell
                .read(cx)
                .state()
                .tracks
                .get(&menu_track_id)
                .cloned();
            let kind = match (track, &location) {
                (Some(track), _) => MenuKind::Track {
                    track: Box::new(track),
                    from_playlist: None,
                    queue_location: location.clone(),
                    picking: false,
                },
                (None, Some(location)) => MenuKind::QueueTrack {
                    location: location.clone(),
                },
                (None, None) => return,
            };
            menu_shell.update(cx, |s, cx| s.open_menu(kind, position, cx));
        })
        .flex()
        .items_center()
        .gap(m.space_4 - m.space_1)
        .px(m.space_2)
        .py(m.space_2)
        .rounded(m.radius_lg)
        .child(Cover::new(e.cover_seed.clone(), m.row_cover).url(e.cover_url.clone()))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(Pixels::ZERO)
                .when(e.mixed_in, |d| {
                    let buttons = m.bar_button * 2.;
                    d.group_hover(ROW_GROUP, move |s| s.pr(buttons))
                })
                .child(
                    div()
                        .truncate()
                        .text_size(m.text_base)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text)
                        .child(e.title.clone()),
                )
                .child(
                    div()
                        .flex()
                        .gap(m.space_2)
                        .min_w(Pixels::ZERO)
                        .when(e.mixed_in, |d| d.child(mixed_in_label(t)))
                        .child(
                            div()
                                .truncate()
                                .text_size(m.text_small)
                                .text_color(c.text_muted)
                                .child(e.artist.clone()),
                        ),
                ),
        )
        .children(buttons)
}

/// A rounded section card of the side panel.
fn card(t: &Theme) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    div()
        .flex()
        .flex_col()
        .gap(m.space_4)
        .p(m.space_6)
        .rounded(m.radius_xl)
        .bg(c.card)
}

/// Width of a row in the list.
fn row_width(t: &Theme) -> Pixels {
    t.metrics.queue_width - t.metrics.space_4 * 3.
}

fn list_label(t: &Theme, key: &str) -> Div {
    section_label(t, duckify_i18n::t(key))
        .px(t.metrics.space_3)
        .pt(t.metrics.space_2)
}

/// `under_bar`: the panel goes on under the player bar and ends as far from the bottom of
/// the window as from its right edge.
pub fn render(
    vm: &QueueVm,
    shell: &Entity<ShellVm>,
    t: &Theme,
    show_now_playing: bool,
    under_bar: bool,
    window: &mut Window,
    cx: &App,
) -> impl IntoElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let app = shell.read(cx).app().clone();
    let scroll = shell.read(cx).queue_scroll().clone();
    let drag = shell.read(cx).queue_drag().clone();
    let held = drag.update(vm, &scroll, window, cx);
    let shell = shell.clone();
    let now_close_shell = shell.clone();
    let queue_header_shell = shell.clone();
    let inner = m.queue_width - m.space_4 - m.space_6 * 2.;
    let mut now = card(t).flex_none().child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(m.text_title - gpui::px(2.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text)
                    .child(duckify_i18n::t("queue.now_playing")),
            )
            .child(
                IconButton::new("queue-close", IconName::Close)
                    .on_click(move |_, cx| now_close_shell.update(cx, |s, cx| s.toggle_queue(cx))),
            ),
    );
    if show_now_playing {
        match &vm.current {
            Some(cur) => {
                now = now
                    .child(
                        Cover::new(cur.cover_seed.clone(), inner)
                            .url(cur.cover_url_large.clone())
                            .radius(m.radius_inner),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(m.space_1)
                            .child(
                                div()
                                    .text_size(m.text_title - gpui::px(2.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text)
                                    .child(links::title(
                                        "queue-title",
                                        cur.title.clone(),
                                        cur.album.clone(),
                                        &shell,
                                    )),
                            )
                            .child(
                                links::artists("queue-artists", &cur.artists, &shell, t)
                                    .text_size(m.text_base)
                                    .text_color(c.text_muted),
                            ),
                    );
                if cur.mixed_in {
                    now = now.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(mixed_in_label(t))
                            .child(add_button(&cur.id, &shell, t)),
                    );
                }
            }
            None => {
                now = now.child(
                    div()
                        .text_size(m.text_base)
                        .text_color(c.text_muted)
                        .child(duckify_i18n::t("queue.empty")),
                );
            }
        }
    }
    let has_next = vm.has_next();
    let has_history = !vm.history.is_empty();
    let shows_list = has_next || has_history || !show_now_playing;
    // What the bar covers of the list; the last song can be scrolled out from under it.
    let covered = if under_bar {
        m.bar_clearance() - m.space_4 * 2.
    } else {
        Pixels::ZERO
    };
    let mut next = div()
        .id("queue-next")
        .flex()
        .flex_col()
        .flex_1()
        .min_h(gpui::px(260.) + covered)
        .gap(m.space_2)
        .p(m.space_4)
        .rounded(m.radius_xl)
        .bg(c.card);
    if !show_now_playing {
        next =
            next.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(m.text_title - gpui::px(2.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text)
                            .child(duckify_i18n::t("queue.title")),
                    )
                    .child(IconButton::new("queue-close", IconName::Close).on_click(
                        move |_, cx| queue_header_shell.update(cx, |s, cx| s.toggle_queue(cx)),
                    )),
            );
    }
    let section = || div().flex().flex_col().flex_none().gap(m.space_2);
    let row = |e: &QueueEntry, place: Place| entry_row(e, place, &app, &shell, t, cx);
    // The track that plays next stands out a little, like a row under the pointer.
    let mut next_up = Some(c.hover.opacity(0.7));
    let mut played = section();
    if has_history {
        let count = vm.history.len();
        played = played
            .pb(m.space_4)
            .child(list_label(t, "queue.history"))
            .children(
                (vm.history.iter().enumerate()).map(|(i, e)| row(e, Place::Played(count - i))),
            );
    }
    // At least as high as the list, so it can always be scrolled to its top.
    let mut coming = section().min_h(relative(1.)).pb(covered);
    let mut lines = Vec::new();
    for (section, label) in [
        (QueueSection::Manual, "queue.up_next_manual"),
        (QueueSection::Context, "queue.up_next"),
        (QueueSection::Suggested, "queue.suggested"),
    ] {
        let entries = vm.section(section);
        if entries.is_empty() {
            continue;
        }
        lines.push(Line::Label(section));
        coming = coming.child(list_label(t, label));
        for (line, index) in queue_drag::songs(section, entries.len(), held.as_ref()) {
            lines.push(line);
            let song = match (index, &held) {
                (Some(index), _) => location(section, index, entries[index].id.clone()),
                // Already dropped, so it stands in its new place.
                (None, Some(held)) if held.dropped => held.from.clone(),
                (None, _) => {
                    next_up = None;
                    let height = m.row_cover + m.space_2 * 2.;
                    coming = coming.child(DropSlot::new(None, Some(height), m.radius_lg));
                    continue;
                }
            };
            let from = song.slot();
            let Some(e) = vm.section(from.section).get(from.index) else {
                continue;
            };
            let row = row(e, Place::Upcoming(song));
            coming = coming.child(match next_up.take() {
                Some(bg) => row.bg(bg),
                None => row,
            });
        }
    }
    let drawn = drag.clone();
    coming = coming.on_children_prepainted(move |bounds, _, _| drawn.drawn(&lines, &bounds));
    if !has_next {
        coming = coming.child(
            div().flex().flex_1().items_center().justify_center().child(
                div()
                    .text_size(m.text_base)
                    .text_color(c.text_muted)
                    .child(duckify_i18n::t("queue.no_up_next")),
            ),
        );
    }
    let current = vm.current.as_ref().map(|cur| &cur.id);
    // A list that moves by itself would take the place away from under the pointer.
    if held.is_none() {
        scroll.follow(current, !cx.reduce_motion(), window);
    }
    let (drop_shell, drop_out_shell) = (shell.clone(), shell.clone());
    let (on_scroll, on_choice) = (scroll.clone(), scroll.clone());
    let list = div()
        .id("queue-list")
        .flex()
        .flex_col()
        .flex_1()
        .min_h(Pixels::ZERO)
        .overflow_y_scroll()
        .track_scroll(scroll.handle())
        .on_scroll(move |_, _, cx| {
            on_scroll.scrolled();
            cx.stop_propagation();
        })
        .on_click(move |_, _, _| on_choice.chose())
        // Let go anywhere: the song lands where the silhouette is.
        .capture_any_mouse_up(move |e, _, cx| {
            if e.button == MouseButton::Left {
                drop_shell.update(cx, |s, cx| s.drop_in_queue(cx));
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            drop_out_shell.update(cx, |s, cx| s.drop_in_queue(cx));
        })
        .child(played)
        .child(coming);
    next = next.child(
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(Pixels::ZERO)
            .child(list)
            .when(held.is_some(), |d| {
                let scroll = DragScroll::new("queue-drag-scroll", scroll.handle(), Axis::Vertical);
                d.child(scroll.end_inset(covered))
            }),
    );
    div()
        .id("queue-panel")
        .flex()
        .flex_col()
        .flex_none()
        .w(m.queue_width)
        .h_full()
        .gap(m.space_4)
        .pr(m.space_4)
        .pt(m.space_3)
        .pb(if under_bar && shows_list {
            m.space_4
        } else {
            m.bar_clearance()
        })
        .overflow_y_scroll()
        .when(show_now_playing, |d| d.child(now))
        .when(shows_list, |d| d.child(next))
}
