//! The player bar on Liquid Glass: only the controls, in a clear window over the glass.
//! See `crate::glass` for why they have a window of their own.

use super::player_bar::{self, Surface};
use super::shell::Shell;
use super::{hover_name, sidebar};
use crate::glass::{self, Glass, Placement};
use crate::shell_vm::{Named, ShellVm};
use crate::vm::NavSection;
use duckify_theme::ActiveTheme;
use gpui::{
    div, prelude::*, App, Context, Entity, FontWeight, Subscription, Window,
    WindowBackgroundAppearance, WindowHandle, WindowKind, WindowOptions,
};
use std::rc::Rc;

pub struct GlassBar {
    vm: Entity<ShellVm>,
    _sub: Subscription,
}

impl Render for GlassBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.vm.read(cx).volume_animating() {
            window.request_animation_frame();
        }
        let t = cx.theme().clone();
        let m = &t.metrics;
        let width = window.viewport_size().width;
        let (vm, left_settings) = (self.vm.clone(), self.vm.clone());
        let settings = Named::Section(NavSection::Settings);
        // The button is not there while the lyrics fill the window.
        let settings_name = (!self.vm.read(cx).lyrics_full())
            .then(|| {
                hover_name::shown(&settings, &self.vm, cx, || {
                    sidebar::settings_name_on_glass(&t)
                })
            })
            .flatten();
        div()
            .size_full()
            .text_color(t.colors.text)
            .text_size(m.text_base)
            .font_family(m.font_family.clone())
            .font_weight(FontWeight::NORMAL)
            // The main window does not hear about this click: it would close its menu and
            // take the focus from a text field.
            .capture_any_mouse_down(move |_, _, cx| {
                vm.update(cx, |s, cx| {
                    s.close_menu(cx);
                    s.cancel_name(cx);
                });
                in_main_window(cx, Shell::focus_page);
            })
            // The main window may not hear that the pointer went from its button to here.
            .on_mouse_move(move |_, _, cx| {
                left_settings.update(cx, |s, cx| s.hover_name(settings.clone(), false, cx))
            })
            .child(player_bar::of_shell(
                &self.vm,
                Surface::Glass,
                width,
                &t,
                cx,
            ))
            .children(settings_name)
    }
}

/// Runs `f` in the full window, once the bar is done with the event.
pub fn in_main_window(
    cx: &mut App,
    f: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
) {
    cx.defer(move |cx| {
        if let Some(main) = crate::main_window(cx) {
            let _ = main.update(cx, f);
        }
    });
}

/// The glass of one main window and the controls over it.
pub struct Attached {
    glass: Rc<Glass>,
    window: WindowHandle<GlassBar>,
    placed: Option<Placement>,
}

impl Attached {
    /// Moves, shows or hides both, if anything changed.
    pub fn place(&mut self, to: Placement, cx: &App) {
        if self.placed == Some(to) {
            return;
        }
        self.placed = Some(to);
        let glass = self.glass.clone();
        cx.spawn(async move |_| glass.place(&to)).detach();
    }

    pub fn close(self, cx: &App) {
        cx.spawn(async move |cx| close(&self.glass, self.window, cx))
            .detach();
    }
}

fn close(glass: &Glass, window: WindowHandle<GlassBar>, cx: &mut gpui::AsyncApp) {
    glass.detach();
    let _ = window.update(cx, |_, window, _| window.remove_window());
}

/// Gives the main window its glass, if this macOS has it. Until then, and if it fails, the
/// bar is painted as on other systems.
pub fn attach(vm: &Entity<ShellVm>, main: &Window, cx: &mut Context<Shell>) {
    if !glass::available() {
        return;
    }
    let Some(main) = glass::view_of(main) else {
        return;
    };
    let options = WindowOptions {
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("duckify".into()),
        ..Default::default()
    };
    let vm = vm.clone();
    let opening = cx.open_window(options, move |_, cx| {
        cx.new(|cx| GlassBar {
            _sub: cx.observe(&vm, |_, _, cx| cx.notify()),
            vm,
        })
    });
    cx.spawn(async move |shell, cx| {
        let window = match opening.await {
            Ok(window) => window,
            Err(error) => {
                tracing::warn!(%error, "could not open the window over the glass");
                return;
            }
        };
        let controls = window.update(cx, |_, window, _| glass::view_of(window));
        let glass = controls.ok().flatten();
        let Some(glass) = glass.and_then(|controls| Glass::attach(&main, &controls)) else {
            tracing::warn!("could not attach the glass to the window");
            let _ = window.update(cx, |_, window, _| window.remove_window());
            return;
        };
        let glass = Rc::new(glass);
        let attached = Attached {
            glass: glass.clone(),
            window,
            placed: None,
        };
        let kept = shell.update(cx, |shell, cx| shell.set_glass(attached, cx));
        if kept.is_err() {
            // The main window was closed in the meantime.
            close(&glass, window, cx);
        }
    })
    .detach();
}
