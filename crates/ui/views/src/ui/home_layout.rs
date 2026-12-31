//! Settings: the order of the sections on Home, and which of them show.

use super::settings::{nav_row, row_height, rows};
use crate::shell_vm::ShellVm;
use crate::vm::{HomeLayout, HomeSection, Route, SectionDrag};
use duckify_components::{drag_hover, DragPreview, DropSlot, Icon, IconName, PillButton, Switch};
use duckify_i18n::t as t_;
use duckify_theme::Theme;
use gpui::{div, prelude::*, px, AnyElement, App, Div, Entity, FontWeight, Pixels};

/// Width of the row that floats under the pointer.
const PREVIEW: Pixels = px(280.);

/// Marks the drag as one of a section; [`ShellVm`] knows which one and where to.
struct SectionDragMark;

/// Row in Settings.
pub fn entry(shell: &Entity<ShellVm>, t: &Theme) -> impl IntoElement {
    let (title, route) = (t_("home_layout.title"), Route::SettingsHome);
    nav_row("settings-home", &title, None, route, shell, t)
}

/// Tells the shell where the dragged section would land, while the pointer is over
/// (`when`) or not over the parent.
fn on_section_drag(shell: &Entity<ShellVm>, when: bool, to: Option<usize>) -> impl IntoElement {
    let shell = shell.clone();
    drag_hover(move |over, window, cx| {
        let drag = shell.read(cx).section_drag();
        if over == when && drag.is_some_and(|d| d.to != to) {
            let shell = shell.clone();
            window.on_next_frame(move |_, cx| {
                shell.update(cx, |s, cx| s.drag_section_to(to, cx));
            });
        }
    })
}

fn section_row(
    section: HomeSection,
    index: usize,
    shown: bool,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> AnyElement {
    let (c, m) = (t.colors, t.metrics.clone());
    let (drag, toggle) = (shell.clone(), shell.clone());
    let title = section.title();
    let (name, height) = (title.clone(), row_height(t));
    div()
        .id(section.id())
        .relative()
        .flex()
        .items_center()
        .gap(m.space_3)
        .h(height)
        .px(m.space_3)
        .rounded(m.radius_lg)
        .text_size(m.text_base)
        .text_color(if shown { c.text } else { c.text_muted })
        .cursor_grab()
        .hover(|d| d.bg(c.hover))
        .child(
            Icon::new(IconName::Grip)
                .size(m.icon_sm)
                .color(c.text_muted),
        )
        .child(div().flex_1().min_w(Pixels::ZERO).truncate().child(title))
        .child(Switch::new("shown", shown).on_toggle(move |on, _, cx| {
            toggle.update(cx, |s, cx| s.show_home_section(section, on, cx))
        }))
        .child(on_section_drag(shell, true, Some(index)))
        .on_drag(SectionDragMark, move |_, held_at, _, cx| {
            drag.update(cx, |s, cx| s.start_section_drag(section, cx));
            let name = name.clone();
            cx.new(|_| DragPreview::text(name, PREVIEW, height).scaled(1., held_at))
        })
        .into_any_element()
}

/// The screen.
pub fn render(
    layout: &HomeLayout,
    drag: Option<SectionDrag>,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    let changed = *layout != HomeLayout::default();
    let layout = drag.map_or_else(|| layout.clone(), |d| d.applied(layout));
    let dragged = drag.map(|d| d.section);
    let sections = layout.order().iter().enumerate().map(|(i, section)| {
        if dragged == Some(*section) {
            return DropSlot::new(None, Some(row_height(t)), m.radius_lg).into_any_element();
        }
        section_row(*section, i, layout.is_shown(*section), shell, t)
    });
    let (drop, reset) = (shell.clone(), shell.clone());
    let list = rows(t)
        .relative()
        .child(on_section_drag(shell, false, None))
        .children(sections)
        .on_drop(move |_: &SectionDragMark, _, cx: &mut App| {
            drop.update(cx, |s, cx| s.drop_section(cx))
        });
    div()
        .flex()
        .flex_col()
        .gap(m.space_4)
        .p(m.space_8)
        .max_w(px(720.))
        .child(
            div()
                .text_size(m.text_title)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.text)
                .child(t_("home_layout.title")),
        )
        .child(
            div()
                .text_size(m.text_small)
                .text_color(c.text_muted)
                .child(t_("home_layout.hint")),
        )
        .child(list)
        .when(changed, |d| {
            let button = PillButton::new("home-layout-reset", t_("home_layout.reset"))
                .compact()
                .on_click(move |_, cx| {
                    reset.update(cx, |s, cx| s.set_home_layout(HomeLayout::default(), cx))
                });
            d.child(div().flex().justify_end().child(button))
        })
}
