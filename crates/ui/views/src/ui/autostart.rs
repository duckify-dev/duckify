//! Starting with the system: its row in Settings.

use super::settings::{row, row_with_hint};
use crate::{AutostartHook, AutostartState};
use duckify_components::Switch;
use duckify_i18n::t as t_;
use duckify_theme::{Platform, Theme};
use gpui::Div;
use std::sync::Arc;

pub fn entry(autostart: &Arc<dyn AutostartHook>, t: &Theme) -> Div {
    let state = autostart.state();
    let toggle = autostart.clone();
    let switch =
        Switch::new("autostart-switch", state == AutostartState::On).on_toggle(move |on, _, cx| {
            toggle.set(on);
            cx.refresh_windows();
        });
    let title = t_("autostart.title");
    if state != AutostartState::Blocked {
        return row(t, &title, switch);
    }
    let blocked = t_(match t.platform {
        Platform::MacOs => "autostart.blocked_macos",
        Platform::Linux => "autostart.blocked_linux",
        Platform::Windows => "autostart.blocked",
    });
    row_with_hint(t, &title, blocked, switch)
}
