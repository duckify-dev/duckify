//! Popup menus: "+" in the library, right-click on a playlist, folder or track.
//! One menu at a time; it closes on a pick or a click outside it.

mod entries;

use crate::shell_vm::{Menu, ShellVm};
use duckify_components::{Icon, IconName, TextField};
use duckify_theme::Theme;
use gpui::{
    anchored, deferred, div, point, prelude::*, px, Anchor, Animation, AnimationExt, AnyElement,
    App, BoxShadow, Entity, Pixels, SharedString, Window,
};
use std::rc::Rc;

type Pick = Rc<dyn Fn(&mut Window, &mut App)>;

struct Item {
    icon: Option<IconName>,
    label: String,
    hint: Option<String>,
    danger: bool,
    /// Keeps the menu open (it changes the menu itself).
    keep: bool,
    pick: Pick,
}

impl Item {
    fn new(label: String, pick: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self {
            icon: None,
            label,
            hint: None,
            danger: false,
            keep: false,
            pick: Rc::new(pick),
        }
    }

    fn icon(mut self, i: IconName) -> Self {
        self.icon = Some(i);
        self
    }

    fn hint(mut self, h: String) -> Self {
        self.hint = Some(h);
        self
    }

    fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    fn keep(mut self) -> Self {
        self.keep = true;
        self
    }
}

enum Entry {
    Item(Item),
    Separator,
    Note(String),
    Field(Entity<TextField>),
}

impl From<Item> for Entry {
    fn from(item: Item) -> Self {
        Self::Item(item)
    }
}

fn t(key: &str) -> String {
    duckify_i18n::t(key)
}

/// A line after what is there already.
fn separate(out: &mut Vec<Entry>) {
    if !matches!(out.last(), None | Some(Entry::Separator)) {
        out.push(Entry::Separator);
    }
}

/// The open menu, drawn above everything at the click position.
/// `closing`: `None` while open (it pops in once), or how far the fade-out
/// after closing has gone, 0..=1.
/// `below`: height at the bottom of the window that has to stay free.
pub fn render(
    menu: &Menu,
    closing: Option<f32>,
    below: Pixels,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let close = shell.clone();
    let rows = entries::entries(&menu.kind, shell, cx)
        .into_iter()
        .enumerate()
        .map(|(i, e)| match e {
            Entry::Separator => div()
                .my(m.space_2)
                .mx(m.space_3)
                .h(px(1.))
                .bg(c.separator)
                .into_any_element(),
            Entry::Note(text) => div()
                .px(m.space_4)
                .py(m.space_3)
                .text_size(m.text_small)
                .text_color(c.text_muted)
                .child(text)
                .into_any_element(),
            Entry::Field(field) => {
                let close = shell.clone();
                div()
                    .w(px(300.))
                    .p(m.space_1)
                    // The field itself would only clear the text.
                    .capture_key_down(move |e, _, cx| {
                        if e.keystroke.key == "escape" {
                            cx.stop_propagation();
                            close.update(cx, |s, cx| s.close_menu(cx));
                        }
                    })
                    .child(field)
                    .into_any_element()
            }
            Entry::Item(item) => {
                let pick = item.pick.clone();
                let keep = item.keep;
                let close = shell.clone();
                let color = if item.danger { c.danger } else { c.text };
                div()
                    .id(SharedString::from(format!("menu-item-{i}")))
                    .flex()
                    .items_center()
                    .gap(m.space_4)
                    .px(m.space_3)
                    .py(m.space_2 + px(2.))
                    .rounded(m.radius_inner - m.space_2)
                    .cursor_pointer()
                    .text_size(m.text_small + px(0.5))
                    .text_color(color)
                    .hover(|s| s.bg(c.hover))
                    .child(div().w(m.icon_sm).flex_none().when_some(item.icon, |d, i| {
                        d.child(Icon::new(i).size(m.icon_sm).color(if item.danger {
                            c.danger
                        } else {
                            c.text_muted
                        }))
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().truncate().child(item.label))
                            .when_some(item.hint, |d, h| {
                                d.child(
                                    div().text_size(m.text_xs).text_color(c.text_muted).child(h),
                                )
                            }),
                    )
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        pick(w, cx);
                        if !keep {
                            close.update(cx, |s, cx| s.close_menu(cx));
                        }
                    })
                    .into_any_element()
            }
        });
    let panel = div()
        .id("popup-menu")
        .occlude()
        .min_w(px(220.))
        .max_w(px(320.))
        .max_h(px(420.))
        .overflow_y_scroll()
        .p(m.space_2)
        .rounded(m.radius_inner)
        .border(px(0.5))
        .border_color(c.bar_border)
        .bg(c.card)
        .shadow(vec![BoxShadow {
            color: c.bar_shadow,
            offset: point(px(0.), px(8.)),
            blur_radius: px(24.),
            spread_radius: px(0.),
            inset: false,
        }])
        .when(closing.is_none(), |d| {
            d.on_mouse_down_out(move |_, _, cx| close.update(cx, |s, cx| s.close_menu(cx)))
        })
        .children(rows);
    // Pops in: fades and drops a few pixels into place; fades out when closed.
    let panel = match closing {
        Some(p) => div()
            .relative()
            .opacity(1. - p)
            .top(px(-6. * p))
            .child(panel)
            .into_any_element(),
        None if cx.reduce_motion() => panel.into_any_element(),
        None => div()
            .relative()
            .child(panel)
            .with_animation(
                SharedString::from(format!(
                    "menu-in-{:?}-{:?}",
                    menu.position,
                    std::mem::discriminant(&menu.kind)
                )),
                Animation::new(std::time::Duration::from_millis(160))
                    .with_easing(gpui::ease_out_quint()),
                |d, v| d.opacity(v).top(px(-6. * (1. - v))),
            )
            .into_any_element(),
    };
    deferred(
        anchored()
            .position(menu.position)
            .anchor(Anchor::TopLeft)
            .snap_to_window_with_margin(px(8.))
            // The empty space counts when the menu is fitted into the window.
            .child(div().pb(below).child(panel)),
    )
    .with_priority(2)
    .into_any_element()
}
