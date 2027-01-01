//! Settings: the list of keyboard shortcuts, on a screen of its own.

use super::settings::{nav_row, row, rows};
use crate::shell_vm::ShellVm;
use crate::vm::Route;
use duckify_i18n::t as t_;
use duckify_theme::{Platform, Theme};
use gpui::{div, prelude::*, px, Div, Entity, FontWeight, SharedString};

/// Row in Settings.
pub fn entry(shell: &Entity<ShellVm>, t: &Theme) -> impl IntoElement {
    let route = Route::SettingsShortcuts;
    let title = t_("settings.shortcuts");
    nav_row("settings-shortcuts", &title, None, route, shell, t)
}

/// The screen.
pub fn render(t: &Theme) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    let p = t.platform.shortcut_prefix();
    let shortcuts: [(SharedString, String); 11] = [
        (t_("shortcuts.space").into(), t_("shortcuts.play_pause")),
        ("← / →".into(), t_("shortcuts.seek")),
        (format!("{p}F").into(), t_("shortcuts.search")),
        (format!("{p}L").into(), t_("shortcuts.saved")),
        (format!("{p}→ / {p}←").into(), t_("shortcuts.next_prev")),
        (format!("{p}[ / {p}]").into(), t_("shortcuts.back_forward")),
        (format!("{p}R").into(), t_("shortcuts.reload")),
        (
            if t.platform == Platform::MacOs {
                "⇧⌘M".into()
            } else {
                "Ctrl+Shift+M".into()
            },
            t_("shortcuts.mini_player"),
        ),
        (format!("{p}A").into(), t_("shortcuts.select_all")),
        (
            if t.platform == Platform::MacOs {
                "⌘ / ⇧".into()
            } else {
                "Ctrl / Shift".into()
            },
            t_("shortcuts.select_songs"),
        ),
        (format!("{p},").into(), t_("settings.title")),
    ];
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
                .child(t_("settings.shortcuts")),
        )
        .child(
            rows(t).children(
                shortcuts
                    .into_iter()
                    .map(|(keys, what)| row(t, &what, div().text_color(c.text_muted).child(keys))),
            ),
        )
}
