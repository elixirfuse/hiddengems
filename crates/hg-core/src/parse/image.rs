//! Image parser (IDX-9): png / jpeg / gif / webp / bmp. One image is one chunk, with the
//! cleaned filename as text context; the parser hands the original bytes to the pipeline,
//! which does not store them, and lets it derive the text chunk (`Picture: <name>`,
//! [`crate::index::image`]). The default path never decodes pixels: only the magic
//! bytes are sniffed and the header dimensions read, so ingesting huge photos stays
//! cheap and cross-platform-safe (no OS codecs).
//!
//! The name is cleaned by dropping the extension and turning separator runs into single
//! spaces. Unknown or corrupt payloads fail with `ParseErrorKind::Unsupported` — never
//! silent garbage.

use std::io::Cursor;

use image::ImageFormat;

use crate::contract::{ImageAsset, ParsedDocument, Parser};
use crate::error::{Error, ParseError, ParseErrorKind, Result};

/// The formats this parser claims. Everything else the `image` crate recognizes
/// (tiff, ico, ...) stays unsupported until a task asks for it.
const FORMATS: [ImageFormat; 5] = [
    ImageFormat::Png,
    ImageFormat::Jpeg,
    ImageFormat::Gif,
    ImageFormat::WebP,
    ImageFormat::Bmp,
];

/// The (mime, ext) keys [`ImageParser`] registers with the [`super::ParserRegistry`].
pub const KEYS: [(&str, &str); 6] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/jpeg", "jpeg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
    ("image/bmp", "bmp"),
];

/// Claims these image formats, by detected mime type or by extension (mime_guess
/// can mislabel, IDX-2).
#[derive(Debug, Default)]
pub struct ImageParser;

/// Older and vendor MIME names that programs still send for the same formats.
const MIME_ALIASES: [(&str, ImageFormat); 4] = [
    ("image/jpg", ImageFormat::Jpeg),
    ("image/pjpeg", ImageFormat::Jpeg),
    ("image/x-png", ImageFormat::Png),
    ("image/x-ms-bmp", ImageFormat::Bmp),
];

impl Parser for ImageParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        FORMATS
            .iter()
            .any(|format| mime.eq_ignore_ascii_case(&mime_of(*format)))
            || MIME_ALIASES
                .iter()
                .any(|(alias, _)| mime.eq_ignore_ascii_case(alias))
            || KEYS.iter().any(|(_, key)| ext.eq_ignore_ascii_case(key))
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        let format = sniff(bytes, name)?;
        let (width, height) = dimensions(bytes, name, format)?;
        let cleaned = clean_image_file_name(name);
        Ok(ParsedDocument {
            text: cleaned.clone(),
            images: vec![ImageAsset {
                bytes: bytes.to_vec(),
                mime: Some(mime_of(format)),
            }],
            title: None,
            meta: serde_json::json!({
                "parser": "image",
                "format": format_name(format),
                "width": width,
                "height": height,
                "cleaned_name": cleaned,
            }),
        })
    }
}

/// The (mime, ext) of a claimed format, told by its signature. For files of any name, so a
/// text that begins with "BM" must not become a bitmap: its header has four empty bytes.
pub(super) fn recognize(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    let format = image::guess_format(bytes).ok()?;
    if format == ImageFormat::Bmp && bytes.get(6..10) != Some(&[0; 4]) {
        return None;
    }
    let mime = FORMATS.contains(&format).then(|| mime_of(format))?;
    KEYS.into_iter().find(|(key, _)| *key == mime)
}

/// Sniffs the magic bytes and refuses everything the task does not claim, plus
/// unrecognizable payloads (unsupported, never garbage-in).
fn sniff(bytes: &[u8], name: &str) -> Result<ImageFormat> {
    let format = image::guess_format(bytes)
        .map_err(|_| rejected(name, "no recognized image format signature"))?;
    if !FORMATS.contains(&format) {
        return Err(rejected(
            name,
            format!(
                "format `{}` is not claimed by the image parser",
                format_name(format)
            ),
        ));
    }
    Ok(format)
}

/// Reads the header dimensions only (`ImageReader::into_dimensions` decodes no pixels).
/// A truncated or corrupt header is an unsupported payload.
fn dimensions(bytes: &[u8], name: &str, format: ImageFormat) -> Result<(u32, u32)> {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| rejected(name, format!("header read failed: {error}")))?
        .into_dimensions()
        .map_err(|error| {
            rejected(
                name,
                format!(
                    "{} header unreadable (corrupt payload?): {error}",
                    format_name(format)
                ),
            )
        })
}

/// The mime type an image format round-trips as (what `sources.mime_type` records).
/// Total: unclaimed formats only ever reach it in rejection messages.
fn mime_of(format: ImageFormat) -> String {
    match format {
        ImageFormat::Png => "image/png".to_owned(),
        ImageFormat::Jpeg => "image/jpeg".to_owned(),
        ImageFormat::Gif => "image/gif".to_owned(),
        ImageFormat::WebP => "image/webp".to_owned(),
        ImageFormat::Bmp => "image/bmp".to_owned(),
        other => format!("{other:?}").to_ascii_lowercase(),
    }
}

/// The lowercase format name recorded in `meta.format` (and rejection messages).
fn format_name(format: ImageFormat) -> String {
    match format {
        ImageFormat::Png => "png".to_owned(),
        ImageFormat::Jpeg => "jpeg".to_owned(),
        ImageFormat::Gif => "gif".to_owned(),
        ImageFormat::WebP => "webp".to_owned(),
        other => format!("{other:?}").to_ascii_lowercase(),
    }
}

/// The words in a file name: drop the extension, collapse separator runs to single spaces,
/// trim. Letters and digits (unicode-aware) survive; an empty result falls back to the raw
/// name.
pub fn clean_image_file_name(name: &str) -> String {
    let stem = std::path::Path::new(name)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_owned());
    let mut cleaned = String::with_capacity(stem.len());
    let mut separator = false;
    for ch in stem.chars() {
        if ch.is_alphanumeric() {
            cleaned.push(ch);
            separator = false;
        } else if !separator && !cleaned.is_empty() {
            cleaned.push(' ');
            separator = true;
        }
    }
    let trimmed = cleaned.trim_end();
    if trimmed.is_empty() {
        name.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn rejected(name: &str, message: impl std::fmt::Display) -> Error {
    Error::Parse(ParseError::new(
        ParseErrorKind::Unsupported,
        name,
        message.to_string(),
    ))
}

/// Registers the parser under its (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&KEYS, ImageParser);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny 3x2 RGB image encoded in the given claimed format (fixtures are generated,
    /// not committed — no binary fixtures in the repo for IDX-9).
    fn fixture(format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(3, 2)
            .write_to(&mut out, format)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn claims_its_formats_by_mime_and_extension() {
        assert!(ImageParser.supports("image/png", "png"));
        assert!(ImageParser.supports("IMAGE/JPEG", "JPG"));
        assert!(ImageParser.supports("application/octet-stream", "jpeg"));
        assert!(ImageParser.supports("image/gif", "gif"));
        assert!(ImageParser.supports("image/webp", "webp"));
        assert!(ImageParser.supports("image/bmp", "bmp"));
        for (alias, ext) in [
            ("image/jpg", "jpg"),
            ("image/pjpeg", "jpeg"),
            ("image/x-png", "png"),
            ("image/x-ms-bmp", "bmp"),
        ] {
            assert!(ImageParser.supports(alias, ""), "{alias}");
            assert!(ImageParser.supports(alias, ext), "{alias}/{ext}");
        }
        // Anything else stays unclaimed: other image formats and non-images.
        assert!(!ImageParser.supports("image/tiff", "tif"));
        assert!(!ImageParser.supports("image/svg+xml", "svg"));
        assert!(!ImageParser.supports("text/plain", "txt"));
    }

    #[test]
    fn png_fixture_round_trips_with_header_metadata_and_cleaned_name() {
        let bytes = fixture(ImageFormat::Png);
        let parsed = ImageParser.parse(&bytes, "beach-sunset_2026.png").unwrap();
        assert_eq!(parsed.text, "beach sunset 2026");
        assert_eq!(parsed.title, None);
        assert_eq!(parsed.images.len(), 1);
        assert_eq!(parsed.images[0].bytes, bytes);
        assert_eq!(parsed.images[0].mime.as_deref(), Some("image/png"));
        assert_eq!(parsed.meta["parser"], "image");
        assert_eq!(parsed.meta["format"], "png");
        assert_eq!(parsed.meta["width"], 3);
        assert_eq!(parsed.meta["height"], 2);
        assert_eq!(parsed.meta["cleaned_name"], "beach sunset 2026");
    }

    #[test]
    fn jpeg_gif_webp_and_bmp_fixtures_parse_without_pixel_decoding() {
        for (format, expected_mime) in [
            (ImageFormat::Jpeg, "image/jpeg"),
            (ImageFormat::Gif, "image/gif"),
            (ImageFormat::WebP, "image/webp"),
            (ImageFormat::Bmp, "image/bmp"),
        ] {
            let bytes = fixture(format);
            let parsed = ImageParser.parse(&bytes, "photo.img").unwrap();
            assert_eq!(parsed.images[0].mime.as_deref(), Some(expected_mime));
            assert_eq!(parsed.meta["width"], 3);
        }
    }

    #[test]
    fn garbage_and_truncated_payloads_are_rejected_as_unsupported() {
        for (name, bytes) in [
            ("empty.png", Vec::new()),
            ("text.png", b"not an image at all".to_vec()),
            ("truncated.png", fixture(ImageFormat::Png)[..12].to_vec()),
            ("truncated.gif", fixture(ImageFormat::Gif)[..10].to_vec()),
        ] {
            let error = ImageParser.parse(&bytes, name).unwrap_err();
            assert!(
                matches!(&error, Error::Parse(e) if e.kind == ParseErrorKind::Unsupported),
                "{name}: {error:?}"
            );
        }
    }

    #[test]
    fn other_image_formats_are_rejected() {
        // A recognized image signature (tiff) that this parser does not claim.
        let error = ImageParser.parse(b"II*\0xxxx", "scan.tiff").unwrap_err();
        assert!(
            matches!(&error, Error::Parse(e) if e.kind == ParseErrorKind::Unsupported),
            "{error:?}"
        );
        assert!(error.to_string().contains("tiff"), "{error}");
    }

    #[test]
    fn filenames_are_cleaned() {
        assert_eq!(
            clean_image_file_name("beach-sunset_2026.jpg"),
            "beach sunset 2026"
        );
        assert_eq!(clean_image_file_name("IMG_0001.JPEG"), "IMG 0001");
        assert_eq!(clean_image_file_name("photo"), "photo");
        assert_eq!(
            clean_image_file_name("no--separators..png"),
            "no separators"
        );
        // Unicode letters and digits survive; extensionless names pass through.
        assert_eq!(clean_image_file_name("café_terra.png"), "café terra");
        // A separator-only stem falls back to the raw name instead of empty text.
        assert_eq!(clean_image_file_name("---.png"), "---.png");
    }

    #[test]
    fn registers_every_mime_ext_pair_with_the_registry() {
        let mut registry = super::super::ParserRegistry::new();
        register(&mut registry);
        let bytes = fixture(ImageFormat::Png);
        for (mime, ext) in KEYS {
            assert!(
                registry.find(mime, ext).is_some(),
                "no parser for ({mime}, {ext})"
            );
        }
        // The registered parser parses through the registry's fast path.
        let parsed = registry
            .parse(&bytes, "shot.png", "image/png")
            .expect("image routes through the registry");
        assert_eq!(parsed.meta["parser"], "image");
    }
}
