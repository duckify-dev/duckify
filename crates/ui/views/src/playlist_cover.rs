//! Makes a cover for a playlist out of any picture: a square JPEG small enough for Spotify.

use duckify_domain::ports::COVER_MAX_BYTES;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageError, ImageReader, Rgb, RgbImage};
use std::path::Path;

/// Spotify's largest covers are this wide.
const SIDE: u32 = 640;
/// Tried in turn until the picture is small enough.
const QUALITIES: [u8; 5] = [90, 80, 65, 45, 25];

/// Reads the whole picture, so not on the UI thread.
pub fn read(path: &Path) -> Result<Vec<u8>, ImageError> {
    let mut decoder = ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    // Phones save photos lying on their side, with a note how to turn them.
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    encode(&square(picture))
}

/// The middle of the picture, on white where it is see-through.
fn square(picture: DynamicImage) -> RgbImage {
    let side = picture.width().min(picture.height());
    let (x, y) = ((picture.width() - side) / 2, (picture.height() - side) / 2);
    let mut picture = picture.crop_imm(x, y, side, side);
    if side > SIDE {
        picture = picture.resize_exact(SIDE, SIDE, FilterType::Triangle);
    }
    let picture = picture.into_rgba8();
    RgbImage::from_fn(picture.width(), picture.height(), |x, y| {
        let [r, g, b, a] = picture.get_pixel(x, y).0;
        let over = |c: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a))) / 255) as u8;
        Rgb([over(r), over(g), over(b)])
    })
}

fn encode(picture: &RgbImage) -> Result<Vec<u8>, ImageError> {
    let mut jpeg = Vec::new();
    for quality in QUALITIES {
        jpeg.clear();
        JpegEncoder::new_with_quality(&mut jpeg, quality).encode_image(picture)?;
        if jpeg.len() <= COVER_MAX_BYTES {
            break;
        }
    }
    Ok(jpeg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    #[test]
    fn the_middle_of_a_wide_picture_stays() {
        let wide = RgbaImage::from_fn(1600, 800, |x, _| match x {
            400..1200 => Rgba([200, 0, 0, 255]),
            _ => Rgba([0, 0, 200, 255]),
        });
        let cover = square(wide.into());
        assert_eq!(cover.dimensions(), (SIDE, SIDE));
        assert!(cover.pixels().all(|p| p.0[0] > 190 && p.0[2] < 10));
    }

    #[test]
    fn a_small_picture_stays_small_and_see_through_is_white() {
        let cover = square(RgbaImage::new(40, 60).into());
        assert_eq!(cover.dimensions(), (40, 40));
        assert_eq!(cover.get_pixel(0, 0).0, [255; 3]);
    }

    /// Noise is the worst there is for JPEG.
    #[test]
    fn even_the_busiest_picture_fits() {
        let mut n = 1u32;
        let noise = RgbImage::from_fn(SIDE, SIDE, |_, _| {
            n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [a, b, c, _] = n.to_be_bytes();
            Rgb([a, b, c])
        });
        let jpeg = encode(&noise).unwrap();
        assert!(jpeg.len() <= COVER_MAX_BYTES, "{} bytes", jpeg.len());
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
    }

    #[test]
    fn a_file_that_is_no_picture_is_an_error() {
        assert!(read(Path::new(file!())).is_err());
        assert!(read(Path::new("there is none.png")).is_err());
    }
}
