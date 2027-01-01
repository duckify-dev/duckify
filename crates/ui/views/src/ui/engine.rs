//! Settings: which player plays, and the setup of Spotify Soloist.

use super::dialog;
use super::settings::{card, group, row, row_with_hint, Choice};
use crate::shell_vm::{Dropdown, ShellVm};
use crate::{EngineHook, EngineStatus};
use duckify_components::{Icon, IconName, PillButton, PillStyle, Switch, TextField};
use duckify_domain::Normalization;
use duckify_i18n::{t as t_, tf};
use duckify_theme::Theme;
use gpui::{div, prelude::*, px, AnyElement, App, Div, Entity, Pixels, SharedString};
use std::sync::Arc;

const KEY_PAGE: &str = "https://developer.spotify.com/dashboard/soloist";

/// `mark`: how strongly the section is highlighted (0..1).
pub fn render(
    engine: &Arc<dyn EngineHook>,
    shell: &Entity<ShellVm>,
    t: &Theme,
    mark: f32,
    open: Option<Dropdown>,
) -> Div {
    let c = t.colors;
    let selected = engine.selected();
    let status = engine.status();
    let choice = {
        let engine = engine.clone();
        Switch::new("soloist-switch", selected).on_toggle(move |on, _, cx| {
            engine.select(on);
            cx.refresh_windows();
        })
    };
    let mut about = t_("engine.about");
    if !engine.captures_audio() {
        about = format!("{about} {}", t_("engine.no_audio_control"));
    }
    let mut card = card(t).child(row_with_hint(t, &t_("engine.use_soloist"), about, choice));
    if selected != status.is_some() {
        let shell = shell.clone();
        card = card.child(row(
            t,
            &t_("engine.restart_needed"),
            PillButton::new("engine-restart", t_("engine.restart"))
                .compact()
                .style(PillStyle::Primary)
                .on_click(move |_, cx| shell.update(cx, |s, cx| s.restart_for_engine(cx))),
        ));
    }
    if selected {
        // What needs the user goes before what they may want to change.
        card = card
            .children(status.iter().filter_map(|s| status_row(s, engine, t)))
            .children(status.iter().map(|s| key_row(s, engine, shell, t)))
            .child(row_with_hint(
                t,
                &t_("engine.normalization"),
                t_("engine.normalization_about"),
                normalization(engine, shell, t, open),
            ))
            .child(device_name(engine, shell, t));
    }
    let card = card.when(mark > 0., |d| {
        d.bg(c.card.blend(c.accent.opacity(0.22 * mark)))
    });
    group(t, t_("engine.title"), card)
}

/// `None` while the key is missing: its own row says so.
fn status_row(status: &EngineStatus, engine: &Arc<dyn EngineHook>, t: &Theme) -> Option<Div> {
    let m = &t.metrics;
    let title = t_("engine.status");
    let value = |label: &str| {
        div()
            .text_size(m.text_small)
            .text_color(t.colors.text_muted)
            .child(t_(label))
    };
    Some(match status {
        EngineStatus::NeedsKey => return None,
        EngineStatus::Downloading => row(t, &title, value("engine.downloading")),
        EngineStatus::Starting => row(t, &title, value("engine.starting")),
        EngineStatus::Connecting => row(t, &title, value("engine.connecting")),
        EngineStatus::Ready => row(t, &title, value("engine.ready")),
        EngineStatus::Pairing(name) => {
            let help = tf("engine.pairing_help", &[("name", name)]);
            row_with_hint(t, &t_("engine.pairing"), help, div())
        }
        EngineStatus::Failed(error) => {
            let engine = engine.clone();
            let retry = PillButton::new("engine-retry", t_("engine.retry"))
                .compact()
                .on_click(move |_, _| engine.retry());
            let value = div()
                .flex()
                .items_center()
                .gap(m.space_3)
                .child(
                    Icon::new(IconName::Warning)
                        .size(m.icon_sm)
                        .color(t.colors.danger),
                )
                .child(retry);
            row_with_hint(t, &t_("engine.failed"), error.clone(), value)
        }
    })
}

fn key_row(
    status: &EngineStatus,
    engine: &Arc<dyn EngineHook>,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> Div {
    let needed = *status == EngineStatus::NeedsKey;
    let buttons = div()
        .flex()
        .gap(t.metrics.space_3)
        .child(
            PillButton::new("engine-key-page", t_("engine.get_key"))
                .compact()
                .on_click(|_, cx| cx.open_url(KEY_PAGE)),
        )
        .child(paste_key(engine, shell, needed));
    if needed {
        row_with_hint(t, &t_("engine.needs_key"), t_("engine.key_help"), buttons)
    } else {
        row(t, &t_("engine.key"), buttons)
    }
}

/// The name in Spotify Connect; the button opens [`name_dialog`].
fn device_name(engine: &Arc<dyn EngineHook>, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let m = &t.metrics;
    let shell = shell.clone();
    let change = PillButton::new("device-name-change", t_("engine.device_name_change"))
        .compact()
        .on_click(move |window, cx| {
            // The click ends here: the window would take the focus from the field that opens.
            cx.stop_propagation();
            shell.update(cx, |s, cx| s.start_connect_name(window, cx))
        });
    let value = div()
        .flex()
        .flex_1()
        .min_w(Pixels::ZERO)
        .items_center()
        .justify_end()
        .gap(m.space_4)
        .child(
            div()
                .truncate()
                .text_size(m.text_small)
                .text_color(t.colors.text_muted)
                .child(engine.connect_name()),
        )
        .child(change);
    row(t, &t_("engine.device_name"), value)
}

/// `closing`: how far the fade-out is (0..1), `None` while the dialog is open.
pub fn name_dialog(
    field: &Entity<TextField>,
    closing: Option<f32>,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    let m = &t.metrics;
    let title: SharedString = t_("engine.device_name").into();
    let (escape, cancel, save) = (shell.clone(), shell.clone(), shell.clone());
    let about = div()
        .text_size(m.text_small)
        .text_color(t.colors.text_muted)
        .whitespace_normal()
        .child(t_("engine.device_name_about"));
    let field = div()
        // The field itself would only clear the text.
        .capture_key_down(move |e, _, cx| {
            if e.keystroke.key == "escape" {
                cx.stop_propagation();
                escape.update(cx, |s, cx| s.cancel_connect_name(cx));
            }
        })
        .child(field.clone());
    let buttons = div()
        .flex()
        .justify_end()
        .gap(m.space_3)
        .pt(m.space_3)
        .child(
            PillButton::new("device-name-cancel", t_("menu.cancel"))
                .compact()
                .on_click(move |_, cx| cancel.update(cx, |s, cx| s.cancel_connect_name(cx))),
        )
        .child(
            PillButton::new("device-name-save", t_("menu.save"))
                .compact()
                .style(PillStyle::Primary)
                .on_click(move |_, cx| save.update(cx, |s, cx| s.finish_connect_name(cx))),
        );
    let content = [dialog::title(title.clone(), t), about, field, buttons];
    dialog::card(&title, px(400.), content, closing, t, cx)
}

fn normalization(
    engine: &Arc<dyn EngineHook>,
    shell: &Entity<ShellVm>,
    t: &Theme,
    open: Option<Dropdown>,
) -> Div {
    let label = |n: Normalization| {
        t_(match n {
            Normalization::Off => "engine.normalization_off",
            Normalization::Quiet => "engine.normalization_quiet",
            Normalization::Normal => "engine.normalization_normal",
            Normalization::Loud => "engine.normalization_loud",
        })
    };
    let chosen = engine.normalization();
    let engine = engine.clone();
    Choice::new(Dropdown::Normalization, Normalization::ALL, label, chosen).render(
        open,
        shell,
        t,
        move |n, _, _| {
            if n != chosen {
                engine.set_normalization(n);
            }
        },
    )
}

/// Keys are long and copied from a page, so there is no text field for them.
fn paste_key(engine: &Arc<dyn EngineHook>, shell: &Entity<ShellVm>, needed: bool) -> PillButton {
    let (engine, shell) = (engine.clone(), shell.clone());
    PillButton::new("engine-paste-key", t_("engine.paste_key"))
        .compact()
        .style(if needed {
            PillStyle::Primary
        } else {
            PillStyle::Secondary
        })
        .on_click(move |_, cx| {
            let text = cx.read_from_clipboard().and_then(|c| c.text());
            if !engine.set_key(&text.unwrap_or_default()) {
                shell.read(cx).app().notice(t_("engine.bad_key"));
            }
        })
}
