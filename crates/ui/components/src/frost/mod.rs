//! Frosted glass: a surface that shows, blurred, what the window draws behind it.
//!
//! GPUI cannot blur what it has drawn. So covers and cards say where they are while they
//! are painted ([`behind`] and `Cover`), and the glass, painted after them, makes a small
//! blurred picture of those it covers. The graphics card only draws that one picture, which
//! is also quick where there is no card and the processor draws.
//!
//! Text is not in the picture: blurred this much, it would not be seen.

mod picture;

use gpui::{
    canvas, point, size, App, Bounds, Corners, Global, Hsla, ImageId, IntoElement, Pixels,
    RenderImage, Rgba, Styled, Window, WindowId,
};
use image::{Frame, RgbaImage};
use picture::{Item, Look, Paint, Rect, Thumb};
use std::collections::HashMap;
use std::sync::Arc;

/// Small copies of covers that are kept. A page has far fewer covers under the glass.
const THUMBS: usize = 128;

#[derive(Default)]
struct Frost {
    /// The window with the glass, while there is glass.
    window: Option<WindowId>,
    /// What this frame has drawn so far, from the bottom up.
    items: Vec<Behind>,
    thumbs: HashMap<ImageId, Arc<Thumb>>,
    last: Option<(Picture, Arc<RenderImage>)>,
}

impl Global for Frost {}

struct Behind {
    bounds: Bounds<Pixels>,
    /// What can be seen of it.
    clip: Bounds<Pixels>,
    radius: Pixels,
    what: What,
}

enum What {
    Color(Hsla),
    Cover(Arc<RenderImage>),
}

/// What a picture was made of: with the same again, it is drawn again.
#[derive(PartialEq)]
struct Picture {
    size: (f32, f32),
    look: Look,
    items: Vec<Item>,
}

/// Starts a frame of `window`; `on`: it has glass. Called before anything is drawn in it.
pub fn begin_frost(on: bool, window: &Window, cx: &mut App) {
    if !on && !cx.has_global::<Frost>() {
        return;
    }
    let frost = cx.default_global::<Frost>();
    frost.items.clear();
    frost.window = on.then(|| window.window_handle().window_id());
    if !on {
        frost.thumbs.clear();
        if let Some((_, old)) = frost.last.take() {
            cx.drop_image(old, None);
        }
    }
}

fn record(
    bounds: Bounds<Pixels>,
    radius: Pixels,
    window: &Window,
    cx: &mut App,
    what: impl FnOnce(&mut App) -> What,
) {
    let id = window.window_handle().window_id();
    if cx.try_global::<Frost>().and_then(|f| f.window) != Some(id) {
        return;
    }
    let clip = window.content_mask().bounds;
    if !bounds.intersects(&clip) {
        return;
    }
    let what = what(cx);
    cx.global_mut::<Frost>().items.push(Behind {
        bounds,
        clip,
        radius,
        what,
    });
}

/// Goes into an element with this background, so that glass over it shows the color.
pub fn behind(color: Hsla, radius: Pixels) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            record(bounds, radius, window, cx, |_| What::Color(color));
        },
    )
    .absolute()
    .inset_0()
}

/// The same for a cover: its picture once `loaded` has it, and until then `color`.
pub(crate) fn behind_cover(
    color: Hsla,
    radius: Pixels,
    loaded: impl FnOnce(&App) -> Option<Arc<RenderImage>> + 'static,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            record(bounds, radius, window, cx, |cx| {
                loaded(cx).map_or(What::Color(color), What::Cover)
            });
        },
    )
    .absolute()
    .inset_0()
}

/// The glass itself, as large as its parent. `tint` is the color of the glass and `page`
/// that of the window behind everything; `blur` is the standard deviation.
pub fn frost(tint: Hsla, page: Hsla, radius: Pixels, blur: Pixels) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            if paint(bounds, [tint, page], radius, blur, window, cx).is_err() {
                // No room in the memory of the graphics card: the bar without the glass.
                window.paint_quad(gpui::fill(bounds, tint).corner_radii(radius));
            }
        },
    )
    .absolute()
    .inset_0()
}

fn paint(
    glass: Bounds<Pixels>,
    [tint, page]: [Hsla; 2],
    radius: Pixels,
    blur: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Result<()> {
    let frost = cx.default_global::<Frost>();
    let reach = gpui::px(picture::REACH);
    let near = glass.dilate(reach);
    let Frost { items, thumbs, .. } = frost;
    if thumbs.len() > THUMBS {
        thumbs.clear();
    }
    let rect = |b: Bounds<Pixels>| Rect {
        left: f32::from(b.left() - glass.left()),
        top: f32::from(b.top() - glass.top()),
        right: f32::from(b.right() - glass.left()),
        bottom: f32::from(b.bottom() - glass.top()),
    };
    let items = items.iter();
    let items = items.filter(|i| i.bounds.intersect(&i.clip).intersects(&near));
    let made_of = Picture {
        size: (glass.size.width.into(), glass.size.height.into()),
        look: Look {
            tint: rgb(tint),
            page: rgb(page),
            radius: radius.into(),
            blur: blur.into(),
        },
        items: items
            .map(|i| Item {
                bounds: rect(i.bounds),
                clip: rect(i.clip),
                radius: i.radius.into(),
                paint: match &i.what {
                    What::Color(color) => Paint::Color(rgb(*color), color.a),
                    What::Cover(image) => {
                        let thumb = thumbs.entry(image.id);
                        Paint::Cover(thumb.or_insert_with(|| thumb_of(image)).clone())
                    }
                },
            })
            .collect(),
    };
    let same = frost.last.as_ref().filter(|(of, _)| *of == made_of);
    let image = match same {
        Some((_, image)) => image.clone(),
        None => {
            let Some(image) = draw(&made_of) else {
                return Ok(());
            };
            if let Some((_, old)) = frost.last.replace((made_of, image.clone())) {
                window.drop_image(old)?;
            }
            image
        }
    };
    // One pixel more on each side: along its edge a picture takes in some of its neighbours
    // in the memory of the graphics card.
    let pixels = image.size(0);
    let pixel = size(
        glass.size.width / (pixels.width.0 - 2) as f32,
        glass.size.height / (pixels.height.0 - 2) as f32,
    );
    let whole = Bounds::new(
        glass.origin - point(pixel.width, pixel.height),
        size(
            pixel.width * pixels.width.0 as f32,
            pixel.height * pixels.height.0 as f32,
        ),
    );
    window.paint_image(glass, whole, Corners::all(radius), image, 0, false)
}

fn draw(of: &Picture) -> Option<Arc<RenderImage>> {
    let (width, height, pixels) = picture::draw(of.size, of.look, &of.items)?;
    let pixels = RgbaImage::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(pixels)])))
}

fn thumb_of(image: &RenderImage) -> Arc<Thumb> {
    let size = image.size(0);
    let bytes = image.as_bytes(0).unwrap_or_default();
    Arc::new(Thumb::new(
        image.id.0,
        bytes,
        size.width.0.max(0) as usize,
        size.height.0.max(0) as usize,
    ))
}

fn rgb(color: Hsla) -> [f32; 3] {
    let Rgba { r, g, b, .. } = color.into();
    [r, g, b]
}
