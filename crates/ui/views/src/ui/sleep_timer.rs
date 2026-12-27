//! Settings: the row that sets the sleep timer and shows how much of it is left.

use super::settings::{row, settings_dropdown};
use crate::shell_vm::ShellVm;
use duckify_app::{Sleep, SleepTimer};
use duckify_i18n::{t as t_, tn};
use duckify_theme::Theme;
use gpui::{Div, Entity};

const CHOICES: [Option<SleepTimer>; 5] = [
    None,
    Some(SleepTimer::Minutes(15)),
    Some(SleepTimer::Minutes(30)),
    Some(SleepTimer::Minutes(60)),
    Some(SleepTimer::EndOfTrack),
];

fn choice_label(choice: Option<SleepTimer>) -> String {
    match choice {
        None => t_("sleep.off"),
        Some(SleepTimer::Minutes(n)) => tn("sleep.minutes", n.into()),
        Some(SleepTimer::EndOfTrack) => t_("sleep.end_of_track"),
    }
}

/// What the closed menu shows.
fn current_label(sleep: Option<Sleep>) -> String {
    match sleep.and_then(|s| s.minutes_left) {
        Some(n) => tn("sleep.left", n.into()),
        None => choice_label(sleep.map(|s| s.timer)),
    }
}

pub fn entry(sleep: Option<Sleep>, open: bool, shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let (toggle, pick) = (shell.clone(), shell.clone());
    let menu = settings_dropdown(
        "sleep-timer",
        current_label(sleep),
        CHOICES.map(choice_label).into(),
        CHOICES
            .iter()
            .position(|c| *c == sleep.map(|s| s.timer))
            .unwrap_or_default(),
        open,
        t,
        move |open, _, cx| toggle.update(cx, |s, cx| s.set_sleep_menu(open, cx)),
        move |index, _, cx| {
            pick.update(cx, |s, cx| {
                if let Some(choice) = CHOICES.get(index) {
                    s.app().set_sleep_timer(*choice);
                }
                s.set_sleep_menu(false, cx);
            });
        },
    );
    row(t, &t_("sleep.title"), menu)
}
