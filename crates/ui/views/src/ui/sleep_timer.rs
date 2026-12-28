//! Settings: the row that sets the sleep timer and shows how much of it is left.

use super::settings::{row, Choice};
use crate::shell_vm::{Dropdown, ShellVm};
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

pub fn entry(
    sleep: Option<Sleep>,
    open: Option<Dropdown>,
    shell: &Entity<ShellVm>,
    t: &Theme,
) -> Div {
    let chosen = sleep.map(|s| s.timer);
    let menu = Choice {
        shown: Some(current_label(sleep)),
        ..Choice::new(Dropdown::Sleep, CHOICES, choice_label, chosen)
    }
    .render(open, shell, t, |choice, s, _| {
        s.app().set_sleep_timer(choice)
    });
    row(t, &t_("sleep.title"), menu)
}
