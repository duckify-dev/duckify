//! The volume control that opens on hover, and mute.

use super::*;

impl ShellVm {
    /// The volume in the bottom bar is open (under the mouse or being dragged).
    pub fn volume_open(&self) -> bool {
        self.volume_hover || self.volume_drag
    }

    /// How far the volume slider is open, 0..=1, eased (animates after hover changes).
    pub fn volume_openness(&self) -> f32 {
        let (from, start) = self.volume_anim;
        let to = if self.volume_open() { 1.0 } else { 0.0 };
        let t = (start.elapsed().as_secs_f32() / VOLUME_ANIM_SECS).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        from + (to - from) * eased
    }

    /// The volume slider is still opening or closing (keep drawing frames).
    pub fn volume_animating(&self) -> bool {
        self.volume_anim.1.elapsed().as_secs_f32() < VOLUME_ANIM_SECS
    }

    pub(super) fn set_volume_state(&mut self, hover: bool, drag: bool, cx: &mut Context<Self>) {
        let was = self.volume_open();
        let from = self.volume_openness();
        self.volume_hover = hover;
        self.volume_drag = drag;
        if self.volume_open() != was {
            self.volume_anim = (from, Instant::now());
        }
        cx.notify();
    }

    pub fn set_volume_hover(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.volume_hover != on {
            self.set_volume_state(on, self.volume_drag, cx);
        }
    }

    pub fn set_volume_drag(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.volume_drag != on {
            if on {
                self.app.keep_volume();
            }
            self.set_volume_state(self.volume_hover, on, cx);
        }
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.app.toggle_mute();
        cx.notify();
    }
}
