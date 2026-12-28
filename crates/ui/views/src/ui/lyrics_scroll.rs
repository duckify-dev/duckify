//! Keeps the sung line in view: the lyrics glide to it, unless the song or the layout is new.

use duckify_domain::TrackId;
use gpui::{point, Pixels, ScrollHandle};
use std::time::Instant;

/// How long the lyrics take to glide to the next line.
const GLIDE_SECS: f32 = 0.45;

#[derive(Default)]
pub struct LyricsScroll {
    handle: ScrollHandle,
    /// Song, line and full-window state it last scrolled for.
    line: Option<(TrackId, usize, bool)>,
    glide: Option<Glide>,
}

struct Glide {
    from: Pixels,
    to: Pixels,
    start: Instant,
}

impl LyricsScroll {
    pub fn handle(&self) -> &ScrollHandle {
        &self.handle
    }

    pub fn is_gliding(&self) -> bool {
        self.glide.is_some()
    }

    /// The line `ix` of `song` is sung. It goes to a third of the way down (a bit lower in
    /// the full window); a new song or layout jumps there at once.
    pub fn follow(&mut self, song: TrackId, ix: usize, full: bool, motion: bool) {
        let line = (song, ix, full);
        if self.line.as_ref() == Some(&line) {
            return;
        }
        let same = matches!(&self.line, Some((t, _, f)) if *t == line.0 && *f == full);
        self.line = Some(line);
        self.glide = None;
        match target(&self.handle, ix, full) {
            Some(to) if same && motion => {
                self.glide = Some(Glide {
                    from: self.handle.offset().y,
                    to,
                    start: Instant::now(),
                })
            }
            _ => self.handle.scroll_to_top_of_item(ix.saturating_sub(3)),
        }
    }

    /// Moves a glide under way to where it should be now.
    pub fn step(&mut self) {
        let Some(g) = &self.glide else { return };
        let t = (g.start.elapsed().as_secs_f32() / GLIDE_SECS).min(1.);
        let e = 1. - (1. - t).powi(3);
        let y = g.from + (g.to - g.from) * e;
        self.handle.set_offset(point(self.handle.offset().x, y));
        if t >= 1. {
            self.glide = None;
        }
    }
}

/// Scroll offset that puts line `ix` a third of the way down the lyrics view
/// (40% in the full window); `None` before the lines have been laid out.
fn target(h: &ScrollHandle, ix: usize, full: bool) -> Option<Pixels> {
    let item = h.bounds_for_item(ix)?;
    let view = h.bounds();
    if view.size.height <= Pixels::ZERO {
        return None;
    }
    let anchor = view.size.height * if full { 0.4 } else { 0.3 };
    let y = view.top() + anchor - item.top();
    Some(y.clamp(-h.max_offset().y, Pixels::ZERO))
}
