//! The dialog for changing one's own playlist.

use super::dialog;
use crate::shell_vm::{NewCover, PlaylistEditVm, ShellVm};
use duckify_components::{
    Cover, Icon, IconName, PillButton, PillStyle, Spinner, Switch, TextField,
};
use duckify_i18n::t as t_;
use duckify_theme::Theme;
use gpui::{
    div, hsla, img, prelude::*, px, AnyElement, App, Div, Entity, ExternalPaths, Focusable,
    ObjectFit, Pixels, SharedString, Stateful,
};

const WIDTH: Pixels = px(560.);
const COVER: Pixels = px(168.);

/// `closing`: how far the fade-out is (0..1), `None` while the dialog is open.
pub fn render(
    vm: &PlaylistEditVm,
    closing: Option<f32>,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    let (c, m) = (t.colors, &t.metrics);
    let title: SharedString = t_("edit_playlist.title").into();
    let fields = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(Pixels::ZERO)
        .gap(m.space_3)
        .child(field(&vm.name, &vm.description, shell))
        .child(field(&vm.description, &vm.name, shell));
    let main = div()
        .flex()
        .gap(m.space_6)
        .child(cover(vm, shell, t))
        .child(fields);
    let hint = t_(if vm.collaborative {
        "edit_playlist.collaborative_hint"
    } else if vm.public {
        "edit_playlist.public_hint"
    } else {
        "edit_playlist.private_hint"
    });
    let toggle = shell.clone();
    let visibility = div()
        .flex()
        .items_center()
        .gap(m.space_4)
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .child(t_("edit_playlist.public"))
                .child(
                    div()
                        .text_size(m.text_small)
                        .text_color(c.text_muted)
                        .whitespace_normal()
                        .child(hint),
                ),
        )
        .when(!vm.collaborative, |d| {
            d.child(
                Switch::new("playlist-public", vm.public).on_toggle(move |on, _, cx| {
                    toggle.update(cx, |s, cx| s.set_playlist_public(on, cx))
                }),
            )
        });
    let (cancel, save) = (shell.clone(), shell.clone());
    let buttons = div()
        .flex()
        .justify_end()
        .gap(m.space_3)
        .pt(m.space_3)
        .child(
            PillButton::new("playlist-edit-cancel", t_("menu.cancel"))
                .compact()
                .on_click(move |_, cx| cancel.update(cx, |s, cx| s.close_playlist_edit(cx))),
        )
        .child(
            PillButton::new("playlist-edit-save", t_("menu.save"))
                .compact()
                .style(PillStyle::Primary)
                .on_click(move |_, cx| save.update(cx, |s, cx| s.save_playlist_edit(cx))),
        );
    let problem = vm.problem.clone().map(|problem| {
        div()
            .text_size(m.text_small)
            .text_color(c.danger)
            .whitespace_normal()
            .child(problem)
    });
    let content = [dialog::title(title.clone(), t), main]
        .into_iter()
        .chain(problem)
        .chain([visibility, buttons]);
    dialog::card(&title, WIDTH, content, closing, t, cx)
}

/// Tab goes to the `other` field, and Escape closes the dialog: the field itself would
/// only clear the text.
fn field(field: &Entity<TextField>, other: &Entity<TextField>, shell: &Entity<ShellVm>) -> Div {
    let (shell, other) = (shell.clone(), other.clone());
    div()
        .capture_key_down(move |e, window, cx| match e.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                shell.update(cx, |s, cx| s.close_playlist_edit(cx));
            }
            "tab" => {
                cx.stop_propagation();
                other.read(cx).focus_handle(cx).focus(window, cx);
            }
            _ => {}
        })
        .child(field.clone())
}

/// Click it to choose a picture, or drop one on it.
fn cover(vm: &PlaylistEditVm, shell: &Entity<ShellVm>, t: &Theme) -> Stateful<Div> {
    let m = &t.metrics;
    let radius = m.radius_inner;
    let (choose, drop) = (shell.clone(), shell.clone());
    let picture = match &vm.cover {
        NewCover::Ready { shown, .. } => img(shown.clone())
            .size_full()
            .rounded(radius)
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        NewCover::None | NewCover::Reading => Cover::new(vm.cover_seed.clone(), COVER)
            .url(vm.cover_url.clone())
            .radius(radius)
            .into_any_element(),
    };
    let sign = if matches!(vm.cover, NewCover::Reading) {
        Spinner::new("playlist-cover-reading")
            .size(m.icon_md)
            .into_any_element()
    } else {
        Icon::new(IconName::Pencil)
            .size(m.icon_sm)
            .color(gpui::white())
            .into_any_element()
    };
    let label = div()
        .absolute()
        .bottom(m.space_2)
        .left(m.space_2)
        .right(m.space_2)
        .flex()
        .items_center()
        .justify_center()
        .gap(m.space_2)
        .py(m.space_1)
        .rounded(m.radius_lg)
        .bg(hsla(0., 0., 0., 0.6))
        .text_size(m.text_small)
        .text_color(gpui::white())
        .child(sign)
        .child(t_("edit_playlist.change_cover"));
    let accent = t.colors.accent;
    div()
        .id("playlist-cover")
        .relative()
        .flex_none()
        .size(COVER)
        .rounded(radius)
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .drag_over::<ExternalPaths>(move |s, _, _, _| s.border_2().border_color(accent))
        .on_drop(move |files: &ExternalPaths, _, cx| {
            if let Some(path) = files.paths().first().cloned() {
                drop.update(cx, |s, cx| s.read_playlist_cover(path, cx));
            }
        })
        .on_click(move |_, _, cx| choose.update(cx, |s, cx| s.choose_playlist_cover(cx)))
        .child(picture)
        .child(label)
}
