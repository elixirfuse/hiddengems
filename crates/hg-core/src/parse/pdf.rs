//! PDF text parser (IDX-10): one text segment per page, in page order, extracted with
//! `pdf-extract`'s per-page API (pure Rust; the render path is IDX-11's job). Each page is
//! judged on its own, because a document can mix typed and scanned pages:
//!
//! * text pages join into [`ParsedDocument`] `text` (blank line between pages, so the
//!   chunkers see page seams as paragraph boundaries) and chunk like any document;
//! * pages that fail [`is_visual_pdf_without_text`] are flagged in `meta.page_kinds`
//!   and excluded from `text`; [`visual_pages`] is the routing contract
//!   `parse/pdf_visual.rs` (IDX-11) consumes — it will render exactly those pages and
//!   embed them as image chunks (nothing renders here yet, per the IDX-10 scope).
//!
//! The original bytes ride back as the document's single [`ImageAsset`] (mime
//! `application/pdf`) for rendering, and for the payload hash, so two PDFs with identical
//! extracted text never hash-skip each other (invariant 7). The store does not keep them.
//!
//! Corrupt and non-PDF payloads, and PDFs that need a password, fail with
//! [`ParseErrorKind::Unsupported`] — never garbage and never a panic. An encrypted PDF that
//! opens without a password is read: it only restricts printing or copying. Reference cycles and unbounded nesting refuse before
//! `pdf-extract` walks them ([`super::pdf_guard`]).

use crate::contract::{ImageAsset, ParsedDocument, Parser};
use crate::error::Result;

use super::pdf_guard::{read_pages, rejected};

/// The (mime, ext) keys [`PdfParser`] registers with the [`super::ParserRegistry`].
pub const KEYS: [(&str, &str); 1] = [("application/pdf", "pdf")];

/// A page whose whitespace-stripped text is shorter than this many characters routes to the
/// visual path. 32 is above incidental page furniture (page numbers, running headers,
/// timestamps, all <= ~16 stripped chars) but well below one short sentence, so a page with
/// any real prose stays on the text path. Recorded in `meta.visual_threshold_chars`.
pub const VISUAL_PAGE_MIN_CHARS: usize = 32;

/// How [`is_visual_pdf_without_text`] classified a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfPageKind {
    /// Real text layer: chunks normally through the text path.
    Text,
    /// Text-less (or furniture-only): routes to the IDX-11 render path.
    Visual,
}

impl PdfPageKind {
    /// The `meta.page_kinds[].kind` spelling (stable for IDX-11's consumption).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Visual => "visual",
        }
    }
}

/// One page's classification, in document order — the per-page segment record IDX-11
/// consumes from `meta.page_kinds`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PdfPage {
    /// 1-based page number.
    pub number: usize,
    pub kind: PdfPageKind,
    /// The non-whitespace character count the heuristic judged.
    pub chars: usize,
}

/// A page is visual when its
/// text layer holds fewer than [`VISUAL_PAGE_MIN_CHARS`] non-whitespace characters —
/// typical of scanned or diagram-only pages, whose meaningful content is pixels.
pub fn is_visual_pdf_without_text(text: &str) -> bool {
    stripped_len(text) < VISUAL_PAGE_MIN_CHARS
}

fn stripped_len(text: &str) -> usize {
    text.chars().filter(|char| !char.is_whitespace()).count()
}

/// Classifies `pages` (the extractor's per-page texts) in document order.
pub fn classify_pages(pages: &[String]) -> Vec<PdfPage> {
    pages
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let chars = stripped_len(text);
            PdfPage {
                number: index + 1,
                kind: if chars < VISUAL_PAGE_MIN_CHARS {
                    PdfPageKind::Visual
                } else {
                    PdfPageKind::Text
                },
                chars,
            }
        })
        .collect()
}

/// The visual pages recorded in a `PdfParser` `meta` object: the routing contract
/// IDX-11 (`parse/pdf_visual.rs`) plugs into — render + embed exactly these pages.
/// Returns page numbers, 1-based, in document order.
pub fn visual_pages(meta: &serde_json::Value) -> Vec<usize> {
    meta.get("page_kinds")
        .and_then(serde_json::Value::as_array)
        .map(|pages| {
            pages
                .iter()
                .filter(|page| {
                    page.get("kind").and_then(serde_json::Value::as_str) == Some("visual")
                })
                .filter_map(|page| page.get("page").and_then(serde_json::Value::as_u64))
                .map(|number| number as usize)
                .collect()
        })
        .unwrap_or_default()
}

/// Claims `application/pdf` / `.pdf`.
#[derive(Debug, Default)]
pub struct PdfParser;

impl Parser for PdfParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        mime.eq_ignore_ascii_case("application/pdf") || ext.eq_ignore_ascii_case("pdf")
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        sniff(bytes, name)?;
        let (pages, pictures) = read_pages(bytes, name)?;
        let classified = classify_pages(&pages);
        let text_pages = classified
            .iter()
            .filter(|page| page.kind == PdfPageKind::Text)
            .count();
        let visual = classified.len() - text_pages;
        let image_pages: Vec<usize> = classified
            .iter()
            .zip(&pictures)
            .filter_map(|(page, has_pic)| has_pic.then_some(page.number))
            .collect();
        let pictures = classified
            .iter()
            .zip(pictures)
            .filter(|(page, picture)| page.kind == PdfPageKind::Visual && *picture)
            .count();

        let text = classified
            .iter()
            .zip(&pages)
            .filter(|(page, _)| page.kind == PdfPageKind::Text)
            .map(|(_, text)| text.trim())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");

        Ok(ParsedDocument {
            text,
            // For rendering, and hashed with the text (invariant 7). Never stored.
            images: vec![ImageAsset {
                bytes: bytes.to_vec(),
                mime: Some("application/pdf".to_owned()),
            }],
            // /Title is left out on purpose: it is often a template's name or a temporary file's.
            // Documents go by their file name.
            title: None,
            meta: serde_json::json!({
                "parser": "pdf",
                "pages": pages.len(),
                "text_pages": text_pages,
                "visual_pages": visual,
                // Those of them that show a picture. The others are as good as blank.
                "picture_pages": pictures,
                // All 1-based pages containing at least one image (visual or mixed).
                "image_pages": image_pages,
                // Whole-document flag: every page failed the text heuristic, so the
                // document routes entirely to the IDX-11 render path.
                "visual": text_pages == 0,
                "visual_threshold_chars": VISUAL_PAGE_MIN_CHARS,
                "page_kinds": classified
                    .iter()
                    .map(|page| serde_json::json!({
                        "page": page.number,
                        "kind": page.kind.as_str(),
                        "chars": page.chars,
                    }))
                    .collect::<Vec<_>>(),
            }),
        })
    }
}

/// `%PDF-` within the first 1024 bytes (Adobe's readers tolerate that much leading
/// junk); anything else is refused as not-a-PDF.
const MAGIC: &[u8] = b"%PDF-";
/// How far into the input the [`MAGIC`] scan reaches.
const MAGIC_WINDOW: usize = 1024;

fn sniff(bytes: &[u8], name: &str) -> Result<()> {
    let window = bytes.len().min(MAGIC_WINDOW);
    if bytes[..window]
        .windows(MAGIC.len())
        .any(|window| window == MAGIC)
    {
        Ok(())
    } else {
        Err(rejected(
            name,
            "no `%PDF-` signature in the first 1024 bytes",
        ))
    }
}

/// Registers the parser under its (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&KEYS, PdfParser);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_heuristic_flags_short_pages_and_keeps_prose() {
        assert!(is_visual_pdf_without_text(""));
        assert!(is_visual_pdf_without_text("   \n\t  "));
        assert!(is_visual_pdf_without_text("Page 3 of 10"));
        assert!(is_visual_pdf_without_text("Figure 4"));
        // The boundary: 31 non-whitespace chars stays visual, 32 flips to text.
        let boundary_31 = format!("{} ", "w".repeat(31));
        assert_eq!(
            boundary_31
                .split_whitespace()
                .collect::<String>()
                .chars()
                .count(),
            31
        );
        assert!(is_visual_pdf_without_text(&boundary_31));
        let boundary_32 = format!("{boundary_31}w");
        assert_eq!(
            boundary_32
                .split_whitespace()
                .collect::<String>()
                .chars()
                .count(),
            32
        );
        assert!(!is_visual_pdf_without_text(&boundary_32));
    }

    #[test]
    fn classify_pages_numbers_pages_in_order() {
        let pages = [
            "an actual sentence with plenty of characters in it".to_owned(),
            "   ".to_owned(),
            "second page with a full sentence of real content here".to_owned(),
        ];
        let classified = classify_pages(&pages);
        assert_eq!(
            classified,
            vec![
                PdfPage {
                    number: 1,
                    kind: PdfPageKind::Text,
                    chars: 42
                },
                PdfPage {
                    number: 2,
                    kind: PdfPageKind::Visual,
                    chars: 0
                },
                PdfPage {
                    number: 3,
                    kind: PdfPageKind::Text,
                    chars: 44
                },
            ]
        );
    }

    #[test]
    fn visual_pages_reads_the_routing_contract_back_out_of_meta() {
        let meta = serde_json::json!({
            "page_kinds": [
                { "page": 1, "kind": "text", "chars": 120 },
                { "page": 2, "kind": "visual", "chars": 0 },
                { "page": 3, "kind": "visual", "chars": 9 },
            ]
        });
        assert_eq!(visual_pages(&meta), vec![2, 3]);
        // Foreign meta objects yield no visual pages, never a panic.
        assert!(visual_pages(&serde_json::json!({})).is_empty());
        assert!(visual_pages(&serde_json::json!(null)).is_empty());
        assert!(visual_pages(&serde_json::json!({ "page_kinds": "junk" })).is_empty());
    }

    #[test]
    fn claims_pdf_by_mime_or_extension_and_nothing_else() {
        assert!(PdfParser.supports("application/pdf", "pdf"));
        assert!(PdfParser.supports("APPLICATION/PDF", "PDF"));
        assert!(PdfParser.supports("application/octet-stream", "pdf"));
        assert!(PdfParser.supports("application/pdf", ""));
        assert!(!PdfParser.supports("image/png", "png"));
        assert!(!PdfParser.supports("text/plain", "txt"));
    }

    #[test]
    fn magic_sniffing_demands_the_signature_in_the_first_kilobyte() {
        sniff(b"%PDF-1.7 rest", "a.pdf").unwrap();
        // Leading junk is tolerated within the window (Adobe reader behavior).
        let junk = vec![0u8; 1000]
            .into_iter()
            .chain(b"%PDF-1.4\n".iter().copied())
            .collect::<Vec<_>>();
        sniff(&junk, "a.pdf").unwrap();
        // Beyond the window, or absent entirely: refused.
        let late = vec![0u8; 1100]
            .into_iter()
            .chain(b"%PDF-1.4\n".iter().copied())
            .collect::<Vec<_>>();
        assert!(sniff(&late, "a.pdf").is_err());
        assert!(sniff(b"not a pdf", "a.pdf").is_err());
        assert!(sniff(b"", "a.pdf").is_err());
        // A bare `%PDF-` at the very end still matches (windows need the full needle).
        assert!(sniff(b"xx%PDF-", "a.pdf").is_ok());
    }
}
