//! Apple's Liquid Glass (`NSGlassEffectView`, macOS 26 and later) under the player bar.
//!
//! GPUI draws a whole window into one layer. The glass lies above that layer, so it bends
//! what the app draws there. The controls must not be under the glass, so they are in a
//! window of their own: a clear one, attached to the main window and exactly over the glass.
//!
//! AppKit calls back into GPUI when windows change, so `attach`, `place` and `detach` must
//! run while nothing of GPUI is borrowed (in a spawned task, outside `update`).

#![allow(unsafe_code)]

use gpui::Window;
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSAutoresizingMaskOptions, NSNormalWindowLevel, NSPanel, NSView, NSWindow,
    NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Where the glass is in the main window, in points from its edges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placement {
    pub left: f64,
    pub right: f64,
    pub bottom: f64,
    pub height: f64,
    pub radius: f64,
    pub dark: bool,
    pub visible: bool,
    /// Size of the main window: the controls do not follow it by themselves.
    pub window: (f64, f64),
}

fn class() -> Option<&'static AnyClass> {
    AnyClass::get(c"NSGlassEffectView")
}

/// Whether this macOS has Liquid Glass.
pub(crate) fn available() -> bool {
    class().is_some()
}

/// The view GPUI draws the window in.
pub(crate) fn view_of(window: &Window) -> Option<Retained<NSView>> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: the handle of an open window holds its NSView.
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }
}

pub(crate) struct Glass {
    glass: Retained<NSView>,
    main: Retained<NSWindow>,
    controls: Retained<NSWindow>,
}

impl Glass {
    /// Puts the glass above what `main` draws and prepares the window of `controls`, which
    /// must not be shown yet. Both stay invisible until `place`.
    pub(crate) fn attach(main: &NSView, controls: &NSView) -> Option<Self> {
        // AppKit is only used on the main thread.
        MainThreadMarker::new()?;
        // SAFETY: a view of an open window.
        let content = unsafe { main.superview() }?;
        let (main_window, controls) = (main.window()?, controls.window()?);
        let class = class()?;
        // As wide as the content: AppKit would widen the window to make room for a glass without
        // a size.
        let frame = content.bounds();
        // SAFETY: a subclass of NSView, made on the main thread.
        let glass: Retained<NSView> = unsafe {
            let new: *mut NSView = msg_send![class, alloc];
            let glass: *mut NSView = msg_send![new, initWithFrame: frame];
            Retained::from_raw(glass)?
        };
        glass.setHidden(true);
        // Keeps to the bottom edge and follows the width while the window is resized.
        glass.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );
        content.addSubview_positioned_relativeTo(&glass, NSWindowOrderingMode::Above, Some(main));

        // No frame, so no title bar and no rounded corners of a window.
        controls.setStyleMask(NSWindowStyleMask::NonactivatingPanel);
        controls.setHasShadow(false);
        controls.setMovable(false);
        controls.setAnimationBehavior(NSWindowAnimationBehavior::None);
        // A pop-up of GPUI is above all apps and on every desktop; this one belongs to its window.
        controls.setLevel(NSNormalWindowLevel);
        controls.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenAuxiliary);
        if let Some(panel) = controls.downcast_ref::<NSPanel>() {
            // Keys keep going to the main window, also after a click on a button of the bar.
            panel.setBecomesKeyOnlyIfNeeded(true);
            panel.setHidesOnDeactivate(false);
        }
        Some(Self {
            glass,
            main: main_window,
            controls,
        })
    }

    pub(crate) fn place(&self, p: &Placement) {
        self.glass.setHidden(!p.visible);
        if !p.visible {
            self.hide_controls();
            return;
        }
        // SAFETY: the superview is read on the main thread.
        let Some(content) = (unsafe { self.glass.superview() }) else {
            return;
        };
        let bounds = content.bounds();
        let width = (bounds.size.width - p.left - p.right).max(0.);
        let y = if content.isFlipped() {
            bounds.size.height - p.bottom - p.height
        } else {
            p.bottom
        };
        let frame = NSRect::new(NSPoint::new(p.left, y), NSSize::new(width, p.height));
        self.glass.setFrame(frame);
        // SAFETY: NSGlassEffectView has `cornerRadius` (CGFloat); the names are constants of AppKit.
        unsafe {
            let _: () = msg_send![&*self.glass, setCornerRadius: p.radius];
            let name = if p.dark {
                NSAppearanceNameDarkAqua
            } else {
                NSAppearanceNameAqua
            };
            self.glass
                .setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        }
        let on_screen = self
            .main
            .convertRectToScreen(content.convertRect_toView(frame, None));
        self.controls.setFrame_display(on_screen, true);
        if self.controls.parentWindow().is_none() {
            // SAFETY: two different windows, both open.
            unsafe {
                self.main
                    .addChildWindow_ordered(&self.controls, NSWindowOrderingMode::Above)
            };
        }
    }

    /// Takes the controls off the screen. GPUI draws nothing in a window that is not on it.
    fn hide_controls(&self) {
        if self.controls.parentWindow().is_some() {
            self.main.removeChildWindow(&self.controls);
        }
        self.controls.orderOut(None);
    }

    pub(crate) fn detach(&self) {
        self.hide_controls();
        self.glass.removeFromSuperview();
    }
}
