//! The pixels of the glass: what is behind it, small, blurred and in colors that text can
//! be read on. Lengths are in logical pixels from the top left corner of the glass.

use std::sync::Arc;

type Rgb = [f32; 3];

/// Side of one blurred cell.
const CELL: f32 = 4.;
/// How far from the glass something can still be seen in it. Enough for a blur of 6.
pub(super) const REACH: f32 = 15.;
/// Side of one pixel of the finished picture, about.
const PIXEL: f32 = 3.;
/// How much of the glass is its own color.
const TINT: f32 = 0.35;
/// Blur and tint make colors dull; this is how much they get back.
const VIVID: f32 = 1.45;
/// The rim bends what is behind it, this far from the edge and by this much.
const RIM: f32 = 14.;
const BEND: f32 = 16.;
/// Relative luminance that dark glass stays under, and light glass over. It keeps text
/// readable over any cover.
const DARK_MOST: f32 = 0.11;
const LIGHT_LEAST: f32 = 0.55;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    /// How much of a cell around the point is in the rectangle.
    fn covers(&self, x: f32, y: f32) -> f32 {
        let along = |p: f32, from: f32, to: f32| {
            let (from, to) = (from.max(p - CELL / 2.), to.min(p + CELL / 2.));
            ((to - from) / CELL).clamp(0., 1.)
        };
        along(x, self.left, self.right) * along(y, self.top, self.bottom)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Item {
    pub bounds: Rect,
    /// What can be seen of it.
    pub clip: Rect,
    pub radius: f32,
    pub paint: Paint,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Paint {
    /// With its opacity.
    Color(Rgb, f32),
    Cover(Arc<Thumb>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Look {
    pub tint: Rgb,
    pub page: Rgb,
    pub radius: f32,
    /// How much is blurred: the standard deviation.
    pub blur: f32,
}

/// A cover of a few pixels.
#[derive(Debug)]
pub(super) struct Thumb {
    id: usize,
    pixels: Vec<Rgb>,
}

impl PartialEq for Thumb {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Thumb {
    const SIDE: usize = 32;

    /// From BGRA pixels; the longer side is cut as covers are.
    pub fn new(id: usize, bgra: &[u8], width: usize, height: usize) -> Self {
        let side = width.min(height);
        let (left, top) = ((width - side) / 2, (height - side) / 2);
        let span = |i: usize| {
            let from = i * side / Self::SIDE;
            from..((i + 1) * side / Self::SIDE).max(from + 1).min(side)
        };
        let mut pixels = Vec::with_capacity(Self::SIDE * Self::SIDE);
        for row in 0..Self::SIDE {
            for column in 0..Self::SIDE {
                let (mut sum, mut count) = ([0u32; 3], 0);
                for y in span(row) {
                    for x in span(column) {
                        let at = ((top + y) * width + left + x) * 4;
                        if let Some(&[b, g, r, _]) = bgra.get(at..at + 4) {
                            sum = [
                                sum[0] + u32::from(r),
                                sum[1] + u32::from(g),
                                sum[2] + u32::from(b),
                            ];
                            count += 1;
                        }
                    }
                }
                pixels.push(sum.map(|v| v as f32 / 255. / count.max(1) as f32));
            }
        }
        Self { id, pixels }
    }

    /// `x` and `y` from 0 to 1.
    fn at(&self, x: f32, y: f32) -> Rgb {
        let index = |v: f32| ((v * Self::SIDE as f32) as usize).min(Self::SIDE - 1);
        self.pixels[index(y) * Self::SIDE + index(x)]
    }
}

struct Grid {
    width: usize,
    height: usize,
    cells: Vec<Rgb>,
}

impl Grid {
    fn at(&self, x: usize, y: usize) -> Rgb {
        self.cells[y * self.width + x]
    }

    /// Between the four nearest cells; the center of the first one is at 0.
    fn between(&self, x: f32, y: f32) -> Rgb {
        let x = x.clamp(0., (self.width - 1) as f32);
        let y = y.clamp(0., (self.height - 1) as f32);
        let (left, top) = (x as usize, y as usize);
        let (right, bottom) = (
            (left + 1).min(self.width - 1),
            (top + 1).min(self.height - 1),
        );
        let (x, y) = (x - left as f32, y - top as f32);
        mix(
            mix(self.at(left, top), self.at(right, top), x),
            mix(self.at(left, bottom), self.at(right, bottom), x),
            y,
        )
    }

    fn blur(&mut self, blur: f32) {
        let sigma = (blur / CELL).max(0.1);
        let reach = (REACH / CELL).ceil() as isize;
        let weights: Vec<f32> = (-reach..=reach)
            .map(|d| (-0.5 * (d as f32 / sigma).powi(2)).exp())
            .collect();
        let total: f32 = weights.iter().sum();
        for along_x in [true, false] {
            let old = std::mem::take(&mut self.cells);
            let (width, height) = (self.width, self.height);
            self.cells = (0..old.len())
                .map(|i| {
                    let (x, y) = (i % width, i / width);
                    let mut sum = [0.; 3];
                    for (weight, d) in weights.iter().zip(-reach..=reach) {
                        let moved = |v: usize, end: usize| {
                            v.saturating_add_signed(d).min(end.saturating_sub(1))
                        };
                        let from = if along_x {
                            y * width + moved(x, width)
                        } else {
                            moved(y, height) * width + x
                        };
                        for (sum, value) in sum.iter_mut().zip(old[from]) {
                            *sum += value * weight / total;
                        }
                    }
                    sum
                })
                .collect();
        }
    }
}

fn mix(a: Rgb, b: Rgb, amount: f32) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * amount)
}

/// How far outside a rounded rectangle from 0 to `size` the point is; negative inside.
fn outside(x: f32, y: f32, size: (f32, f32), radius: f32) -> f32 {
    let radius = radius.min(size.0 / 2.).min(size.1 / 2.);
    let x = (x - size.0 / 2.).abs() - size.0 / 2. + radius;
    let y = (y - size.1 / 2.).abs() - size.1 / 2. + radius;
    x.max(0.).hypot(y.max(0.)) + x.max(y).min(0.) - radius
}

fn linear(v: f32) -> f32 {
    v.max(0.).powf(2.2)
}

fn luminance(c: Rgb) -> f32 {
    0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
}

/// The color of the glass over something of color `c`.
fn through(c: Rgb, tint: Rgb) -> Rgb {
    let gray = [(c[0] + c[1] + c[2]) / 3.; 3];
    let c = mix(gray, c, VIVID).map(|v| v.clamp(0., 1.));
    let c = mix(c, tint, TINT);
    let y = luminance(c);
    if luminance(tint) < 0.5 {
        // Never more than the limit, with the differences kept.
        let less = DARK_MOST * (1. - (-y / DARK_MOST).exp());
        let scale = (less / y.max(1e-4)).powf(1. / 2.2);
        c.map(|v| v * scale)
    } else {
        let room = 1. - LIGHT_LEAST;
        let more = 1. - room * (1. - (-(1. - y) / room).exp());
        let to_white = (more - y) / (1. - y).max(1e-4);
        c.map(|v| (linear(v) + (1. - linear(v)) * to_white).powf(1. / 2.2))
    }
}

/// What is behind the glass and `REACH` around it, not blurred yet.
fn behind(size: (f32, f32), page: Rgb, items: &[Item]) -> Grid {
    let cells = |length: f32| ((length + REACH * 2.) / CELL).ceil() as usize;
    let (width, height) = (cells(size.0), cells(size.1));
    let mut grid = Grid {
        width,
        height,
        cells: vec![page; width * height],
    };
    for item in items {
        let b = item.bounds;
        let (w, h) = (b.right - b.left, b.bottom - b.top);
        if w <= 0. || h <= 0. {
            continue;
        }
        // Only the cells it can touch.
        let first = |from: f32| ((from + REACH) / CELL).floor().max(0.) as usize;
        let end = |to: f32, all: usize| (((to + REACH) / CELL).ceil().max(0.) as usize).min(all);
        let rows = first(b.top.max(item.clip.top))..end(b.bottom.min(item.clip.bottom), height);
        for row in rows {
            let columns =
                first(b.left.max(item.clip.left))..end(b.right.min(item.clip.right), width);
            for column in columns {
                let x = (column as f32 + 0.5) * CELL - REACH;
                let y = (row as f32 + 0.5) * CELL - REACH;
                let seen = b.covers(x, y).min(item.clip.covers(x, y));
                // Only round pictures are far from being rectangles at this size.
                let corner = outside(x - b.left, y - b.top, (w, h), item.radius);
                let round = (0.5 - corner / CELL).clamp(0., 1.);
                let seen = if item.radius > CELL * 2. {
                    seen.min(round)
                } else {
                    seen
                };
                let (color, opacity) = match &item.paint {
                    Paint::Color(color, opacity) => (*color, *opacity),
                    Paint::Cover(thumb) => {
                        let part =
                            |p: f32, from: f32, length: f32| ((p - from) / length).clamp(0., 1.);
                        (thumb.at(part(x, b.left, w), part(y, b.top, h)), 1.)
                    }
                };
                let cell = &mut grid.cells[row * width + column];
                *cell = mix(*cell, color, seen * opacity);
            }
        }
    }
    grid
}

/// Width, height and BGRA pixels, with one pixel around the glass on each side.
/// `None`: the glass has no size.
pub(super) fn draw(size: (f32, f32), look: Look, items: &[Item]) -> Option<(u32, u32, Vec<u8>)> {
    if !(size.0 >= 1. && size.1 >= 1.) {
        return None;
    }
    let mut grid = behind(size, look.page, items);
    grid.blur(look.blur);
    for cell in &mut grid.cells {
        *cell = through(*cell, look.tint);
    }
    let across = (size.0 / PIXEL).round().max(1.);
    let down = (size.1 / PIXEL).round().max(1.);
    let (width, height) = (across as usize + 2, down as usize + 2);
    let mut pixels = Vec::with_capacity(width * height * 4);
    for row in 0..height {
        for column in 0..width {
            let x = (column as f32 - 0.5) / across * size.0;
            let y = (row as f32 - 0.5) / down * size.1;
            // Towards the edge the glass shows what is further inside, as a lens does.
            let edge = (1. + outside(x, y, size, look.radius) / RIM).clamp(0., 1.);
            let bend = edge * edge * BEND;
            let (from_x, from_y) = (x - size.0 / 2., y - size.1 / 2.);
            let inner = look.radius.max(RIM);
            let towards = |d: f32, half: f32| (d.abs() - half + inner).max(0.) / inner * d.signum();
            let (to_x, to_y) = (towards(from_x, size.0 / 2.), towards(from_y, size.1 / 2.));
            let color = grid.between(
                (x - to_x * bend + REACH) / CELL - 0.5,
                (y - to_y * bend + REACH) / CELL - 0.5,
            );
            // Half a step more or less, pixel by pixel: no bands in the soft changes.
            let noise = ((row * 7 + column * 5) % 8) as f32 / 8.;
            let byte = |v: f32| (v * 255. + noise) as u8;
            pixels.extend([byte(color[2]), byte(color[1]), byte(color[0]), 255]);
        }
    }
    Some((width as u32, height as u32, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BAR: (f32, f32) = (900., 78.);
    const DARK: Look = Look {
        tint: [0.14, 0.14, 0.19],
        page: [0.09, 0.09, 0.12],
        radius: 20.,
        blur: 6.,
    };
    const LIGHT: Look = Look {
        tint: [0.96, 0.96, 0.97],
        page: [1.; 3],
        radius: 20.,
        blur: 6.,
    };

    fn rect(left: f32, top: f32, right: f32, bottom: f32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    fn color(bounds: Rect, color: Rgb) -> Item {
        Item {
            bounds,
            clip: rect(-1000., -1000., 2000., 1000.),
            radius: 0.,
            paint: Paint::Color(color, 1.),
        }
    }

    /// RGB of the glass over `items` at a point, from 0 to 1.
    fn at(look: Look, items: &[Item], x: f32, y: f32) -> Rgb {
        let (width, height, pixels) = draw(BAR, look, items).unwrap();
        assert_eq!(pixels.len(), (width * height * 4) as usize);
        let column = (x / BAR.0 * (width - 2) as f32) as usize + 1;
        let row = (y / BAR.1 * (height - 2) as f32) as usize + 1;
        let at = (row * width as usize + column) * 4;
        [pixels[at + 2], pixels[at + 1], pixels[at]].map(|v| f32::from(v) / 255.)
    }

    fn contrast(a: Rgb, b: Rgb) -> f32 {
        let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_can_be_read_over_any_color() {
        let everywhere = rect(-100., -100., 1000., 200.);
        for bits in 0..8 {
            let behind: Rgb = std::array::from_fn(|i| ((bits >> i) & 1) as f32);
            let items = [color(everywhere, behind)];
            let dark = at(DARK, &items, 450., 39.);
            assert!(contrast(dark, [0.96; 3]) > 5.5, "{behind:?} {dark:?}");
            let light = at(LIGHT, &items, 450., 39.);
            assert!(contrast(light, [0.115; 3]) > 8., "{behind:?} {light:?}");
        }
    }

    #[test]
    fn colors_behind_it_still_show() {
        let items = [
            color(rect(0., -100., 450., 200.), [0.9, 0.1, 0.1]),
            color(rect(450., -100., 900., 200.), [0.1, 0.2, 0.9]),
        ];
        for look in [DARK, LIGHT] {
            let (red, blue) = (at(look, &items, 200., 39.), at(look, &items, 700., 39.));
            assert!(red[0] > red[2] + 0.1, "{red:?}");
            assert!(blue[2] > blue[0] + 0.1, "{blue:?}");
        }
    }

    #[test]
    fn a_sharp_edge_becomes_soft() {
        let items = [color(rect(450., -100., 1000., 200.), [1.; 3])];
        let values: Vec<f32> = [410., 442., 450., 458., 490.]
            .iter()
            .map(|x| at(DARK, &items, *x, 39.)[0])
            .collect();
        assert!(values.windows(2).all(|v| v[0] < v[1] + 0.02), "{values:?}");
        assert!(values[1] > values[0] + 0.01, "{values:?}");
        assert!(values[3] - values[1] < values[4] - values[0], "{values:?}");
    }

    #[test]
    fn only_what_can_be_seen_shows() {
        let mut hidden = color(rect(0., -100., 900., 200.), [1.; 3]);
        hidden.clip = rect(0., -100., 900., -60.);
        assert_eq!(at(DARK, &[hidden], 450., 39.), at(DARK, &[], 450., 39.));
    }

    #[test]
    fn a_cover_is_cut_to_a_square() {
        // Blue, green and red side by side: only the green is in the middle square.
        let row: Vec<u8> = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]]
            .iter()
            .flat_map(|p| p.repeat(40))
            .collect();
        let thumb = Thumb::new(1, &row.repeat(40), 120, 40);
        assert!(thumb.pixels.iter().all(|p| *p == [0., 1., 0.]));
        // A file that is not whole does not stop the app.
        let broken = Thumb::new(2, &[1, 2, 3], 40, 40);
        assert_eq!(broken.at(1., 1.), [0.; 3]);
    }

    #[test]
    fn no_size_no_picture() {
        assert!(draw((0., 78.), DARK, &[]).is_none());
        assert!(draw((f32::NAN, 78.), DARK, &[]).is_none());
    }
}
