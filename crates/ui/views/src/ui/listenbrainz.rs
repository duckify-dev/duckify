//! Settings: recording what the user listens to on ListenBrainz.

use super::settings::{group, row, rows};
use crate::{ListenBrainzHook, ListenBrainzStatus, ShellVm};
use duckify_components::{PillButton, PillStyle, Spinner, Switch};
use duckify_i18n::{t as t_, tf, tn};
use duckify_theme::Theme;
use gpui::{div, prelude::*, Div, Entity};
use std::sync::Arc;

/// Shows the user's token, after a sign-in.
const TOKEN_PAGE: &str = "https://listenbrainz.org/profile/";

pub fn render(listenbrainz: &Arc<dyn ListenBrainzHook>, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let m = &t.metrics;
    let note = |s: String| {
        div()
            .px(m.space_3)
            .pb(m.space_2)
            .text_size(m.text_small)
            .text_color(t.colors.text_muted)
            .child(s)
    };
    let button = |id: &'static str, label: &str, does: fn(&dyn ListenBrainzHook)| {
        let listenbrainz = listenbrainz.clone();
        PillButton::new(id, t_(label))
            .compact()
            .on_click(move |_, _| does(&*listenbrainz))
    };
    let disconnect = || {
        button("listenbrainz-disconnect", "listenbrainz.disconnect", |l| {
            l.disconnect()
        })
    };
    let buttons = || div().flex().gap(m.space_3);
    let connect = || {
        buttons()
            .child(
                PillButton::new("listenbrainz-token-page", t_("listenbrainz.get_token"))
                    .compact()
                    .on_click(|_, cx| cx.open_url(TOKEN_PAGE)),
            )
            .child(paste_token(listenbrainz, shell))
    };
    let card = match listenbrainz.status() {
        ListenBrainzStatus::Disconnected => rows(t)
            .child(row(t, &t_("listenbrainz.not_connected"), connect()))
            .child(note(t_("listenbrainz.about")))
            .child(note(t_("listenbrainz.public"))),
        ListenBrainzStatus::Failed => rows(t)
            .child(row(t, &t_("listenbrainz.failed"), connect()))
            .child(note(t_("listenbrainz.failed_hint"))),
        ListenBrainzStatus::WrongToken => rows(t)
            .child(row(t, &t_("listenbrainz.wrong_token"), connect()))
            .child(note(t_("listenbrainz.wrong_token_hint"))),
        ListenBrainzStatus::Connecting => rows(t).child(row(
            t,
            &t_("listenbrainz.checking"),
            div()
                .flex()
                .items_center()
                .gap(m.space_3)
                .child(Spinner::new("listenbrainz-waiting").size(m.icon_sm))
                .child(button("listenbrainz-cancel", "auth.cancel", |l| l.cancel())),
        )),
        ListenBrainzStatus::Expired { user } => rows(t)
            .child(row(
                t,
                &tf("listenbrainz.expired", &[("user", &user)]),
                buttons().child(disconnect()).child(connect()),
            ))
            .child(note(t_("listenbrainz.expired_hint"))),
        ListenBrainzStatus::Connected { user, unsent } => rows(t)
            .child(row(
                t,
                &tf("listenbrainz.connected", &[("user", &user)]),
                disconnect(),
            ))
            .child(note(if unsent > 0 {
                tn("listenbrainz.unsent", unsent as u64)
            } else {
                t_("listenbrainz.recording")
            }))
            .children(listenbrainz.records_soloist().map(|on| {
                let listenbrainz = listenbrainz.clone();
                let switch =
                    Switch::new("listenbrainz-soloist-switch", on).on_toggle(move |on, _, cx| {
                        listenbrainz.set_records_soloist(on);
                        cx.refresh_windows();
                    });
                div()
                    .flex()
                    .flex_col()
                    .child(row(t, &t_("listenbrainz.soloist"), switch))
                    .child(note(t_("listenbrainz.soloist_hint")))
            })),
    };
    group(t, "ListenBrainz".into(), card)
}

/// Tokens are long and copied from a page, so there is no text field for them.
fn paste_token(listenbrainz: &Arc<dyn ListenBrainzHook>, shell: &Entity<ShellVm>) -> PillButton {
    let (listenbrainz, shell) = (listenbrainz.clone(), shell.clone());
    PillButton::new("listenbrainz-paste-token", t_("listenbrainz.paste_token"))
        .compact()
        .style(PillStyle::Primary)
        .on_click(move |_, cx| {
            let text = cx.read_from_clipboard().and_then(|c| c.text());
            if !listenbrainz.connect(&text.unwrap_or_default()) {
                shell.read(cx).app().notice(t_("listenbrainz.not_a_token"));
            }
        })
}
