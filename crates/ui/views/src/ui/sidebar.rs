//! Thin icon rail on the left: Home, Liked Songs and the library on top, the pinned
//! playlists under them, Settings at the bottom.

use super::hover_name;
use crate::shell_vm::{MenuKind, Named, ShellVm};
use crate::vm::{NavSection, PlaylistEntry, Route, SidebarVm};
use duckify_components::{
    drag_hover, drags_window, Cover, DragPreview, DragScroll, DropSlot, Icon, IconName,
};
use duckify_theme::Theme;
use gpui::{
    canvas, div, point, prelude::*, px, size, AnyElement, App, AvailableSpace, Axis, Bounds, Div,
    Entity, HitboxBehavior, MouseButton, Pixels, Point, SharedString,
};

/// Size of a rail button and its icon.
const BUTTON: Pixels = px(44.);
const ICON: Pixels = px(20.);
/// Height of the label shown next to a rail button.
const TOOLTIP: Pixels = px(28.);
const TOOLTIP_MAX_WIDTH: Pixels = px(280.);
/// Height of the button that folds the pinned playlists away.
const FOLD: Pixels = px(24.);
/// Around the cover of a pinned playlist; filled in when its page is open.
const PIN_RING: Pixels = px(2.);
/// How far from the pinned playlists a dragged one still moves among them. The rail is too
/// narrow to keep the pointer on it.
const DRAG_REACH: Pixels = px(64.);

/// Marks the drag as one of a pinned playlist; [`ShellVm`] knows which one and where to.
pub(super) struct PinDragMark;

fn icon(s: NavSection, selected: bool) -> IconName {
    match s {
        NavSection::Home if selected => IconName::HomeFilled,
        NavSection::Home => IconName::Home,
        NavSection::Saved if selected => IconName::HeartFilled,
        NavSection::Saved => IconName::Heart,
        NavSection::Library => IconName::Library,
        NavSection::Search => IconName::Search,
        NavSection::Settings => IconName::Settings,
    }
}

/// The label with the name of a rail button.
fn name_label(name: String, t: &Theme) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    div()
        .h(TOOLTIP)
        .max_w(TOOLTIP_MAX_WIDTH)
        .px(m.space_4)
        .flex()
        .items_center()
        .rounded(m.control_radius(TOOLTIP))
        .bg(c.card_hover)
        .border_1()
        .border_color(c.separator)
        .text_size(m.text_small)
        .text_color(c.text)
        .whitespace_nowrap()
        .child(div().min_w(Pixels::ZERO).truncate().child(name))
}

/// The name of the Settings button, for the window with the controls of the glass player
/// bar. The bar begins right next to the button and lies over the main window, where the
/// name would be drawn under it. It is as high as the button here too.
#[cfg(target_os = "macos")]
pub(super) fn settings_name_on_glass(t: &Theme) -> Div {
    let m = &t.metrics;
    name_label(NavSection::Settings.label(), t)
        .absolute()
        .left(m.space_2)
        .bottom(m.space_4 - m.bar_margin_bottom + m.space_2 + (BUTTON - TOOLTIP) / 2.)
}

/// The name of the rail button it is in, to the right of it once the pointer has stayed on
/// the button. Drawn later than the rest, so a scrolled list does not cut it off. By then a
/// `group_hover` would not find its group any more, so the hover is looked up here.
/// `below`: height at the bottom of the window that the name stays out of.
fn tooltip(
    item: &Named,
    label: String,
    below: Pixels,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> Option<impl IntoElement> {
    let left = BUTTON + t.metrics.space_3;
    let name = hover_name::shown(item, shell, cx, || name_label(label, t))?;
    let name = canvas(
        move |button, window, cx| {
            let hitbox = window.insert_hitbox(button, HitboxBehavior::Normal);
            let mut at = button.origin + point(left, (button.size.height - TOOLTIP) / 2.);
            at.y = at.y.min(window.viewport_size().height - below - TOOLTIP);
            let space = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
            let mut name = name;
            let mut shown = canvas(
                move |_, window, cx| {
                    name.prepaint_as_root(at, space, window, cx);
                    name
                },
                move |_, mut name, window, cx| {
                    if hitbox.is_hovered(window) {
                        name.paint(window, cx);
                    }
                },
            )
            .into_any_element();
            shown.layout_as_root(space, window, cx);
            window.defer_draw(shown, at, 1, None);
        },
        |_, (), _, _| {},
    );
    Some(name.absolute().inset_0())
}

/// One icon button; the label shows as a tooltip to the right on hover.
fn rail_button(
    section: NavSection,
    selected: bool,
    on_glass: bool,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let named = Named::Section(section);
    // Next to the glass bar, which shows the name itself.
    let name = (!(on_glass && section == NavSection::Settings))
        .then(|| tooltip(&named, section.label(), Pixels::ZERO, shell, t, cx))
        .flatten();
    let open = shell.clone();
    let hover = if selected { c.accent } else { c.card_hover };
    let button = div()
        .id(SharedString::from(format!("rail-btn-{section:?}")))
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(BUTTON)
        .rounded(m.control_radius(BUTTON))
        .cursor_pointer()
        .when(selected, |d| d.bg(c.accent))
        .hover(move |s| s.bg(hover))
        .child(
            Icon::new(icon(section, selected))
                .size(ICON)
                .color(if selected { c.on_accent } else { c.text_muted }),
        )
        .children(name)
        .on_click(move |_, _, cx| open.update(cx, |s, cx| s.navigate(section.route(), cx)));
    hover_name::watch(button, named, shell).into_any_element()
}

/// A rounded column holding rail buttons.
fn pill(children: Vec<AnyElement>, t: &Theme) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    div()
        .flex()
        .flex_col()
        .flex_none()
        .items_center()
        .gap(m.space_3)
        .ml(m.space_4)
        .p(m.space_2)
        .rounded(m.control_radius(BUTTON) + m.space_2)
        .bg(c.card)
        .border(t.panel_border())
        .border_color(c.card_border)
        .children(children)
}

/// Which of the `count` pinned playlists, each `step` high with the gap after it, is at the
/// height of the pointer. `list` is the part of the window they scroll in, by `offset`.
fn pin_at(
    pointer: Point<Pixels>,
    list: Bounds<Pixels>,
    offset: Pixels,
    step: Pixels,
    count: usize,
) -> Option<usize> {
    let last = count.checked_sub(1)?;
    if !list.dilate(DRAG_REACH).contains(&pointer) {
        return None;
    }
    let y = pointer.y.clamp(list.top(), list.bottom()) - list.top() - offset;
    Some(((y / step).max(0.) as usize).min(last))
}

/// Tells the shell where the dragged pin would land.
fn on_pin_drag(count: usize, step: Pixels, shell: &Entity<ShellVm>) -> impl IntoElement {
    let shell = shell.clone();
    drag_hover(move |_, window, cx| {
        let vm = shell.read(cx);
        let Some(drag) = vm.pin_drag() else { return };
        let list = vm.pins_scroll();
        let (bounds, offset) = (list.bounds(), list.offset().y);
        let to = pin_at(window.mouse_position(), bounds, offset, step, count);
        if drag.to != to {
            let shell = shell.clone();
            window.on_next_frame(move |_, cx| {
                shell.update(cx, |s, cx| s.drag_pin_to(to, cx));
            });
        }
    })
}

/// The cover of a pinned playlist. A click opens it, and it can be dragged to another
/// place. `quiet`: its name does not show. `below`: see [`tooltip`].
fn pin(
    p: &PlaylistEntry,
    quiet: bool,
    below: Pixels,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let (open, menu) = (shell.clone(), shell.clone());
    let hover = if p.selected { c.accent } else { c.text_muted };
    let (drag, dragged, radius) = (shell.clone(), p.clone(), m.radius_lg);
    let (id, menu_id) = (p.id.clone(), p.id.clone());
    let named = Named::Pin(p.id.clone());
    let name = (!quiet)
        .then(|| tooltip(&named, p.name.clone(), below, shell, t, cx))
        .flatten();
    let button = div()
        .id(SharedString::from(format!("rail-pin-btn-{}", p.id)))
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(BUTTON)
        .rounded(m.radius_lg)
        .cursor_pointer()
        .when(p.selected, |d| d.bg(c.accent))
        .hover(move |s| s.bg(hover))
        .child(
            Cover::new(p.id.to_string(), BUTTON - PIN_RING * 2.)
                .url(p.cover_url.clone())
                .radius(m.radius_lg - PIN_RING),
        )
        .children(name)
        .on_click(move |_, _, cx| {
            open.update(cx, |s, cx| s.navigate(Route::Playlist(id.clone()), cx))
        })
        .on_mouse_down(MouseButton::Right, move |e, _, cx| {
            let kind = MenuKind::Playlist(menu_id.clone());
            menu.update(cx, |s, cx| s.open_menu(kind, e.position, cx));
        })
        .on_drag(PinDragMark, move |_, held_at, _, cx| {
            drag.update(cx, |s, cx| s.start_pin_drag(dragged.id.clone(), cx));
            let (seed, url) = (dragged.id.to_string(), dragged.cover_url.clone());
            cx.new(|_| {
                DragPreview::cover_only(BUTTON)
                    .cover(seed, url)
                    .cover_radius(radius)
                    .scaled(1., held_at)
            })
        });
    hover_name::watch(button, named, shell).into_any_element()
}

/// The pinned playlists under a button that folds them away. As tall as they need, or as
/// there is room for; then they scroll.
fn pins(vm: &SidebarVm, on_glass: bool, shell: &Entity<ShellVm>, t: &Theme, cx: &App) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    let fold = shell.clone();
    let below = if on_glass {
        m.bar_clearance()
    } else {
        Pixels::ZERO
    };
    let (icon, label) = if vm.pins_folded {
        (IconName::ChevronDown, "sidebar.show_pins")
    } else {
        (IconName::ChevronUp, "sidebar.hide_pins")
    };
    let label = duckify_i18n::t(label);
    let button = div()
        .id("rail-fold-btn")
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(BUTTON)
        .h(FOLD)
        .rounded(m.control_radius(FOLD))
        .cursor_pointer()
        .hover(move |s| s.bg(c.card_hover))
        .child(Icon::new(icon).size(m.icon_sm).color(c.text_muted))
        .children(tooltip(&Named::FoldPins, label, below, shell, t, cx))
        .on_click(move |_, _, cx| fold.update(cx, |s, cx| s.toggle_pins(cx)));
    let button = hover_name::watch(button, Named::FoldPins, shell);
    let shell_vm = shell.read(cx);
    let drag = shell_vm.pin_drag();
    // The name would stick out from under the menu, and get in the way of a drag.
    let quiet = shell_vm.menu().is_some() || cx.has_active_drag();
    let mut shown = vm.pins.clone();
    if let Some(drag) = drag {
        drag.apply(&mut shown);
    }
    let covers = shown.iter().map(|p| {
        if drag.is_some_and(|d| d.id == p.id) {
            return DropSlot::new(Some(BUTTON), Some(BUTTON), m.radius_lg).into_any_element();
        }
        pin(p, quiet, below, shell, t, cx)
    });
    let list = div()
        .id("rail-pins")
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .gap(m.space_2)
        .overflow_y_scroll()
        .track_scroll(shell_vm.pins_scroll())
        .children(covers);
    let scroll = drag.map(|_| {
        DragScroll::new(
            "rail-pins-drag-scroll",
            shell_vm.pins_scroll(),
            Axis::Vertical,
        )
    });
    div()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .gap(m.space_2)
        .mt(m.space_3)
        .ml(m.space_4)
        .p(m.space_2)
        .rounded(m.radius_lg + m.space_2)
        .bg(c.card)
        .child(button)
        .when(!vm.pins_folded, |d| {
            d.child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .min_h(Pixels::ZERO)
                    .child(list)
                    .child(on_pin_drag(shown.len(), BUTTON + m.space_2, shell))
                    .children(scroll),
            )
        })
}

/// `on_glass`: the player bar is on glass, which lies over everything drawn here.
pub fn render(
    vm: &SidebarVm,
    on_glass: bool,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> impl IntoElement {
    let m = t.metrics.clone();
    let (main_nav, bottom_nav): (Vec<_>, Vec<_>) = vm
        .nav
        .iter()
        .partition(|n| n.section != NavSection::Settings);
    let buttons = |v: Vec<&crate::vm::NavEntry>| -> Vec<AnyElement> {
        v.into_iter()
            .map(|n| rail_button(n.section, n.selected, on_glass, shell, t, cx))
            .collect()
    };

    div()
        .flex()
        .flex_col()
        .flex_none()
        .items_start()
        .w(m.sidebar_width)
        .h_full()
        .pb(m.gap)
        // macOS: room for the traffic lights; also a drag area for the window.
        .child(drags_window(
            div()
                .w_full()
                .h(if m.traffic_light_inset > Pixels::ZERO {
                    m.titlebar_height + m.page_top()
                } else {
                    m.page_top()
                })
                .flex_none(),
        ))
        .child(pill(buttons(main_nav), t))
        .when(!vm.pins.is_empty(), |d| {
            d.child(pins(vm, on_glass, shell, t, cx))
        })
        // Settings stays apart from the pinned playlists however many there are.
        .child(drags_window(div().flex_1().w_full().min_h(m.space_4)))
        .when(!bottom_nav.is_empty(), |d| {
            d.child(pill(buttons(bottom_nav), t))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dragged_pin_follows_the_height_of_the_pointer() {
        let list = Bounds::new(point(px(16.), px(250.)), size(px(44.), px(200.)));
        let at = |x: f32, y: f32, offset: f32| {
            pin_at(point(px(x), px(y)), list, px(offset), px(48.), 10)
        };
        assert_eq!(at(38., 251., 0.), Some(0));
        assert_eq!(at(38., 299., 0.), Some(1));
        assert_eq!(at(38., 251., -96.), Some(2), "scrolled by two");
        assert_eq!(at(100., 299., 0.), Some(1), "a little to the side");
        assert_eq!(at(38., 220., 0.), Some(0), "a little above");
        assert_eq!(at(38., 480., -280.), Some(9), "a little below the end");
        assert_eq!(at(300., 299., 0.), None);
        assert_eq!(at(38., 600., 0.), None);
        assert_eq!(
            pin_at(point(px(38.), px(251.)), list, px(0.), px(48.), 0),
            None
        );
    }
}
