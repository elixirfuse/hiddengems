//! IDX-10 acceptance (parser half): a text PDF yields one segment per page in page
//! order, `is_visual_pdf_without_text` flags the scanned pages, the registry routes
//! `application/pdf` / `.pdf` to `PdfParser`, and encrypted / corrupt / foreign
//! payloads fail with `Parse::Unsupported` — never garbage, never a panic. Fixtures
//! are handcrafted in `common`; no binary PDFs are committed.

mod common;

use common::{mark_encrypted, text_pdf, text_pdf_with_banner};
use hiddengems_core::contract::Parser;
use hiddengems_core::error::ParseErrorKind;
use hiddengems_core::parse::{
    ParserRegistry, PdfParser, VISUAL_PAGE_MIN_CHARS, is_visual_pdf_without_text, visual_pages,
};
use hiddengems_core::{Error, Result};

const PAGE_ONE: &str = "Alpha page carries the budget review narrative in full detail here";
const PAGE_THREE: &str = "Gamma page closes the report with the deployment schedule for it";

#[test]
fn a_text_pdf_yields_one_segment_per_page_in_order() {
    let pdf = text_pdf(&[PAGE_ONE, PAGE_THREE]);
    let parsed = PdfParser.parse(&pdf, "report.pdf").unwrap();

    assert_eq!(parsed.meta["parser"], "pdf");
    assert_eq!(parsed.meta["pages"], 2);
    assert_eq!(parsed.meta["text_pages"], 2);
    assert_eq!(parsed.meta["visual_pages"], 0);
    assert_eq!(parsed.meta["visual"], false);

    // Both pages' text, page one before page two, page seams as blank lines.
    let one = parsed.text.find(PAGE_ONE).expect("page one segment");
    let three = parsed.text.find(PAGE_THREE).expect("page two segment");
    assert!(one < three, "page order preserved: {:?}", parsed.text);
    assert!(
        parsed.text.contains("detail here\n\nGamma page"),
        "segments joined with a blank line: {:?}",
        parsed.text
    );

    // The original bytes ride back once (for the payload hash and the page renderer).
    assert_eq!(parsed.images.len(), 1);
    assert_eq!(parsed.images[0].bytes, pdf);
    assert_eq!(parsed.images[0].mime.as_deref(), Some("application/pdf"));
    assert_eq!(parsed.title, None, "PDF documents are named by filename");
}

#[test]
fn visual_pages_are_flagged_and_excluded_from_the_text_document() {
    let pdf = text_pdf(&[PAGE_ONE, "", PAGE_THREE]);
    let parsed = PdfParser.parse(&pdf, "mixed.pdf").unwrap();

    assert_eq!(parsed.meta["pages"], 3);
    assert_eq!(parsed.meta["text_pages"], 2);
    assert_eq!(parsed.meta["visual_pages"], 1);
    assert_eq!(parsed.meta["visual"], false);
    assert_eq!(parsed.meta["visual_threshold_chars"], VISUAL_PAGE_MIN_CHARS);
    assert_eq!(parsed.meta["page_kinds"][0]["kind"], "text");
    assert_eq!(parsed.meta["page_kinds"][1]["kind"], "visual");
    assert_eq!(parsed.meta["page_kinds"][1]["page"], 2);
    assert_eq!(parsed.meta["page_kinds"][1]["chars"], 0);
    assert_eq!(visual_pages(&parsed.meta), vec![2]);

    // The visual page contributes nothing; the text pages keep their order and seam.
    assert!(!parsed.text.contains("\n\n\n"), "{:?}", parsed.text);
    let one = parsed.text.find(PAGE_ONE).unwrap();
    let three = parsed.text.find(PAGE_THREE).unwrap();
    assert!(one < three);
}

#[test]
fn a_scanned_pdf_routes_every_page_to_the_visual_contract() {
    let pdf = text_pdf(&["", "   "]);
    let parsed = PdfParser.parse(&pdf, "scan.pdf").unwrap();

    assert_eq!(parsed.text, "", "no text pages -> empty text document");
    assert_eq!(parsed.meta["pages"], 2);
    assert_eq!(parsed.meta["text_pages"], 0);
    assert_eq!(parsed.meta["visual"], true, "whole-document visual flag");
    assert_eq!(visual_pages(&parsed.meta), vec![1, 2]);

    // Page furniture alone stays below the threshold, see `VISUAL_PAGE_MIN_CHARS`.
    assert!(is_visual_pdf_without_text("Page 3 of 10"));
    assert!(is_visual_pdf_without_text("Figure 4"));
    assert!(!is_visual_pdf_without_text(PAGE_ONE));
}

#[test]
fn identical_text_with_different_bytes_both_parse_to_the_same_segments() {
    let plain = text_pdf(&[PAGE_ONE]);
    let bannered = text_pdf_with_banner(&[PAGE_ONE], "layout v2");
    assert_ne!(plain, bannered, "the payloads differ byte-wise");
    let a = PdfParser.parse(&plain, "a.pdf").unwrap();
    let b = PdfParser.parse(&bannered, "b.pdf").unwrap();
    assert_eq!(
        a.text, b.text,
        "a stream comment is invisible to the text layer"
    );
    assert_eq!(a.meta["page_kinds"], b.meta["page_kinds"]);
}

#[test]
fn encrypted_pdfs_are_refused_as_unsupported() {
    let pdf = mark_encrypted(&text_pdf(&[PAGE_ONE]));
    let error = PdfParser.parse(&pdf, "locked.pdf").unwrap_err();
    assert!(
        matches!(&error, Error::Parse(e) if e.kind == ParseErrorKind::Unsupported),
        "{error:?}"
    );
    assert!(error.to_string().contains("encrypted"), "{error}");
}

#[test]
fn corrupt_and_truncated_pdfs_are_refused_as_unsupported() {
    let pdf = text_pdf(&[PAGE_ONE]);
    let mut broken_xref = pdf.clone();
    let xref_at = broken_xref
        .windows(6)
        .position(|window| window == b"xref\n0")
        .expect("handcrafted xref");
    broken_xref[xref_at] ^= 0x20;
    for (name, bytes) in [
        ("truncated.pdf", pdf[..pdf.len() / 3].to_vec()),
        ("broken-xref.pdf", broken_xref),
        ("empty.pdf", Vec::new()),
    ] {
        let error = PdfParser.parse(&bytes, name).unwrap_err();
        assert!(
            matches!(&error, Error::Parse(e) if e.kind == ParseErrorKind::Unsupported),
            "{name}: {error:?}"
        );
        assert!(error.to_string().contains(name), "{error}");
    }
}

#[test]
fn foreign_payloads_are_refused_by_the_registry_and_the_parser() {
    let registry = ParserRegistry::with_defaults();
    // A png renamed .pdf routes to PdfParser (exact registry key), which sniffs magic.
    let error = registry
        .parse(
            b"\x89PNG\r\n\x1a\n not really",
            "photo.pdf",
            "application/pdf",
        )
        .unwrap_err();
    assert!(
        matches!(&error, Error::Parse(e) if e.kind == ParseErrorKind::Unsupported),
        "{error:?}"
    );
    assert!(error.to_string().contains("photo.pdf"), "{error}");
    assert!(error.to_string().contains("%PDF-"), "{error}");

    // The magic appearing after the 1024-byte window is also refused.
    let mut late = vec![0u8; 1100];
    late.extend_from_slice(b"%PDF-1.4\n");
    let error = PdfParser.parse(&late, "late.pdf").unwrap_err();
    assert!(matches!(&error, Error::Parse(e) if e.kind == ParseErrorKind::Unsupported));
}

#[test]
fn the_registry_routes_pdf_to_the_pdf_parser_only_in_the_ingest_registry() -> Result<()> {
    // The text defaults stay text-only (IDX-2 surface); `hgem ingest` uses `with_defaults`.
    assert!(
        ParserRegistry::with_text_defaults()
            .find("application/pdf", "pdf")
            .is_none()
    );

    let registry = ParserRegistry::with_defaults();
    for (mime, ext) in [("application/pdf", "pdf"), ("application/pdf", "")] {
        assert!(
            registry.find(mime, ext).is_some(),
            "no parser for ({mime}, {ext})"
        );
    }
    // Extension routing survives a mislabeled mime (mime_guess can disagree).
    let pdf = text_pdf(&[PAGE_ONE]);
    let parsed = registry.parse(&pdf, "report.pdf", "application/octet-stream")?;
    assert_eq!(parsed.meta["parser"], "pdf");
    // And the routed parser is the real PdfParser (same classification contract).
    assert_eq!(visual_pages(&parsed.meta), Vec::<usize>::new());
    Ok(())
}
