//! Something that fades out for a moment after it is closed, instead of vanishing.

use gpui::{AnyElement, App, Window};
use std::time::Instant;

/// How long a closed menu or dialog takes to fade out.
const OUT_SECS: f32 = 0.12;

/// What is open now, or what was open last and when it closed.
pub struct Fading<T>(Option<(T, Option<Instant>)>);

impl<T> Default for Fading<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> Fading<T> {
    pub fn is_open(&self) -> bool {
        matches!(self.0, Some((_, None)))
    }

    /// `now` is what should be open; nothing starts the fade-out.
    pub fn follow(&mut self, now: Option<T>) {
        if let Some(shown) = now {
            self.0 = Some((shown, None));
        } else if let Some((_, closed @ None)) = &mut self.0 {
            *closed = Some(Instant::now());
        }
    }

    /// Draws it with how far the fade-out has gone (0..1), or `None` while it is open.
    pub fn render(
        &self,
        window: &Window,
        cx: &App,
        draw: impl FnOnce(&T, Option<f32>) -> AnyElement,
    ) -> Option<AnyElement> {
        let (shown, closed) = self.0.as_ref()?;
        let Some(closed) = closed else {
            return Some(draw(shown, None));
        };
        let gone = closed.elapsed().as_secs_f32() / OUT_SECS;
        if cx.reduce_motion() || gone >= 1. {
            return None;
        }
        window.request_animation_frame();
        Some(draw(shown, Some(gone)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_keeps_what_was_shown() {
        let mut f = Fading::default();
        f.follow(None);
        assert!(f.0.is_none() && !f.is_open());
        f.follow(Some(1));
        assert!(f.is_open());
        f.follow(None);
        let closed = f.0;
        assert!(matches!(closed, Some((1, Some(_)))));
        f.follow(None);
        assert_eq!(f.0, closed, "the fade-out must not start again");
        f.follow(Some(2));
        assert!(f.is_open());
    }
}
