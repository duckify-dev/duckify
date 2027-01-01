//! The "Now playing" card over the queue: a large cover, or one row that leaves the
//! room to the queue. The button that changes it stays in one place.

use super::links;
use super::queue::{add_button, card, mixed_in_label};
use crate::shell_vm::ShellVm;
use crate::vm::QueueEntry;
use duckify_components::{Cover, Icon, IconButton, IconName};
use duckify_theme::Theme;
use gpui::{div, prelude::*, px, App, Div, Entity, FontWeight, Pixels, Window};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

/// How long the card takes to open or close.
const FOLD_SECS: f32 = 0.28;

/// How far the card is open, on its way between the row and the large cover.
#[derive(Clone, Default)]
pub struct NowFold {
    /// The last change, and how far open the card was then.
    changed: Option<(Instant, f32)>,
    /// Height of the part under the header, as last drawn.
    body: Rc<Cell<Pixels>>,
}

impl NowFold {
    /// The card turns around from where it is now; `small` is what it was until now.
    pub fn turn(&mut self, small: bool) {
        self.turn_at(Instant::now(), small);
    }

    fn turn_at(&mut self, now: Instant, small: bool) {
        self.changed = Some((now, self.openness_at(now, small)));
    }

    /// 0 = one row, 1 = the large cover.
    fn openness_at(&self, now: Instant, small: bool) -> f32 {
        let to = if small { 0. } else { 1. };
        let Some((at, from)) = self.changed else {
            return to;
        };
        let p = ((now - at).as_secs_f32() / FOLD_SECS).min(1.);
        from + (to - from) * (1. - (1. - p).powi(3))
    }

    fn frame(&self, small: bool, window: &mut Window, cx: &App) -> f32 {
        let now = Instant::now();
        let moving = self
            .changed
            .is_some_and(|(at, _)| (now - at).as_secs_f32() < FOLD_SECS);
        if cx.reduce_motion() || !moving {
            return if small { 0. } else { 1. };
        }
        window.request_animation_frame();
        self.openness_at(now, small)
    }
}

fn between(from: Pixels, to: Pixels, part: f32) -> Pixels {
    from + (to - from) * part
}

/// The song in one row, in line with the rows of the queue.
fn row(cur: &QueueEntry, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let (c, m) = (t.colors, &t.metrics);
    let open = shell.clone();
    div()
        .flex()
        .items_center()
        .gap(m.space_4 - m.space_1)
        .size_full()
        .child(
            div()
                .id("queue-now-cover")
                .flex_none()
                .cursor_pointer()
                .on_click(move |_, _, cx| open.update(cx, |s, cx| s.toggle_now_playing(cx)))
                .child(Cover::new(cur.cover_seed.clone(), m.row_cover).url(cur.cover_url.clone())),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(Pixels::ZERO)
                .child(
                    links::title("queue-title", cur.title.clone(), cur.album.clone(), shell)
                        .truncate()
                        .text_size(m.text_base)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(m.space_2)
                        .min_w(Pixels::ZERO)
                        .when(cur.mixed_in, |d| {
                            d.child(
                                Icon::new(IconName::Sparkle)
                                    .size(m.text_xs)
                                    .color(c.accent_text),
                            )
                        })
                        .child(
                            links::artists("queue-artists", &cur.artists, shell, t)
                                .text_size(m.text_small)
                                .text_color(c.text_muted),
                        ),
                ),
        )
        .when(cur.mixed_in, |d| d.child(add_button(&cur.id, shell, t)))
}

/// Large cover with the title and the artists under it.
fn body(cur: &QueueEntry, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let (c, m) = (t.colors, &t.metrics);
    let inner = m.queue_width - m.space_4 - m.space_6 * 2. - t.panel_border() * 2.;
    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(inner)
        .gap(m.space_4)
        .pt(m.space_4)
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
                        .text_size(m.text_title - px(2.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text)
                        .child(links::title(
                            "queue-title",
                            cur.title.clone(),
                            cur.album.clone(),
                            shell,
                        )),
                )
                .child(
                    links::artists("queue-artists", &cur.artists, shell, t)
                        .text_size(m.text_base)
                        .text_color(c.text_muted),
                ),
        )
        .when(cur.mixed_in, |d| {
            d.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(mixed_in_label(t))
                    .child(add_button(&cur.id, shell, t)),
            )
        })
}

pub fn render(
    current: Option<&QueueEntry>,
    shell: &Entity<ShellVm>,
    t: &Theme,
    window: &mut Window,
    cx: &App,
) -> Div {
    let (c, m) = (t.colors, &t.metrics);
    let small = shell.read(cx).now_playing_small(cx);
    let fold = shell.read(cx).now_fold().clone();
    // Without a song there is nothing to make smaller.
    let open = match current {
        Some(_) => fold.frame(small, window, cx),
        None => 1.,
    };
    let (toggle_shell, close_shell) = (shell.clone(), shell.clone());
    let buttons = div()
        .flex()
        .flex_none()
        .when(current.is_some(), |d| {
            let icon = if small {
                IconName::ChevronDown
            } else {
                IconName::ChevronUp
            };
            d.child(
                IconButton::new("queue-now-size", icon).on_click(move |_, cx| {
                    toggle_shell.update(cx, |s, cx| s.toggle_now_playing(cx))
                }),
            )
        })
        .child(
            IconButton::new("queue-close", IconName::Close)
                .on_click(move |_, cx| close_shell.update(cx, |s, cx| s.toggle_queue(cx))),
        );
    // The large card's name gives way to the row; each is alone at its end of the way.
    let name = (open > 0.5).then(|| {
        div()
            .opacity(open * 2. - 1.)
            .text_size(m.text_title - px(2.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(c.text)
            .child(duckify_i18n::t("queue.now_playing"))
    });
    let row = current
        .filter(|_| open <= 0.5)
        .map(|cur| row(cur, shell, t).opacity(1. - open * 2.));
    // The row is higher than the name. The padding makes up for it, so the buttons stay
    // under the pointer.
    let small_pad = m.space_6 - (m.row_cover - m.icon_button) / 2.;
    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(m.space_3)
        .h(between(m.row_cover, m.icon_button, open))
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .children(name)
                .children(row),
        )
        .child(buttons);
    let under = match current {
        Some(cur) if open > 0. => {
            let height = fold.body.clone();
            let shown = height.get() * open;
            Some(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .overflow_hidden()
                    .opacity(open)
                    .when(open < 1., |d| d.h(shown))
                    .on_children_prepainted(move |bounds, _, _| {
                        if let Some(b) = bounds.first() {
                            height.set(b.size.height);
                        }
                    })
                    .child(body(cur, shell, t)),
            )
        }
        Some(_) => None,
        None => Some(
            div()
                .pt(m.space_4)
                .text_size(m.text_base)
                .text_color(c.text_muted)
                .child(duckify_i18n::t("queue.empty")),
        ),
    };
    card(t)
        .flex_none()
        .gap(Pixels::ZERO)
        .py(between(small_pad, m.space_6, open))
        // In one column with the covers of the queue.
        .pl(between(m.space_4 + m.space_2, m.space_6, open))
        .child(header)
        .children(under)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn turns_around_from_where_it_is() {
        let now = Instant::now();
        let later = |secs: f32| now + Duration::from_secs_f32(secs);
        let mut fold = NowFold::default();
        assert_eq!(fold.openness_at(now, false), 1., "opens as it was left");
        assert_eq!(fold.openness_at(now, true), 0.);
        fold.turn_at(now, false);
        assert_eq!(fold.openness_at(now, true), 1.);
        let middle = fold.openness_at(later(0.05), true);
        assert!(middle > 0. && middle < 1.);
        fold.turn_at(later(0.05), true);
        assert_eq!(fold.openness_at(later(0.05), false), middle);
        assert_eq!(fold.openness_at(later(0.05 + FOLD_SECS), false), 1.);
    }
}
