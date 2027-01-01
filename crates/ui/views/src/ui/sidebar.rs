//! Thin icon rail on the left: Home, Liked Songs and the library on top, the pinned
//! playlists under them, Settings at the bottom.

use crate::shell_vm::{MenuKind, ShellVm};
use crate::vm::{NavSection, PlaylistEntry, Route, SidebarVm};
use duckify_components::{drags_window, Cover, Icon, IconName};
use duckify_theme::Theme;
use gpui::{
    canvas, div, point, prelude::*, px, size, AnyElement, App, AvailableSpace, Div, Entity,
    HitboxBehavior, MouseButton, Pixels, SharedString,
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

/// The name of the rail button it is in, to the right of it while the pointer is over the
/// button. Drawn later than the rest, so a scrolled list does not cut it off. By then a
/// `group_hover` would not find its group any more, so the hover is looked up here.
/// The button needs a hover style, or nothing is drawn again when the pointer comes.
fn tooltip(label: String, t: &Theme) -> impl IntoElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let left = BUTTON + m.space_3;
    let name = div()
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
        .child(div().min_w(Pixels::ZERO).truncate().child(label))
        .into_any_element();
    canvas(
        move |button, window, cx| {
            let hitbox = window.insert_hitbox(button, HitboxBehavior::Normal);
            let at = button.origin + point(left, (button.size.height - TOOLTIP) / 2.);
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
    )
    .absolute()
    .inset_0()
}

/// One icon button; the label shows as a tooltip to the right on hover.
fn rail_button(
    section: NavSection,
    selected: bool,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let shell = shell.clone();
    let hover = if selected { c.accent } else { c.card_hover };
    div()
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
        .child(tooltip(section.label(), t))
        .on_click(move |_, _, cx| shell.update(cx, |s, cx| s.navigate(section.route(), cx)))
        .into_any_element()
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

/// The cover of a pinned playlist. A click opens it.
fn pin(p: &PlaylistEntry, menu_open: bool, shell: &Entity<ShellVm>, t: &Theme) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let (open, menu) = (shell.clone(), shell.clone());
    let hover = if p.selected { c.accent } else { c.text_muted };
    let (id, menu_id) = (p.id.clone(), p.id.clone());
    div()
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
        // The name would stick out from under the menu.
        .when(!menu_open, |d| d.child(tooltip(p.name.clone(), t)))
        .on_click(move |_, _, cx| {
            open.update(cx, |s, cx| s.navigate(Route::Playlist(id.clone()), cx))
        })
        .on_mouse_down(MouseButton::Right, move |e, _, cx| {
            let kind = MenuKind::Playlist(menu_id.clone());
            menu.update(cx, |s, cx| s.open_menu(kind, e.position, cx));
        })
        .into_any_element()
}

/// The pinned playlists under a button that folds them away. As tall as they need, or as
/// there is room for; then they scroll.
fn pins(vm: &SidebarVm, shell: &Entity<ShellVm>, t: &Theme, cx: &App) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    let fold = shell.clone();
    let (icon, label) = if vm.pins_folded {
        (IconName::ChevronDown, "sidebar.show_pins")
    } else {
        (IconName::ChevronUp, "sidebar.hide_pins")
    };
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
        .child(tooltip(duckify_i18n::t(label), t))
        .on_click(move |_, _, cx| fold.update(cx, |s, cx| s.toggle_pins(cx)));
    let shell_vm = shell.read(cx);
    let menu_open = shell_vm.menu().is_some();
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
                    .id("rail-pins")
                    .flex()
                    .flex_col()
                    .min_h(Pixels::ZERO)
                    .gap(m.space_2)
                    .overflow_y_scroll()
                    .track_scroll(shell_vm.pins_scroll())
                    .children(vm.pins.iter().map(|p| pin(p, menu_open, shell, t))),
            )
        })
}

pub fn render(vm: &SidebarVm, shell: &Entity<ShellVm>, t: &Theme, cx: &App) -> impl IntoElement {
    let m = t.metrics.clone();
    let (main_nav, bottom_nav): (Vec<_>, Vec<_>) = vm
        .nav
        .iter()
        .partition(|n| n.section != NavSection::Settings);
    let buttons = |v: Vec<&crate::vm::NavEntry>| -> Vec<AnyElement> {
        v.into_iter()
            .map(|n| rail_button(n.section, n.selected, shell, t))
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
        .when(!vm.pins.is_empty(), |d| d.child(pins(vm, shell, t, cx)))
        // Settings stays apart from the pinned playlists however many there are.
        .child(drags_window(div().flex_1().w_full().min_h(m.space_4)))
        .when(!bottom_nav.is_empty(), |d| {
            d.child(pill(buttons(bottom_nav), t))
        })
}
