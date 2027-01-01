//! Settings: what this program is, its version, where it comes from and its updates.

use super::settings::{card, group, row_with_hint};
use crate::shell_vm::ShellVm;
use crate::UpdateHook;
use duckify_components::PillButton;
use duckify_i18n::{t as t_, tf};
use duckify_theme::Theme;
use gpui::{prelude::*, Div, Entity};
use std::sync::Arc;

pub const REPOSITORY: &str = "https://github.com/duckify-dev/duckify";

pub fn render(updates: Option<&Arc<dyn UpdateHook>>, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let version = tf("about.version", &[("version", &env!("CARGO_PKG_VERSION"))]);
    let source = PillButton::new("about-source", t_("about.source"))
        .compact()
        .on_click(|_, cx| cx.open_url(REPOSITORY));
    let card = card(t)
        .child(row_with_hint(t, "Duckify", version, source))
        .children(
            updates
                .into_iter()
                .flat_map(|updates| super::update::rows(updates, shell, t)),
        );
    group(t, t_("about.title"), card)
}
