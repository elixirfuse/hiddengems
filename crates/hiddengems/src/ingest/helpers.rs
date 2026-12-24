//! Pure helper functions for preparing a single file on its way into the index.

use std::io::Read;
use std::path::Path;

use hiddengems_core::contract::{ParsedDocument, SourceType};
use hiddengems_core::error::{ParseError, Result};
use hiddengems_core::index::{hex_digest, hex_digest_of, vision_fingerprint};

/// [`Engine::ingest`](crate::Engine::ingest) refuses larger files. They are read into memory
/// whole, and SQLite cannot store a value above this size.
pub const MAX_FILE_BYTES: u64 = 1_000_000_000;

/// Maximum prefix bytes read when sniffing an extensionless or unknown-extension file.
const HEADER_BYTES: u64 = 64;

/// Reads up to [`HEADER_BYTES`] from `path` without loading the entire file.
pub(super) fn read_header(path: &Path) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file").into());
    }
    let mut header = Vec::with_capacity(HEADER_BYTES as usize);
    file.take(HEADER_BYTES).read_to_end(&mut header)?;
    Ok(header)
}

/// Reads all bytes from `path`, refusing non-regular files and files above
/// [`MAX_FILE_BYTES`] before allocating.
pub(super) fn read_whole(path: &Path, name: &str) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a regular file").into());
    }
    let size = meta.len();
    let mut bytes = Vec::new();
    if size <= MAX_FILE_BYTES {
        bytes.reserve_exact(size as usize);
        // One byte more, to notice a file that is still growing.
        file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    }
    if size.max(bytes.len() as u64) > MAX_FILE_BYTES {
        let limit = format!("larger than {} MB", MAX_FILE_BYTES / 1_000_000);
        return Err(ParseError::too_large(name, limit).into());
    }
    Ok(bytes)
}

/// The dedup hash: the parsed text and any image bytes, so a photo whose pixels changed
/// under the same name re-indexes (IDX-9). PDFs add the capability fingerprint, and files
/// embedded by their looks the vision encoder.
pub(super) fn payload_hash(
    parsed: &ParsedDocument,
    mime: &str,
    pdf_fingerprint: &str,
    vision: Option<u32>,
) -> String {
    let mut parts = vec![parsed.text.as_bytes()];
    parts.extend(parsed.images.iter().map(|asset| asset.bytes.as_slice()));
    if source_type_for(mime) == SourceType::Pdf {
        parts.push(pdf_fingerprint.as_bytes());
    }
    let vision = vision.map(vision_fingerprint).unwrap_or_default();
    parts.push(vision.as_bytes());
    hex_digest_of(&parts)
}

/// Deterministic document id: sanitized file stem + 12 hex chars of the canonical URI.
pub(super) fn document_id_for(canonical_uri: &str, path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "doc".to_owned());
    let mut slug: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let tail = hex_digest(canonical_uri.as_bytes())[..12].to_owned();
    if slug.is_empty() {
        slug = "doc".to_owned();
    }
    format!("{slug}-{tail}")
}

/// The mimes the ingest registry handles map to source types; anything else is File.
pub(super) fn source_type_for(mime: &str) -> SourceType {
    match mime {
        "text/plain" => SourceType::Text,
        "text/markdown" | "text/x-markdown" => SourceType::Note,
        "text/html" | "application/xhtml+xml" => SourceType::File,
        // The formats the IDX-9 image parser claims, including older MIME names.
        "image/png" | "image/x-png" | "image/jpeg" | "image/jpg" | "image/pjpeg" | "image/gif"
        | "image/webp" | "image/bmp" | "image/x-ms-bmp" => SourceType::Image,
        // The IDX-10 text path (mime_guess maps `.pdf` to this essence).
        "application/pdf" => SourceType::Pdf,
        // The IDX-12 office/email/ebook/subtitle/tabular formats: parsed to text and
        // indexed like any document, as `DriveFile` (libraries hold that kind for them).
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        | "application/vnd.oasis.opendocument.text"
        | "application/vnd.oasis.opendocument.spreadsheet"
        | "application/vnd.oasis.opendocument.presentation"
        | "message/rfc822"
        | "text/calendar"
        | "application/epub+zip"
        | "application/rtf"
        | "text/rtf"
        | "application/x-subrip"
        | "text/vtt"
        | "text/csv" => SourceType::File,
        _ => SourceType::File,
    }
}

pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}
