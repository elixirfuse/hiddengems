//! A picture cut up the way EmbeddingGemma 2's vision encoder reads it. Must give what
//! `Gemma4ImageProcessor` of Hugging Face Transformers gives, or the vectors drift.

use std::io::Cursor;

use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbImage};

use crate::error::{Error, ParseError, ParseErrorKind, Result};

/// Pixels along one side of a patch.
const PATCH: u32 = 16;
/// The encoder joins squares of this many patches a side into one token.
const POOL: u32 = 3;
/// Both sides of the resized picture are multiples of this.
const STEP: u32 = PATCH * POOL;
/// Values per patch: its pixels, row by row, as RGB.
pub const PATCH_VALUES: usize = (PATCH * PATCH * 3) as usize;

/// Room for the largest photos that cameras make, 200 megapixels.
const MAX_DECODED_BYTES: u64 = 1024 * 1024 * 1024;

/// The input of the vision encoder.
#[derive(Clone, Debug, PartialEq)]
pub struct Patches {
    /// [`PATCH_VALUES`] numbers from 0 to 1 for each patch, left to right, then down.
    pub values: Vec<f32>,
    pub columns: usize,
    pub rows: usize,
}

impl Patches {
    /// Decodes `picture` and scales it to give at most `max_tokens` tokens. Blocks.
    ///
    /// Fails with [`Error::Parse`] when it cannot be decoded or would take too much memory.
    pub fn new(picture: &[u8], max_tokens: u32) -> Result<Self> {
        let picture = decode(picture).map_err(|error| {
            Error::Parse(ParseError::new(
                ParseErrorKind::Unsupported,
                "picture",
                format!("cannot be decoded: {error}"),
            ))
        })?;
        let (width, height) = target_size(picture.width(), picture.height(), max_tokens);
        // Scaling first makes a copy of the full width, with four numbers of four bytes for
        // each pixel.
        if u64::from(picture.width()) * u64::from(height) * 16 > MAX_DECODED_BYTES {
            return Err(Error::Parse(ParseError::new(
                ParseErrorKind::Unsupported,
                "picture",
                "it is too wide for its height",
            )));
        }
        let small = image::imageops::resize(&picture, width, height, FilterType::CatmullRom);
        let (columns, rows) = (width / PATCH, height / PATCH);
        let mut values = Vec::with_capacity((columns * rows) as usize * PATCH_VALUES);
        for row in 0..rows {
            for column in 0..columns {
                for y in 0..PATCH {
                    for x in 0..PATCH {
                        let pixel = small.get_pixel(column * PATCH + x, row * PATCH + y);
                        values.extend(pixel.0.map(|value| f32::from(value) / 255.0));
                    }
                }
            }
        }
        Ok(Self {
            values,
            columns: columns as usize,
            rows: rows as usize,
        })
    }
}

fn decode(bytes: &[u8]) -> image::ImageResult<RgbImage> {
    // A small file can claim a huge picture.
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder()?;
    // `from_decoder` does not check the size of the pixels itself. The steps below take up to
    // four bytes for each, also where the file needs fewer.
    let (width, height) = decoder.dimensions();
    let pixels = u64::from(width) * u64::from(height);
    limits.reserve(decoder.total_bytes().max(pixels.saturating_mul(4)))?;
    decoder.set_limits(limits)?;
    // Phones store photos sideways and note how to turn them.
    let turned = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(turned);
    if !picture.color().has_alpha() {
        return Ok(picture.into_rgb8());
    }
    // On white, as people see it. Dropping the alpha turns black writing on a transparent
    // background into black on black.
    let picture = picture.into_rgba8();
    Ok(RgbImage::from_fn(
        picture.width(),
        picture.height(),
        |x, y| {
            let [r, g, b, a] = picture.get_pixel(x, y).0.map(u32::from);
            image::Rgb([r, g, b].map(|value| ((value * a + 255 * (255 - a) + 127) / 255) as u8))
        },
    ))
}

/// The largest size of about the same shape that gives at most `max_tokens` tokens.
fn target_size(width: u32, height: u32, max_tokens: u32) -> (u32, u32) {
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let step = f64::from(STEP);
    let scale = (f64::from(max_tokens) * step * step / (w * h)).sqrt();
    let steps = |side: f64| (side * scale / step).floor() as u32;
    // A strip thinner than one step gets one, and its length then follows from its shape.
    let (columns, rows) = match (steps(w), steps(h)) {
        (0, 0) => (1, 1),
        (columns, 0) => (columns.min((w / h) as u32).clamp(1, max_tokens.max(1)), 1),
        (0, rows) => (1, rows.min((h / w) as u32).clamp(1, max_tokens.max(1))),
        both => both,
    };
    (columns * STEP, rows * STEP)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(picture: impl Into<DynamicImage>) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let picture: DynamicImage = picture.into();
        picture.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn sizes_are_those_of_the_reference() {
        // From `get_aspect_ratio_preserving_size` with 280 tokens.
        for (size, expected) in [
            ((1700, 2200), (672, 912)),
            ((800, 600), (912, 672)),
            ((48, 48), (768, 768)),
        ] {
            assert_eq!(target_size(size.0, size.1, 280), expected, "{size:?}");
        }
    }

    #[test]
    fn no_shape_goes_over_the_limit_or_vanishes() {
        for (width, height) in [(1, 1), (30_000, 10), (10, 30_000), (5_000, 40), (1, 65_000)] {
            for tokens in [70, 280] {
                let (w, h) = target_size(width, height, tokens);
                let made = (w / STEP) * (h / STEP);
                assert!((1..=tokens).contains(&made), "{width}x{height}: {w}x{h}");
            }
        }
    }

    #[test]
    fn patches_run_left_to_right_then_down() {
        // Red gives away the column, green the row, at the size that needs no scaling.
        let picture = RgbImage::from_fn(768, 768, |x, y| {
            image::Rgb([(x / PATCH) as u8, (y / PATCH) as u8, 255])
        });
        let patches = Patches::new(&png(picture), 256).unwrap();
        assert_eq!((patches.columns, patches.rows), (48, 48));
        let first = |patch: usize| &patches.values[patch * PATCH_VALUES..][..3];
        assert_eq!(first(0), [0.0, 0.0, 1.0]);
        assert_eq!(first(1), [1.0 / 255.0, 0.0, 1.0]);
        assert_eq!(first(48), [0.0, 1.0 / 255.0, 1.0]);
        assert_eq!(patches.values.len(), 48 * 48 * PATCH_VALUES);
    }

    #[test]
    fn what_is_transparent_is_white() {
        let picture = image::RgbaImage::from_pixel(60, 60, image::Rgba([0, 0, 0, 0]));
        let patches = Patches::new(&png(picture), 70).unwrap();
        assert!(patches.values.iter().all(|value| *value == 1.0));
    }

    #[test]
    fn a_photo_stored_sideways_is_turned() {
        // White on the left, black on the right; the note says to turn it clockwise.
        let photo = RgbImage::from_fn(768, 768, |x, _| image::Rgb([255 * u8::from(x < 384); 3]));
        let mut jpeg = Cursor::new(Vec::new());
        DynamicImage::from(photo)
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let mut noted = vec![0xFF, 0xD8, 0xFF, 0xE1, 0, 34];
        noted.extend(b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0");
        noted.extend(&jpeg.into_inner()[2..]);

        let patches = Patches::new(&noted, 256).unwrap();
        let bright = |patch: usize| patches.values[patch * PATCH_VALUES] > 0.5;
        assert!(bright(0) && bright(47), "the top row is white");
        assert!(
            !bright(47 * 48) && !bright(48 * 48 - 1),
            "the bottom row is black"
        );
    }

    #[test]
    fn every_format_that_ingest_takes_can_be_looked_at() {
        use image::ImageFormat::{Bmp, Gif, Jpeg, Png, WebP};
        let picture = DynamicImage::from(RgbImage::from_pixel(60, 60, image::Rgb([255; 3])));
        for format in [Png, Jpeg, Gif, WebP, Bmp] {
            let mut bytes = Cursor::new(Vec::new());
            picture.write_to(&mut bytes, format).unwrap();
            let patches = Patches::new(&bytes.into_inner(), 70).unwrap();
            assert!(patches.values[0] > 0.9, "{format:?}");
        }
    }

    #[test]
    fn a_tiny_file_cannot_ask_for_gigabytes() {
        // One pixel on a screen of 20,000 by 20,000: 1.6 GB of pixels from 35 bytes.
        let mut gif = b"GIF89a".to_vec();
        gif.extend(20_000_u16.to_le_bytes().repeat(2));
        gif.extend([0x80, 0, 0, 0, 0, 0, 255, 255, 255]);
        gif.extend([0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0, 0x3B]);
        assert_eq!(gif.len(), 35);
        assert!(matches!(decode(&gif), Err(image::ImageError::Limits(_))));
        assert!(matches!(Patches::new(&gif, 70), Err(Error::Parse(_))));

        // Three bytes per pixel fit, the four that the later steps may need do not.
        let mut bmp = Cursor::new(Vec::new());
        DynamicImage::from(RgbImage::new(60, 60))
            .write_to(&mut bmp, image::ImageFormat::Bmp)
            .unwrap();
        let mut bmp = bmp.into_inner();
        bmp[18..22].copy_from_slice(&20_000_i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&17_000_i32.to_le_bytes());
        assert!(matches!(decode(&bmp), Err(image::ImageError::Limits(_))));
    }

    #[test]
    fn a_strip_is_refused_only_when_scaling_it_takes_gigabytes() {
        let strip = png(image::GrayImage::new(3_000_000, 1));
        assert!(matches!(Patches::new(&strip, 70), Err(Error::Parse(_))));
        let strip = png(image::GrayImage::new(70_000, 10));
        assert_eq!(Patches::new(&strip, 70).unwrap().rows, 3);
        // A screenshot of a very long page.
        let tall = png(image::GrayImage::new(100, 70_000));
        assert_eq!(Patches::new(&tall, 70).unwrap().columns, 3);
    }

    #[test]
    fn a_damaged_picture_is_a_parse_error() {
        let mut broken = png(RgbImage::new(60, 60));
        broken.truncate(50);
        assert!(matches!(Patches::new(&broken, 70), Err(Error::Parse(_))));
    }
}
