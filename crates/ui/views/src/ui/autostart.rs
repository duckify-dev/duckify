//! Starting with the system: its row in Settings.

use super::settings::row;
use crate::{AutostartHook, AutostartState};
use duckify_components::Switch;
use duckify_i18n::t as t_;
use duckify_theme::{Platform, Theme};
use gpui::{div, prelude::*, Div};
use std::sync::Arc;

pub fn entry(autostart: &Arc<dyn AutostartHook>, t: &Theme) -> Div {
    let m = &t.metrics;
    let state = autostart.state();
    let toggle = autostart.clone();
    let switch =
        Switch::new("autostart-switch", state == AutostartState::On).on_toggle(move |on, _, cx| {
            toggle.set(on);
            cx.refresh_windows();
        });
    let blocked = (state == AutostartState::Blocked).then(|| {
        div()
            .px(m.space_3)
            .pb(m.space_2)
            .text_size(m.text_small)
            .text_color(t.colors.text_muted)
            .child(t_(match t.platform {
                Platform::MacOs => "autostart.blocked_macos",
                Platform::Linux => "autostart.blocked_linux",
                Platform::Windows => "autostart.blocked",
            }))
    });
    div()
        .flex()
        .flex_col()
        .child(row(t, &t_("autostart.title"), switch))
        .children(blocked)
}
