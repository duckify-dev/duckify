//! The text of a field that goes on in more rows, such as a description.

use super::{TextField, CARET};
use duckify_theme::ActiveTheme;
use gpui::{
    fill, point, prelude::*, relative, size, App, Bounds, ElementId, Entity, GlobalElementId,
    InspectorElementId, LayoutId, PaintQuad, Pixels, Point, Style, TextAlign, TextRun, Window,
    WrappedLine,
};

/// So many rows are there even when they are empty.
pub(super) const ROWS: usize = 3;

/// The text as last drawn.
pub(super) struct Drawn {
    line: WrappedLine,
    bounds: Bounds<Pixels>,
    row: Pixels,
}

impl Drawn {
    /// Offset of the character nearest to a place in the window.
    pub fn index_at(&self, at: Point<Pixels>) -> usize {
        let y = (at.y - self.bounds.top()).clamp(Pixels::ZERO, self.bounds.size.height);
        // Below the last row it is still the last one.
        let last = self.row * self.line.wrap_boundaries().len() as f32;
        let at = point(at.x - self.bounds.left(), y.min(last));
        let found = self.line.closest_index_for_position(at, self.row);
        found.unwrap_or_else(|nearest| nearest)
    }

    /// Where the cursor comes from `index` by one row; `None` = there is no such row.
    pub fn next_row(&self, index: usize, down: bool) -> Option<usize> {
        let from = self.line.position_for_index(index, self.row)?;
        let middle = from.y + self.row / 2.;
        let y = if down {
            middle + self.row
        } else {
            middle - self.row
        };
        let rows = self.line.wrap_boundaries().len() + 1;
        if y < Pixels::ZERO || y > self.row * rows as f32 {
            return None;
        }
        Some(self.index_at(self.bounds.origin + point(from.x, y)))
    }
}

/// Draws the text with its cursor and selection, as high as the text is.
pub(super) struct WrappedText(pub Entity<TextField>);

pub(super) struct WrappedPaint {
    line: Option<WrappedLine>,
    selection: Vec<PaintQuad>,
    caret: Option<PaintQuad>,
}

fn shape(text: &str, width: Option<Pixels>, window: &Window) -> Option<WrappedLine> {
    let style = window.text_style();
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let size = style.font_size.to_pixels(window.rem_size());
    let text = text.to_string().into();
    let lines = window
        .text_system()
        .shape_text(text, size, &[run], width, None);
    lines.ok()?.into_iter().next()
}

impl Element for WrappedText {
    type RequestLayoutState = ();
    type PrepaintState = WrappedPaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let row = window.line_height();
        let field = self.0.clone();
        let layout = window.request_measured_layout(style, move |known, room, window, cx| {
            let width = known.width.or(match room.width {
                gpui::AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let line = shape(field.read(cx).edit.text(), width, window);
            let rows = line.map_or(1, |l| l.wrap_boundaries().len() + 1);
            size(width.unwrap_or_default(), row * rows.max(ROWS) as f32)
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> WrappedPaint {
        let colors = cx.theme().colors;
        let row = window.line_height();
        let field = self.0.read(cx);
        let line = shape(field.edit.text(), Some(bounds.size.width), window);
        let focused = field.focus.is_focused(window);
        let place = |index| {
            let at = line.as_ref()?.position_for_index(index, row)?;
            Some(bounds.origin + at)
        };
        let selected = field.edit.selection();
        let ends = place(selected.start).zip(place(selected.end));
        let selection = match ends.filter(|_| focused && !selected.is_empty()) {
            Some((from, to)) => rows(from, to, bounds, row)
                .into_iter()
                .map(|part| fill(part, colors.accent.alpha(0.4)))
                .collect(),
            None => Vec::new(),
        };
        let caret = place(field.edit.cursor()).filter(|_| focused && selected.is_empty());
        let caret = caret.map(|at| fill(Bounds::new(at, size(CARET, row)), colors.accent_text));
        WrappedPaint {
            line,
            selection,
            caret,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        paint: &mut WrappedPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        for part in paint.selection.drain(..) {
            window.paint_quad(part);
        }
        let row = window.line_height();
        if let Some(line) = paint.line.take() {
            // A glyph that cannot be drawn is no reason to lose the field.
            let _ = line.paint(
                bounds.origin,
                row,
                TextAlign::Left,
                Some(bounds),
                window,
                cx,
            );
            let drawn = Drawn { line, bounds, row };
            self.0.update(cx, |field, _| field.wrapped = Some(drawn));
        }
        if let Some(caret) = paint.caret.take() {
            window.paint_quad(caret);
        }
        TextField::follow_mouse(&self.0, window, cx);
    }
}

/// A selection as one rectangle per row.
fn rows(
    from: Point<Pixels>,
    to: Point<Pixels>,
    bounds: Bounds<Pixels>,
    row: Pixels,
) -> Vec<Bounds<Pixels>> {
    let count = ((to.y - from.y) / row).round() as usize;
    (0..=count)
        .map(|i| {
            let top = from.y + row * i as f32;
            let left = if i == 0 { from.x } else { bounds.left() };
            let right = if i == count { to.x } else { bounds.right() };
            Bounds::from_corners(point(left, top), point(right, top + row))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::px;

    #[test]
    fn a_selection_over_rows_reaches_their_ends() {
        let bounds = Bounds::new(point(px(10.), px(0.)), size(px(100.), px(60.)));
        let place = |x, y| point(px(x), px(y));
        let found = |from, to| -> Vec<_> {
            let parts = rows(from, to, bounds, px(20.));
            parts.iter().map(|b| (b.left(), b.right())).collect()
        };
        let one = found(place(30., 20.), place(50., 20.));
        assert_eq!(one, [(px(30.), px(50.))]);
        let three = found(place(30., 0.), place(50., 40.));
        let whole = (px(10.), px(110.));
        assert_eq!(three, [(px(30.), px(110.)), whole, (px(10.), px(50.))]);
    }
}
