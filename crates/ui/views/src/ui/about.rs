//! Settings: what this program is, its version, where it comes from and its updates.

use super::settings::{group, rows};
use crate::shell_vm::ShellVm;
use crate::UpdateHook;
use duckify_components::{PillButton, PillStyle};
use duckify_i18n::{t as t_, tf};
use duckify_theme::Theme;
use gpui::{div, prelude::*, Div, Entity, FontWeight};
use std::sync::Arc;

pub const REPOSITORY: &str = "https://github.com/duckify-dev/duckify";

pub fn render(updates: Option<&Arc<dyn UpdateHook>>, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    let version = tf("about.version", &[("version", &env!("CARGO_PKG_VERSION"))]);
    let card = rows(t)
        .child(
            div()
                .flex()
                .items_center()
                .gap(m.space_3)
                .px(m.space_3)
                .py(m.space_2)
                .child(
                    div()
                        .flex_1()
                        .child(
                            div()
                                .text_size(m.text_base)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text)
                                .child("Duckify"),
                        )
                        .child(
                            div()
                                .text_size(m.text_small)
                                .text_color(c.text_muted)
                                .child(version),
                        ),
                )
                .child(
                    PillButton::new("about-source", t_("about.source"))
                        .compact()
                        .style(PillStyle::Secondary)
                        .on_click(|_, cx| cx.open_url(REPOSITORY)),
                ),
        )
        .when_some(updates, |d, updates| {
            d.child(super::update::rows(updates, shell, t))
        });
    group(t, t_("about.title"), card)
}
