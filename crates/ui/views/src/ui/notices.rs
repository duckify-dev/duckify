//! Poruke za korisnika (greške, obaveštenja) iznad donje trake.

use duckify_app::{AppHandle, Notice};
use duckify_components::{Icon, IconName};
use duckify_theme::Theme;
use gpui::{div, prelude::*, px, relative, Div, Hsla, Pixels, SharedString, Stateful};

/// Height of a short confirmation.
const TOAST: Pixels = px(34.);

/// The most of a message on one line, so a long song title leaves room for the button.
const TOAST_TEXT: Pixels = px(360.);
const UNDO: Pixels = px(24.);

/// The button that takes the change back; it also closes the message.
fn undo_button(id: u64, undo: u64, color: Hsla, app: &AppHandle, t: &Theme) -> Stateful<Div> {
    let app = app.clone();
    div()
        .id(SharedString::from(format!("undo-{id}")))
        .flex_none()
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            app.dismiss_notice(id);
            app.undo_removal(undo);
        })
        .h(UNDO)
        .px(t.metrics.space_3)
        .flex()
        .items_center()
        .rounded(t.metrics.control_radius(UNDO))
        .bg(color.opacity(0.14))
        .hover(|s| s.bg(color.opacity(0.24)))
        .active(|s| s.bg(color.opacity(0.32)))
        .text_color(color)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(duckify_i18n::t("notice.undo"))
}

pub fn render(notices: &[Notice], app: &AppHandle, t: &Theme) -> impl IntoElement {
    let (c, m) = (t.colors, t.metrics.clone());
    // Spoljni sloj zauzima širinu sadržaja (minus margine) i gura poruke desno;
    // poruke su 360 px, a u uskom prozoru nikad šire od tog prostora.
    // Errors and notices: small dark pills with a red warning sign, centred
    // above the bar, newest at the bottom. A click anywhere dismisses one.
    let column = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(m.space_2)
        .max_w(px(520.))
        .children(notices.iter().filter(|n| !n.brief).map(|n| {
            let id = n.id;
            let dismiss = app.clone();
            div()
                .id(SharedString::from(format!("notice-box-{id}")))
                .occlude()
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    dismiss.dismiss_notice(id);
                })
                .flex()
                .items_center()
                .gap(m.space_3)
                .max_w(relative(1.))
                .pl(m.space_4)
                .pr(m.space_4 + m.space_1)
                .py(m.space_2 + px(2.))
                .rounded(m.radius_inner)
                .bg(c.bar)
                .border(px(0.5))
                .border_color(c.bar_border)
                .shadow(vec![gpui::BoxShadow {
                    color: c.bar_shadow,
                    offset: gpui::point(px(0.), px(4.)),
                    blur_radius: px(14.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .text_size(m.text_small)
                .text_color(c.text)
                .child(Icon::new(IconName::Warning).size(m.icon_sm).color(c.danger))
                .child(
                    // Long text wraps instead of leaving the window.
                    div()
                        .min_w(px(0.))
                        .whitespace_normal()
                        .child(n.text.clone()),
                )
                .children(n.undo.map(|undo| undo_button(id, undo, c.text, app, t)))
        }));
    // Short confirmations: a small pill centred above the bar, newest only.
    let toast = notices.iter().rev().find(|n| n.brief).map(|n| {
        let id = n.id;
        let dismiss = app.clone();
        div()
            .id(SharedString::from(format!("toast-{id}")))
            .occlude()
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                dismiss.dismiss_notice(id);
            })
            .pl(m.space_4)
            .pr(if n.undo.is_some() {
                (TOAST - UNDO) / 2.
            } else {
                m.space_4
            })
            .gap(m.space_3)
            .h(TOAST)
            .flex()
            .items_center()
            .rounded(m.control_radius(TOAST))
            .bg(c.text)
            .text_color(c.window_bg)
            .text_size(m.text_small)
            .font_weight(gpui::FontWeight::MEDIUM)
            .shadow(vec![gpui::BoxShadow {
                color: c.bar_shadow,
                offset: gpui::point(px(0.), px(4.)),
                blur_radius: px(14.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(div().max_w(TOAST_TEXT).truncate().child(n.text.clone()))
            .children(
                n.undo
                    .map(|undo| undo_button(id, undo, c.window_bg, app, t)),
            )
    });
    // Absolute children are placed against their parent: the wrapper covers the column.
    div().absolute().top_0().left_0().size_full().child(
        div()
            .absolute()
            .left(m.bar_margin_x)
            .right(m.bar_margin_x)
            .bottom(m.bar_clearance() + m.space_2)
            .flex()
            .justify_center()
            .child(column.children(toast)),
    )
}
