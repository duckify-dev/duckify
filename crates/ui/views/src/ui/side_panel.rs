//! The panel on the right of the page. It slides in from the right (its width grows, so
//! the page makes room smoothly) and slides back out when closed.

use duckify_theme::Theme;
use gpui::{div, prelude::*, px, AnyElement, Div};
use std::time::Instant;

/// How long the panel takes to slide in or out.
const SLIDE_SECS: f32 = 0.3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideKind {
    Queue,
    Devices,
}

/// The panel shown now, the one before it, and when that changed.
pub struct SideSlide {
    shown: Option<SideKind>,
    before: Option<SideKind>,
    changed: Instant,
}

/// One frame of the slide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SideFrame {
    pub kind: SideKind,
    /// Part of the full width it takes from the page.
    pub width: f32,
    /// How visible the panel is.
    opacity: f32,
    pub moving: bool,
}

impl SideSlide {
    pub fn new() -> Self {
        Self {
            shown: None,
            before: None,
            changed: Instant::now(),
        }
    }

    pub fn follow(&mut self, now: Option<SideKind>) {
        if now != self.shown {
            self.before = self.shown;
            self.shown = now;
            self.changed = Instant::now();
        }
    }

    /// What to draw now; nothing once a closed panel is out.
    pub fn frame(&self, motion: bool) -> Option<SideFrame> {
        self.frame_at(if motion {
            (self.changed.elapsed().as_secs_f32() / SLIDE_SECS).min(1.)
        } else {
            1.
        })
    }

    fn frame_at(&self, p: f32) -> Option<SideFrame> {
        let e = 1. - (1. - p).powi(3);
        let (kind, width, opacity) = match (self.shown, self.before) {
            (Some(k), None) => (k, e, e),
            // One panel in place of another: only the content changes.
            (Some(k), Some(_)) => (k, 1., e),
            (None, Some(k)) if p < 1. => (k, 1. - e, 1. - e),
            _ => return None,
        };
        Some(SideFrame {
            kind,
            width,
            opacity,
            moving: p < 1.,
        })
    }
}

impl SideFrame {
    pub fn render(self, panel: AnyElement, t: &Theme) -> Div {
        let full = t.metrics.queue_width;
        div()
            .flex_none()
            .h_full()
            .w(full * self.width)
            .overflow_hidden()
            .child(
                div()
                    .relative()
                    .w(full)
                    .h_full()
                    .opacity(self.opacity)
                    .left(px(56. * (1. - self.opacity)))
                    .child(panel),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_panel_stays_until_it_is_out() {
        let mut s = SideSlide::new();
        assert_eq!(s.frame_at(0.), None);
        s.follow(Some(SideKind::Queue));
        assert_eq!(s.frame_at(0.).map(|f| f.width), Some(0.));
        assert_eq!(s.frame_at(1.).map(|f| f.width), Some(1.));
        s.follow(Some(SideKind::Devices));
        let swapped = s.frame_at(0.).unwrap();
        assert_eq!((swapped.width, swapped.opacity), (1., 0.));
        s.follow(None);
        assert_eq!(s.frame_at(0.5).map(|f| f.kind), Some(SideKind::Devices));
        assert_eq!(s.frame_at(1.), None);
    }
}
