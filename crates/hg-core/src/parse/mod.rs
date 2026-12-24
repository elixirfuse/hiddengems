//! Parser registry (IDX-2): turns raw file bytes into a [`ParsedDocument`] of extracted
//! text, keyed by (mime type, extension). Unknown binary formats must fail with
//! [`ParseErrorKind::Unsupported`] — never
//! silent garbage.
//!
//! Each format is one submodule to keep files small; new formats register their
//! (mime, ext) keys here. `parse` performs the lookup for a caller that only knows the
//! file name and its detected mime type (the CLI detects with `mime_guess`, IDX-8).

/// ZIP files: the documents inside, read by the other parsers.
pub mod archive;
/// Byte-to-text decoding shared by the text formats.
mod decode;
/// What a file is, by its first bytes instead of its name (IDX-21).
mod detect;
/// Bounded raster image extraction from container documents (DOCX/PPTX/XLSX/ODF/EPUB/EML/ZIP).
pub mod embedded_images;
mod html;
mod image;
mod markdown;
mod office;
mod patches;
mod pdf;
/// Cycle, depth and expansion checks ahead of `pdf-extract`, shared by both callers.
mod pdf_guard;
/// Visual-PDF render path (IDX-11): render/OCR engines and the routing plan. The
/// real engines live behind the `ocr` feature; the traits and plan compile everywhere.
pub mod pdf_visual;
/// Subtitle formats (IDX-12): srt / vtt, hand-rolled cue walkers.
pub mod subtitle;
/// SVG files: visible text, title and description between tags.
pub mod svg;
/// Tabular formats (IDX-12): csv and tsv rows as tab-joined text lines.
pub mod tabular;
mod txt;
/// XML files: the text between the tags.
pub mod xml;

/// Bounded zip extraction (IDX-12): the shared wrapper every zip-based parser
/// (docx/pptx/xlsx/odt/ods/odp/epub) goes through — entry-count, uncompressed-size,
/// per-entry and compression-ratio caps plus zip-slip name protection.
pub mod zip_safe;

/// Ebook & rich-text formats (IDX-12): epub (zip + XHTML spine) and rtf (hand-rolled).
pub mod ebook;
/// Email & calendar formats (IDX-12): eml via `mailparse`, ics hand-rolled.
pub mod email;

pub use archive::ZipParser;
pub use detect::has_magic_signature;
pub use ebook::{EpubParser, RtfParser};
pub use email::EmailParser;
pub use embedded_images::{MAX_EMBEDDED_IMAGES, MIN_EMBEDDED_IMAGE_DIM};
pub use html::HtmlParser;
pub use image::ImageParser;
pub use markdown::{Heading, MarkdownParser};
pub use office::OfficeParser;
pub use patches::{PATCH_VALUES, Patches};
pub use pdf::{
    PdfPage, PdfPageKind, PdfParser, VISUAL_PAGE_MIN_CHARS, is_visual_pdf_without_text,
    visual_pages,
};
pub use pdf_guard::ENCRYPTED_PDF;
pub use pdf_visual::{
    OCR_MARKER, OcrEngine, PageRender, PageRenderer, RenderedPage, scan_page_text, scan_text,
    visual_pdf_pages,
};
pub use subtitle::SubtitleParser;
pub use svg::SvgParser;
pub use tabular::CsvParser;
pub use txt::TxtParser;
pub use xml::XmlParser;
pub use zip_safe::{SafeZip, ZipLimits};

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::contract::{ParsedDocument, Parser};
use crate::error::{Error, ParseError, Result};

/// A parser claiming inputs by exact (mime, ext) keys; `supports` covers combinations
/// that were never registered.
struct Entry {
    parser: Arc<dyn Parser>,
}

/// The registry of available parsers.
#[derive(Default)]
pub struct ParserRegistry {
    parsers: Vec<Arc<dyn Parser>>,
    /// (mime, ext) -> parser. Keys are lowercase; lookups normalize.
    by_key: HashMap<(String, String), Entry>,
}

impl ParserRegistry {
    /// An empty registry (no parser claims anything).
    pub fn new() -> Self {
        Self::default()
    }

    /// The parsers the P1 text pipeline needs: plain text, markdown, HTML (IDX-2).
    /// PDF and the office formats join later (IDX-10..12).
    pub fn with_text_defaults() -> Self {
        let mut registry = Self::new();
        txt::register(&mut registry);
        markdown::register(&mut registry);
        html::register(&mut registry);
        registry
    }

    /// Everything `hgem ingest` supports: the text defaults plus the image formats
    /// (IDX-9), the PDF text path (IDX-10), and the office/email/ebook/subtitle/
    /// tabular formats (IDX-12), xml and zip. One image file = one chunk; the bytes are
    /// not stored. PDF text pages join per-page and chunk
    /// normally; text-less pages are flagged for the IDX-11 render path
    /// ([`pdf::visual_pages`]). Office slides print as `## Slide <N>` blocks and
    /// sheets as `## Sheet "<name>"` blocks; every zip-based
    /// format goes through [`zip_safe`]'s bounded wrapper.
    pub fn with_defaults() -> Self {
        let mut registry = Self::documents();
        image::register(&mut registry);
        archive::register(&mut registry, Self::documents());
        registry
    }

    /// The formats that give text, which is also what is read inside a ZIP file.
    fn documents() -> Self {
        let mut registry = Self::with_text_defaults();
        pdf::register(&mut registry);
        office::register(&mut registry);
        email::register(&mut registry);
        ebook::register(&mut registry);
        subtitle::register(&mut registry);
        tabular::register(&mut registry);
        svg::register(&mut registry);
        xml::register(&mut registry);
        registry
    }

    /// Registers `parser` for every (mime, ext) pair it announces via
    /// [`Parser::supports`]-style keys. The `keys` are explicit so the fast path stays a
    /// table lookup: `(mime, ext)` pairs, both matched case-insensitively.
    pub fn register(&mut self, keys: &[(&str, &str)], parser: impl Parser + 'static) -> &mut Self {
        let parser: Arc<dyn Parser> = Arc::new(parser);
        for (mime, ext) in keys {
            let key = (mime.to_ascii_lowercase(), ext.to_ascii_lowercase());
            self.by_key.insert(
                key,
                Entry {
                    parser: Arc::clone(&parser),
                },
            );
        }
        self.parsers.push(parser);
        self
    }

    /// Finds the parser for `mime` / extension `ext`: an exact (mime, ext) key wins;
    /// otherwise the parsers are asked in registration order. `None` means unsupported.
    pub fn find(&self, mime: &str, ext: &str) -> Option<Arc<dyn Parser>> {
        let key = (mime.to_ascii_lowercase(), ext.to_ascii_lowercase());
        if let Some(entry) = self.by_key.get(&key) {
            return Some(Arc::clone(&entry.parser));
        }
        self.parsers
            .iter()
            .find(|parser| parser.supports(mime, ext))
            .map(Arc::clone)
    }

    /// The extension of `name`, lowercased and without the leading dot. Names without an
    /// extension map to `""` so the (mime, ext) lookup always has a key.
    pub fn extension_of(name: &str) -> String {
        Path::new(name)
            .extension()
            .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    }

    /// Parses `bytes` from a file named `name` with detected mime type `mime`. Fails with
    /// [`ParseErrorKind::Unsupported`] when no parser claims the combination.
    pub fn parse(&self, bytes: &[u8], name: &str, mime: &str) -> Result<ParsedDocument> {
        let ext = Self::extension_of(name);
        let Some(parser) = self.find(mime, &ext) else {
            return Err(Error::Parse(ParseError::unsupported(name, mime, &ext)));
        };
        parser.parse(bytes, name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NeverParser;

    impl Parser for NeverParser {
        fn supports(&self, _mime: &str, _ext: &str) -> bool {
            false
        }
        fn parse(&self, _bytes: &[u8], name: &str) -> Result<ParsedDocument> {
            Err(Error::Parse(ParseError::malformed(name, "never claims")))
        }
    }

    /// A parser that claims everything via `supports`, tagged so tests can tell which
    /// registration the fallback scan picked.
    struct TaggedParser(&'static str);

    impl Parser for TaggedParser {
        fn supports(&self, _mime: &str, _ext: &str) -> bool {
            true
        }
        fn parse(&self, bytes: &[u8], _name: &str) -> Result<ParsedDocument> {
            Ok(ParsedDocument {
                text: format!("{}:{}", self.0, String::from_utf8_lossy(bytes)),
                images: Vec::new(),
                title: None,
                meta: serde_json::json!({}),
            })
        }
    }

    #[test]
    fn empty_registry_supports_nothing() {
        let registry = ParserRegistry::new();
        assert!(registry.find("text/plain", "txt").is_none());
        assert!(matches!(
            registry.parse(b"x", "a.txt", "text/plain"),
            Err(Error::Parse(ref e)) if e.kind == crate::error::ParseErrorKind::Unsupported
        ));
    }

    #[test]
    fn lookups_are_case_insensitive_and_extensionless_names_get_an_empty_key() {
        let mut registry = ParserRegistry::new();
        registry.register(&[("text/plain", "txt")], TxtParser);
        assert!(registry.find("TEXT/PLAIN", "TXT").is_some());
        assert_eq!(ParserRegistry::extension_of("README.MD"), "md");
        assert_eq!(ParserRegistry::extension_of("Makefile"), "");
        assert_eq!(ParserRegistry::extension_of("a.tar.gz"), "gz");
    }

    #[test]
    fn unregistered_combinations_fall_back_to_supports() {
        let mut registry = ParserRegistry::new();
        registry.register(&[("text/plain", "txt")], TxtParser);
        // No exact key for (text/plain, log), but TxtParser.supports claims the mime.
        assert!(registry.find("text/plain", "log").is_some());
        registry.register(&[("x/never", "x")], NeverParser);
        assert!(registry.find("text/plain", "log").is_some());
    }

    #[test]
    fn registration_order_breaks_fallback_ties() {
        let mut registry = ParserRegistry::new();
        // Two parsers whose `supports` both claim an unregistered combination: the first
        // registered wins the fallback scan.
        registry.register(&[("a/first", "first")], TaggedParser("first"));
        registry.register(&[("a/second", "second")], TaggedParser("second"));
        let parsed = registry
            .parse(b"x", "mystery.zzz", "application/x-unknown")
            .unwrap();
        assert_eq!(parsed.text, "first:x");
        // The exact key still beats an earlier registration.
        let parsed = registry.parse(b"x", "doc.second", "a/second").unwrap();
        assert_eq!(parsed.text, "second:x");
    }
}
