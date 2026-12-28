//! Light or dark: keeps the choice from Settings and, while that is "as the system",
//! follows the system also when it changes during the run.

use crate::CurrentVm;
use duckify_theme::{ActiveTheme, Appearance, AppearanceMode, Theme};
use gpui::{App, Global, Window, WindowAppearance};

struct Mode(AppearanceMode);

impl Global for Mode {}

/// What is chosen in Settings.
pub(crate) fn mode(cx: &App) -> AppearanceMode {
    cx.try_global::<Mode>().map(|m| m.0).unwrap_or_default()
}

/// Sets the choice; gives the appearance to show now.
pub(crate) fn set_mode(mode: AppearanceMode, cx: &mut App) -> Appearance {
    cx.set_global(Mode(mode));
    mode.resolve(of_system(cx.window_appearance()))
}

/// Keeps the theme right for as long as `window` is open. Without any window nobody tells
/// about a change, so it is also checked now.
pub(crate) fn follow_system(window: &Window, cx: &mut App) {
    show(window.appearance(), cx);
    window
        .observe_window_appearance(|window, cx| show(window.appearance(), cx))
        .detach();
}

fn show(system: WindowAppearance, cx: &mut App) {
    let appearance = mode(cx).resolve(of_system(system));
    if cx.theme().appearance == appearance {
        return;
    }
    match cx.try_global::<CurrentVm>().and_then(|c| c.0.upgrade()) {
        Some(vm) => vm.update(cx, |vm, cx| vm.show_appearance(appearance, cx)),
        None => Theme::set_appearance(cx, appearance),
    }
    cx.refresh_windows();
}

fn of_system(appearance: WindowAppearance) -> Appearance {
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => Appearance::Light,
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Appearance::Dark,
    }
}
