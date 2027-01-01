//! Settings: which player plays, and the setup of Spotify Soloist.

use super::settings::{group, row, rows, Choice};
use crate::shell_vm::{Dropdown, ShellVm};
use crate::{EngineHook, EngineStatus};
use duckify_components::{PillButton, PillStyle, Switch, TextField};
use duckify_domain::Normalization;
use duckify_i18n::{t as t_, tf};
use duckify_theme::Theme;
use gpui::{div, prelude::*, px, Context, Div, Entity, Pixels, Window};
use std::sync::Arc;

const KEY_PAGE: &str = "https://developer.spotify.com/dashboard/soloist";

/// `mark`: how strongly the section is highlighted (0..1).
pub fn render(
    engine: &Arc<dyn EngineHook>,
    shell: &Entity<ShellVm>,
    t: &Theme,
    mark: f32,
    open: Option<Dropdown>,
    naming: Option<Entity<TextField>>,
) -> Div {
    let (c, m) = (t.colors, t.metrics.clone());
    let note = |s: String| {
        div()
            .px(m.space_3)
            .pb(m.space_2)
            .text_size(m.text_small)
            .text_color(c.text_muted)
            .child(s)
    };
    let selected = engine.selected();
    let status = engine.status();
    let choice = {
        let engine = engine.clone();
        Switch::new("soloist-switch", selected).on_toggle(move |on, _, cx| {
            engine.select(on);
            cx.refresh_windows();
        })
    };
    let card = rows(t)
        .when(mark > 0., |d| {
            d.bg(c.card.blend(c.accent.opacity(0.22 * mark)))
        })
        .child(row(t, &t_("engine.use_soloist"), choice))
        .child(note(t_("engine.about")))
        .when(!engine.captures_audio(), |d| {
            d.child(note(t_("engine.no_audio_control")))
        })
        .when(selected != status.is_some(), |d| {
            let shell = shell.clone();
            d.child(row(
                t,
                &t_("engine.restart_needed"),
                PillButton::new("engine-restart", t_("engine.restart"))
                    .compact()
                    .style(PillStyle::Primary)
                    .on_click(move |_, cx| shell.update(cx, |s, cx| s.restart_for_engine(cx))),
            ))
        })
        .when(selected, |d| {
            d.child(row(
                t,
                &t_("engine.normalization"),
                normalization(engine, shell, t, open),
            ))
            .child(note(t_("engine.normalization_about")))
            .child(device_name(engine, naming, shell, t))
            .child(note(t_("engine.device_name_about")))
        })
        .when_some(status.filter(|_| selected), |d, status| {
            let (label, help) = describe(&status);
            let failed = matches!(status, EngineStatus::Failed(_));
            d.child(row(
                t,
                &t_("engine.status"),
                div().text_color(c.text_muted).child(label),
            ))
            .when_some(help, |d, help| d.child(note(help)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(m.space_3)
                    .px(m.space_3)
                    .py(m.space_2)
                    .when(failed, |d| {
                        let engine = engine.clone();
                        d.child(
                            PillButton::new("engine-retry", t_("engine.retry"))
                                .compact()
                                .on_click(move |_, _| engine.retry()),
                        )
                    })
                    .child(
                        PillButton::new("engine-key-page", t_("engine.get_key"))
                            .compact()
                            .on_click(|_, cx| cx.open_url(KEY_PAGE)),
                    )
                    .child(paste_key(engine, shell, status == EngineStatus::NeedsKey)),
            )
        });
    group(t, t_("engine.title"), card)
}

/// The name in Spotify Connect, or the field for another one.
fn device_name(
    engine: &Arc<dyn EngineHook>,
    naming: Option<Entity<TextField>>,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> Div {
    let m = t.metrics.clone();
    // The click ends here: the window would take the focus from the field that opens.
    let action =
        |id: &'static str, label: &str, f: fn(&mut ShellVm, &mut Window, &mut Context<ShellVm>)| {
            let shell = shell.clone();
            PillButton::new(id, t_(label))
                .compact()
                .on_click(move |window, cx| {
                    cx.stop_propagation();
                    shell.update(cx, |s, cx| f(s, window, cx))
                })
        };
    let line = || {
        div()
            .flex()
            .flex_1()
            .min_w(Pixels::ZERO)
            .items_center()
            .justify_end()
            .gap(m.space_2)
    };
    let value = match naming {
        Some(field) => {
            let cancel = shell.clone();
            line()
                // The field itself would only clear the text.
                .capture_key_down(move |e, _, cx| {
                    if e.keystroke.key == "escape" {
                        cx.stop_propagation();
                        cancel.update(cx, |s, cx| s.cancel_connect_name(cx));
                    }
                })
                .child(div().w(px(280.)).min_w(Pixels::ZERO).child(field))
                .child(
                    action("device-name-save", "engine.device_name_save", |s, _, cx| {
                        s.finish_connect_name(cx)
                    })
                    .style(PillStyle::Primary),
                )
                .child(action("device-name-cancel", "menu.cancel", |s, _, cx| {
                    s.cancel_connect_name(cx)
                }))
        }
        None => line()
            .child(
                div()
                    .truncate()
                    .text_color(t.colors.text_muted)
                    .child(engine.connect_name()),
            )
            .child(action(
                "device-name-change",
                "engine.device_name_change",
                |s, window, cx| s.start_connect_name(window, cx),
            )),
    };
    row(t, &t_("engine.device_name"), value)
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

fn describe(status: &EngineStatus) -> (String, Option<String>) {
    match status {
        EngineStatus::NeedsKey => (t_("engine.needs_key"), Some(t_("engine.key_help"))),
        EngineStatus::Downloading => (t_("engine.downloading"), None),
        EngineStatus::Starting => (t_("engine.starting"), None),
        EngineStatus::Connecting => (t_("engine.connecting"), None),
        EngineStatus::Pairing(name) => (
            t_("engine.pairing"),
            Some(tf("engine.pairing_help", &[("name", name)])),
        ),
        EngineStatus::Ready => (t_("engine.ready"), None),
        EngineStatus::Failed(e) => (t_("engine.failed"), Some(e.clone())),
    }
}
