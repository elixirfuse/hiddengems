//! Bounded extraction and validation of raster images embedded inside documents
//! (DOCX, PPTX, XLSX, ODT/ODP/ODS, EPUB, EML, ZIP).
//!
//! Bullets, tracking pixels and small UI icons (< [`MIN_EMBEDDED_IMAGE_DIM`] px)
//! are dropped, decompression-bomb dimensions are refused via header-only reads, and per-file
//! / per-document caps keep hostile archives bounded.

use std::io::Cursor;

use crate::contract::ImageAsset;
use crate::parse::zip_safe::SafeZip;

/// Images narrower or shorter than this are skipped as icons/spacers/tracking pixels.
pub const MIN_EMBEDDED_IMAGE_DIM: u32 = 64;
/// Maximum number of embedded images extracted from a single container document.
pub const MAX_EMBEDDED_IMAGES: usize = 32;
/// Maximum raw byte size of a single embedded image.
pub const MAX_EMBEDDED_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum combined raw byte size of all embedded images extracted from one document.
pub const MAX_TOTAL_EMBEDDED_IMAGE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum allowed side length (header-only bomb guard).
const MAX_IMAGE_SIDE: u32 = 16_384;
/// Maximum allowed pixel count (header-only bomb guard).
const MAX_IMAGE_PIXELS: u64 = 36_000_000;

/// Supported raster image extensions for quick filtering before reading ZIP entries.
const IMAGE_EXTS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// Returns `true` if `ext` is one of the supported raster image extensions.
pub(super) fn is_image_ext(ext: &str) -> bool {
    IMAGE_EXTS
        .iter()
        .any(|known| ext.eq_ignore_ascii_case(known))
}

/// Validates raw image bytes without decoding pixels: checks size cap, magic signature
/// (supported formats only, including BMP's zero header bytes), tiny-icon filter, and
/// bomb-safe header dimensions. Returns `Some((canonical_mime, width, height))` when usable.
pub fn validate_embedded_image(bytes: &[u8], label: &str) -> Option<(String, u32, u32)> {
    if bytes.is_empty() || bytes.len() > MAX_EMBEDDED_IMAGE_BYTES {
        return None;
    }
    let (mime, _) = super::image::recognize(bytes)?;
    let (width, height) = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    if width < MIN_EMBEDDED_IMAGE_DIM || height < MIN_EMBEDDED_IMAGE_DIM {
        tracing::debug!(
            target: "ingest",
            "Left out a very small picture in {label} ({width}x{height})"
        );
        return None;
    }
    if width > MAX_IMAGE_SIDE
        || height > MAX_IMAGE_SIDE
        || u64::from(width).saturating_mul(u64::from(height)) > MAX_IMAGE_PIXELS
    {
        tracing::debug!(
            target: "ingest",
            "Skipping oversized embedded image `{label}` ({width}x{height})"
        );
        return None;
    }
    Some((mime.to_owned(), width, height))
}

/// Extracts bounded, validated raster images from `archive` whose normalized lowercase path
/// starts with any prefix in `prefixes` (pass `&[""]` to scan all non-directory entries).
/// Failures on individual entries never fail the parent document.
pub fn extract_from_zip(
    archive: &mut SafeZip,
    prefixes: &[&str],
    doc_name: &str,
) -> Vec<ImageAsset> {
    let mut entries = archive.names().to_vec();
    entries.sort();
    let mut images = Vec::new();
    let mut total_bytes = 0usize;
    let scan_all = prefixes.contains(&"");
    for entry in entries {
        if images.len() >= MAX_EMBEDDED_IMAGES || total_bytes >= MAX_TOTAL_EMBEDDED_IMAGE_BYTES {
            break;
        }
        if entry.ends_with('/') {
            continue;
        }
        let normalized = entry.replace('\\', "/").to_ascii_lowercase();
        let in_scope = scan_all || prefixes.iter().any(|prefix| normalized.starts_with(prefix));
        if !in_scope {
            continue;
        }
        let ext = super::ParserRegistry::extension_of(&entry);
        if !ext.is_empty() && !is_image_ext(&ext) {
            continue;
        }
        let label = format!("{doc_name}/{entry}");
        let bytes = match archive.read(&entry, doc_name) {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::debug!(target: "ingest", "Skipping unreadable embedded image `{label}`: {error}");
                continue;
            }
        };
        let Some((mime, _, _)) = validate_embedded_image(&bytes, &label) else {
            continue;
        };
        // Looking for a smaller one would unpack all the rest only to throw it away.
        if total_bytes.saturating_add(bytes.len()) > MAX_TOTAL_EMBEDDED_IMAGE_BYTES {
            break;
        }
        total_bytes += bytes.len();
        images.push(ImageAsset {
            bytes,
            mime: Some(mime),
        });
    }
    images
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::parse::zip_safe::ZipLimits;

    #[test]
    fn nothing_is_read_after_the_limit_for_one_document() {
        const MIB: usize = 1024 * 1024;
        let mut photo = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(64, 64)
            .write_to(&mut photo, image::ImageFormat::Png)
            .unwrap();
        let mut photo = photo.into_inner();
        // Bytes after the end of a PNG are ignored.
        photo.resize(7 * MIB, 0);
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for n in 0..6 {
            writer.start_file(format!("{n}.png"), stored).unwrap();
            writer.write_all(&photo).unwrap();
        }
        writer.start_file("rest.txt", stored).unwrap();
        writer.write_all(&vec![b'x'; 5 * MIB]).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        let limits = ZipLimits {
            max_uncompressed_bytes: 44 * MIB as u64,
            ..ZipLimits::default()
        };
        let mut archive = SafeZip::open(&bytes, limits, "a.zip").unwrap();
        assert_eq!(extract_from_zip(&mut archive, &[""], "a.zip").len(), 4);
        // The fifth is over the limit. Reading the sixth too would leave no room for this.
        assert!(archive.read("rest.txt", "a.zip").is_ok());
    }
}
