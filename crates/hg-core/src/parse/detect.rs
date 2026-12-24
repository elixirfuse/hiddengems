//! Reading a file by what it is when its name says something else (IDX-21): a Word file
//! called `.pdf` would fail as damaged, and a PDF called `.txt` would pass as text and fill
//! the index with noise.
//!
//! Only formats with a clear signature are told. Text formats have none, so among them the
//! name decides.

use std::path::Path;

use crate::contract::ParsedDocument;
use crate::error::{Error, ParseError, Result};

use super::zip_safe::{SafeZip, ZipLimits};
use super::{ParserRegistry, archive, ebook, image, office, pdf};

type Key = (&'static str, &'static str);

impl ParserRegistry {
    /// [`Self::parse`], except that a recognized content wins over the name. Also returns the
    /// mime type the file was read as.
    pub fn parse_by_content(
        &self,
        bytes: &[u8],
        name: &str,
        mime: &str,
    ) -> Result<(ParsedDocument, String)> {
        let ext = Self::extension_of(name);
        let other = recognize(bytes, name, &ext)
            .filter(|(true_mime, true_ext)| *true_mime != mime && *true_ext != ext)
            .and_then(|(mime, ext)| Some((self.find(mime, ext)?, mime, ext)));
        let Some((parser, mime, ext)) = other else {
            return Ok((self.parse(bytes, name, mime)?, mime.to_owned()));
        };
        tracing::debug!(target: "ingest", "`{name}` is read as {ext}");
        // Parsers for more than one format choose by the extension.
        let true_name = if name.is_empty() {
            format!("file.{ext}")
        } else {
            let rewritten = Path::new(name).with_extension(ext);
            if rewritten.extension().is_some() {
                rewritten.to_string_lossy().into_owned()
            } else {
                format!("{name}.{ext}")
            }
        };
        match parser.parse(bytes, &true_name) {
            Ok(parsed) => Ok((parsed, mime.to_owned())),
            Err(Error::Parse(error)) => Err(Error::Parse(ParseError {
                input: name.to_owned(),
                ..error
            })),
            Err(error) => Err(error),
        }
    }
}

/// Whether `prefix` begins with the signature of a format that [`ParserRegistry::parse_by_content`]
/// can recognize even without a matching file extension (IDX-21).
pub fn has_magic_signature(prefix: &[u8]) -> bool {
    prefix.starts_with(b"%PDF-")
        || prefix.starts_with(br"{\rtf")
        || prefix.starts_with(b"PK\x03\x04")
        || image::recognize(prefix).is_some()
}

pub(super) fn recognize(bytes: &[u8], name: &str, ext: &str) -> Option<Key> {
    if bytes.starts_with(b"%PDF-") {
        Some(pdf::KEYS[0])
    } else if bytes.starts_with(br"{\rtf") {
        ebook::KEYS.into_iter().find(|(_, ext)| *ext == "rtf")
    } else if bytes.starts_with(b"PK\x03\x04") {
        package(bytes, name, ext)
    } else {
        image::recognize(bytes)
    }
}

/// Which of the formats that are ZIP archives this is.
fn package(bytes: &[u8], name: &str, ext: &str) -> Option<Key> {
    let packages = || office::KEYS.into_iter().chain(ebook::KEYS);
    let mut archive = SafeZip::open(bytes, ZipLimits::default(), name).ok()?;
    if archive.contains("mimetype") {
        let mime = archive.read("mimetype", name).ok()?;
        return packages().find(|(key, _)| key.as_bytes() == mime.trim_ascii());
    }
    // Every Office file has this entry. The folders alone could be someone's own.
    if archive.contains("[Content_Types].xml") {
        let holds = |folder: &str| archive.names().iter().any(|name| name.starts_with(folder));
        let found = [("word/", "docx"), ("ppt/", "pptx"), ("xl/", "xlsx")]
            .into_iter()
            .find(|(folder, _)| holds(folder));
        return found.and_then(|(_, ext)| packages().find(|(_, key)| *key == ext));
    }
    // Under a package extension this is a damaged file; under an unknown container extension
    // like `.jar` or `.apk` it is not a document archive. Extensionless files and files
    // mislabeled with a known non-package extension fall back to zip.
    let claims_package = packages().any(|(_, key)| key == ext);
    let known_non_package = matches!(
        ext,
        "txt"
            | "text"
            | "md"
            | "markdown"
            | "mkd"
            | "rst"
            | "adoc"
            | "tex"
            | "json"
            | "html"
            | "htm"
            | "xhtml"
            | "xml"
            | "svg"
            | "csv"
            | "tsv"
            | "eml"
            | "ics"
            | "srt"
            | "vtt"
            | "pdf"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "zip"
    );
    (!claims_package && (ext.is_empty() || known_non_package)).then_some(archive::KEYS[0])
}
