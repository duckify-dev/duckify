//! Shared look of dragging something to another place in a list.
//!
//! While an item is dragged, its list leaves it out and shows a [`DropSlot`]
//! where it would land; the item itself floats under the pointer as a
//! see-through [`DragPreview`]. [`drag_hover`] tells the list what the pointer
//! is over, and [`DragScroll`] scrolls the list near its edges.
//!
//! Does not know what is dragged, and does not move anything itself.

use crate::Cover;
use duckify_theme::ActiveTheme;
use gpui::{
    canvas, div, prelude::*, px, App, Axis, Bounds, Context, ElementId, FontWeight, Hitbox,
    HitboxBehavior, ListState, Pixels, Point, ScrollHandle, SharedString, Window,
};
use std::time::{Duration, Instant};

/// How solid the floating item is.
const PREVIEW_OPACITY: f32 = 0.6;

/// The part of the floating item, from its left, in which the pointer may hold it.
const HELD_WITHIN: f32 = 0.8;

/// Part of the accent color that fills a slot.
const SLOT_FILL: f32 = 0.14;

/// How close to an edge of a list a dragged item makes it scroll.
const EDGE: f32 = 72.;

/// The fastest scrolling at the very edge, in pixels per second.
const EDGE_SPEED: f32 = 900.;

/// A longer pause between two steps means that the scrolling starts anew.
const STEP_PAUSE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Text,
    Row,
    Tile,
    Cover,
}

/// The item that floats under the pointer. Give it the size and the padding of
/// the item in the list, so that it stays under the pointer where it was taken.
pub struct DragPreview {
    seed: SharedString,
    cover_url: Option<SharedString>,
    title: SharedString,
    subtitle: Option<SharedString>,
    shape: Shape,
    width: Pixels,
    /// Without a cover, the height of the item.
    cover_size: Pixels,
    cover_radius: Option<Pixels>,
    margin: Point<Pixels>,
}

impl DragPreview {
    fn new(shape: Shape, title: SharedString, width: Pixels, cover_size: Pixels) -> Self {
        Self {
            seed: title.clone(),
            cover_url: None,
            title,
            subtitle: None,
            shape,
            width,
            cover_size,
            cover_radius: None,
            margin: Point::default(),
        }
    }

    /// Only text, as high as a row of `height`.
    pub fn text(title: impl Into<SharedString>, width: Pixels, height: Pixels) -> Self {
        Self::new(Shape::Text, title.into(), width, height)
    }

    /// Cover on the left, text next to it.
    pub fn row(title: impl Into<SharedString>, width: Pixels, cover_size: Pixels) -> Self {
        Self::new(Shape::Row, title.into(), width, cover_size)
    }

    /// Cover on top, text below it.
    pub fn tile(title: impl Into<SharedString>, width: Pixels, cover_size: Pixels) -> Self {
        Self::new(Shape::Tile, title.into(), width, cover_size)
    }

    /// Only the cover.
    pub fn cover_only(size: Pixels) -> Self {
        Self::new(Shape::Cover, SharedString::default(), size, size)
    }

    /// The same `seed` and `url` as the [`Cover`] in the list.
    pub fn cover(
        mut self,
        seed: impl Into<SharedString>,
        url: Option<impl Into<SharedString>>,
    ) -> Self {
        self.seed = seed.into();
        self.cover_url = url.map(Into::into);
        self
    }

    pub fn cover_radius(mut self, radius: Pixels) -> Self {
        self.cover_radius = Some(radius);
        self
    }

    /// Draws the item at `scale` of its size, so that the slot under it shows.
    /// `held_at` is the point `on_drag` gives; the pointer keeps holding it there.
    pub fn scaled(mut self, scale: f32, held_at: Point<Pixels>) -> Self {
        self.width *= scale;
        self.cover_size *= scale;
        self.margin = held_at.map(|at| at * (1. - scale));
        // Held far to the right in a row much wider than this.
        let farthest = self.width * HELD_WITHIN;
        self.margin.x = self.margin.x.max(held_at.x - farthest);
        self
    }

    pub fn subtitle(mut self, text: impl Into<SharedString>) -> Self {
        self.subtitle = Some(text.into());
        self
    }
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (c, m) = (t.colors, t.metrics.clone());
        let mut cover = Cover::new(self.seed.clone(), self.cover_size).url(self.cover_url.clone());
        if let Some(radius) = self.cover_radius {
            cover = cover.radius(radius);
        }
        let (title_size, subtitle_size) = match self.shape {
            Shape::Text | Shape::Row => (m.text_base, m.text_small),
            Shape::Tile | Shape::Cover => (m.text_base - px(1.), m.text_xs),
        };
        let text = div()
            .flex()
            .flex_col()
            .min_w(Pixels::ZERO)
            .child(
                div()
                    .truncate()
                    .text_size(title_size)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text)
                    .child(self.title.clone()),
            )
            .children(self.subtitle.clone().map(|s| {
                div()
                    .truncate()
                    .text_size(subtitle_size)
                    .text_color(c.text_muted)
                    .child(s)
            }));
        let card = div()
            .flex()
            .w(self.width)
            .bg(c.card_hover)
            .shadow_lg()
            .opacity(PREVIEW_OPACITY);
        let card = match self.shape {
            Shape::Text => card
                .items_center()
                .h(self.cover_size)
                .px(m.space_4)
                .rounded(m.radius_lg)
                .child(text.flex_1()),
            Shape::Row => card
                .items_center()
                .gap(m.space_4 - m.space_1)
                .p(m.space_2)
                .rounded(m.radius_lg)
                .child(cover)
                .child(text.flex_1()),
            Shape::Tile => card
                .flex_col()
                .gap(m.space_3)
                .p(m.space_3)
                .rounded(m.radius_inner)
                .child(cover)
                .child(text.gap(px(2.))),
            Shape::Cover => card
                .rounded(self.cover_radius.unwrap_or(m.radius_sm))
                .child(cover),
        };
        div().pl(self.margin.x).pt(self.margin.y).child(card)
    }
}

/// The silhouette that stands where the dragged item would land.
#[derive(IntoElement)]
pub struct DropSlot {
    width: Option<Pixels>,
    height: Option<Pixels>,
    radius: Pixels,
    quiet: bool,
}

impl DropSlot {
    /// `None` fills the available width, or height.
    pub fn new(width: Option<Pixels>, height: Option<Pixels>, radius: Pixels) -> Self {
        Self {
            width,
            height,
            radius,
            quiet: false,
        }
    }

    /// Only keeps the space open: the item would land somewhere else.
    pub fn quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }
}

impl RenderOnce for DropSlot {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let accent = cx.theme().colors.accent;
        div()
            .flex_none()
            .map(|d| match self.width {
                Some(w) => d.w(w),
                None => d.w_full(),
            })
            .map(|d| match self.height {
                Some(h) => d.h(h),
                None => d.h_full(),
            })
            .rounded(self.radius)
            .when(!self.quiet, |d| {
                d.bg(accent.opacity(SLOT_FILL))
                    .border_2()
                    .border_dashed()
                    .border_color(accent)
            })
    }
}

/// Lies over its (`relative`) parent and says, on every frame of a drag, whether
/// the pointer is over it. Unlike a mouse listener it also notices when the list
/// moves under a pointer that stands still.
///
/// `f` runs while the window is painted: to change what is shown, it has to wait
/// with `window.on_next_frame`.
pub fn drag_hover(f: impl Fn(bool, &mut Window, &mut App) + 'static) -> impl IntoElement {
    canvas(
        |bounds, window, cx| {
            cx.has_active_drag()
                .then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal))
        },
        move |_, hitbox: Option<Hitbox>, window, cx| {
            if let Some(hitbox) = hitbox {
                let over = hitbox.is_hovered(window);
                f(over, window, cx);
            }
        },
    )
    .absolute()
    .inset_0()
}

/// What a list keeps its scroll in.
#[derive(Clone)]
pub enum Scrolled {
    Page(ScrollHandle),
    /// A list that draws only the rows in view; it goes up and down.
    Rows(ListState),
}

impl From<&ScrollHandle> for Scrolled {
    fn from(handle: &ScrollHandle) -> Self {
        Self::Page(handle.clone())
    }
}

impl From<&ListState> for Scrolled {
    fn from(state: &ListState) -> Self {
        Self::Rows(state.clone())
    }
}

impl Scrolled {
    fn bounds(&self) -> Bounds<Pixels> {
        match self {
            Self::Page(handle) => handle.bounds(),
            Self::Rows(state) => state.viewport_bounds(),
        }
    }

    /// Goes on by `by` along `axis`. `false` = it is at its end already.
    fn scroll(&self, by: Pixels, axis: Axis) -> bool {
        match self {
            Self::Page(handle) => {
                let (old, max) = (handle.offset(), handle.max_offset());
                let mut new = old;
                match axis {
                    Axis::Horizontal => new.x = (old.x - by).clamp(-max.x, Pixels::ZERO),
                    Axis::Vertical => new.y = (old.y - by).clamp(-max.y, Pixels::ZERO),
                }
                handle.set_offset(new);
                new != old
            }
            Self::Rows(state) => {
                let at = || {
                    let top = state.logical_scroll_top();
                    (top.item_ix, top.offset_in_item)
                };
                let old = at();
                state.scroll_by(by);
                at() != old
            }
        }
    }
}

/// Scrolls a list while an item is dragged near its edges. Lies over the list,
/// next to it in a `relative` parent. Show it only during the list's own drag.
#[derive(IntoElement)]
pub struct DragScroll {
    id: ElementId,
    list: Scrolled,
    axis: Axis,
    end_inset: Pixels,
}

impl DragScroll {
    /// `list` is what the list tracks its scroll with.
    pub fn new(id: impl Into<ElementId>, list: impl Into<Scrolled>, axis: Axis) -> Self {
        Self {
            id: id.into(),
            list: list.into(),
            axis,
            end_inset: Pixels::ZERO,
        }
    }

    /// Part of the list at its end that something else covers.
    pub fn end_inset(mut self, inset: Pixels) -> Self {
        self.end_inset = inset;
        self
    }
}

impl RenderOnce for DragScroll {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let last_step = window.use_keyed_state(self.id, cx, |_, _| None::<Instant>);
        let (list, axis, end_inset) = (self.list, self.axis, self.end_inset);
        drag_hover(move |over, window, _| {
            let (pointer, bounds) = (window.mouse_position(), list.bounds());
            let (at, start, end) = match axis {
                Axis::Horizontal => (pointer.x, bounds.left(), bounds.right()),
                Axis::Vertical => (pointer.y, bounds.top(), bounds.bottom()),
            };
            let speed = edge_scroll(at, start, end - end_inset);
            if !over || speed == 0. {
                return;
            }
            let (list, last_step) = (list.clone(), last_step.clone());
            window.on_next_frame(move |window, cx| {
                let now = Instant::now();
                let passed = last_step
                    .update(cx, |last, _| last.replace(now))
                    .map(|last| now.duration_since(last))
                    .filter(|passed| *passed < STEP_PAUSE)
                    .unwrap_or(Duration::from_millis(16));
                let by = px(speed * passed.as_secs_f32());
                if list.scroll(by, axis) {
                    window.refresh();
                }
            });
        })
    }
}

/// How fast a list from `start` to `end` scrolls while an item is dragged at
/// `pointer`, in pixels per second: negative is back, 0 away from the edges.
fn edge_scroll(pointer: Pixels, start: Pixels, end: Pixels) -> f32 {
    let (pointer, start, end) = (f32::from(pointer), f32::from(start), f32::from(end));
    if pointer < start || pointer > end {
        return 0.;
    }
    // In a short list the edges must not meet.
    let edge = EDGE.min((end - start) / 4.);
    if edge <= 0. {
        return 0.;
    }
    let back = (edge - (pointer - start)).max(0.) / edge;
    let forward = (edge - (end - pointer)).max(0.) / edge;
    (forward.powi(2) - back.powi(2)) * EDGE_SPEED
}

#[cfg(test)]
mod tests {
    use super::{edge_scroll, EDGE_SPEED};
    use gpui::px;

    fn at(pointer: f32) -> f32 {
        edge_scroll(px(pointer), px(100.), px(1100.))
    }

    #[test]
    fn scrolls_only_near_the_edges() {
        assert_eq!(at(600.), 0.);
        assert_eq!(at(100.), -EDGE_SPEED);
        assert_eq!(at(1100.), EDGE_SPEED);
        assert!(at(130.) < 0. && at(130.) > at(110.));
        assert!(at(1070.) > 0. && at(1070.) < at(1090.));
    }

    #[test]
    fn does_not_scroll_outside_the_list() {
        assert_eq!(at(99.), 0.);
        assert_eq!(at(1101.), 0.);
        assert_eq!(edge_scroll(px(5.), px(5.), px(5.)), 0.);
    }
}
