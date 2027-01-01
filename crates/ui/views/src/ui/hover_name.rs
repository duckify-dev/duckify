//! Names that fade in next to a button, once the pointer has stayed on it for a while.

use crate::shell_vm::{Named, ShellVm};
use gpui::{
    prelude::*, Animation, AnimationExt, AnyElement, App, Div, Entity, SharedString, Stateful,
};
use std::time::Duration;

const FADE_IN: Duration = Duration::from_millis(160);

/// Tells the shell when the pointer comes over `button` and when it leaves.
pub(super) fn watch(button: Stateful<Div>, item: Named, shell: &Entity<ShellVm>) -> Stateful<Div> {
    let shell = shell.clone();
    button.on_hover(move |over, _, cx| {
        shell.update(cx, |s, cx| s.hover_name(item.clone(), *over, cx));
    })
}

/// The label with the name of `item`, if it should show now.
pub(super) fn shown(
    item: &Named,
    shell: &Entity<ShellVm>,
    cx: &App,
    label: impl FnOnce() -> Div,
) -> Option<AnyElement> {
    if !shell.read(cx).shows_name(item) {
        return None;
    }
    if cx.reduce_motion() {
        return Some(label().into_any_element());
    }
    let id = SharedString::from(format!("name-in-{item:?}"));
    let fade = Animation::new(FADE_IN).with_easing(gpui::ease_out_quint());
    Some(
        label()
            .with_animation(id, fade, |d, v| d.opacity(v))
            .into_any_element(),
    )
}
