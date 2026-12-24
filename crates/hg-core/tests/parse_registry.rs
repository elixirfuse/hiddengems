//! IDX-2 acceptance: fixture round-trips through the parser registry, `.md` heading
//! structure preserved in `meta`, and unknown binary formats fail with `Unsupported`
//! instead of producing garbage.

use hiddengems_core::contract::Parser;
use hiddengems_core::error::ParseErrorKind;
use hiddengems_core::parse::{Heading, MarkdownParser, ParserRegistry};
use hiddengems_core::{Error, Result};

fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"))
}

/// A tiny 3x2 RGB png generated in-process (IDX-9 keeps no binary fixtures in the repo).
fn png_fixture() -> Vec<u8> {
    use std::io::Cursor;
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(3, 2)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

#[test]
fn the_text_default_registry_knows_txt_md_html() {
    let registry = ParserRegistry::with_text_defaults();
    for (mime, ext) in [
        ("text/plain", "txt"),
        ("text/markdown", "md"),
        ("text/html", "html"),
    ] {
        assert!(
            registry.find(mime, ext).is_some(),
            "no parser for ({mime}, {ext})"
        );
    }
    // The text defaults stay text-only: images (IDX-9) and PDF (IDX-10) join in
    // `with_defaults`, the `hgem ingest` surface.
    assert!(registry.find("application/pdf", "pdf").is_none());
}

#[test]
fn txt_fixture_round_trips_verbatim() -> Result<()> {
    let bytes = fixture("sample.txt");
    let registry = ParserRegistry::with_text_defaults();
    let parsed = registry.parse(&bytes, "sample.txt", "text/plain")?;
    let text = String::from_utf8(bytes)
        .map_err(|e| hiddengems_core::Error::config("fixture", e.to_string()))?;
    assert_eq!(parsed.text, text);
    assert!(parsed.images.is_empty());
    assert_eq!(parsed.title, None);
    assert!(parsed.text.contains("watchdog reset"));
    Ok(())
}

#[test]
fn md_fixture_preserves_headings_in_meta_and_strips_fences() -> Result<()> {
    let bytes = fixture("sample.md");
    let registry = ParserRegistry::with_text_defaults();
    let parsed = registry.parse(&bytes, "sample.md", "text/markdown")?;

    // Heading structure: ordered {level, text} entries.
    assert_eq!(parsed.title.as_deref(), Some("Field Notes"));
    let headings = parsed.meta["headings"].as_array().expect("headings array");
    let levels: Vec<u64> = headings
        .iter()
        .map(|h| h["level"].as_u64().expect("level"))
        .collect();
    let texts: Vec<&str> = headings
        .iter()
        .map(|h| h["text"].as_str().expect("text"))
        .collect();
    assert_eq!(levels, [1, 2, 2]);
    assert_eq!(texts, ["Field Notes", "Calibration", "Deployment"]);

    // The body keeps headings as lines; the fence markers are gone, the code stays.
    assert!(parsed.text.contains("# Field Notes"));
    assert!(parsed.text.contains("## Calibration"));
    assert!(parsed.text.contains("fn calibrate() {}"));
    // Fence content stays as plain text; only the marker lines disappear.
    assert!(parsed.text.contains("not a heading inside"));
    assert!(!parsed.text.contains("```"), "{}", parsed.text);
    Ok(())
}

#[test]
fn html_fixture_yields_entities_decoded_and_script_style_dropped() -> Result<()> {
    let bytes = fixture("sample.html");
    let registry = ParserRegistry::with_text_defaults();
    let parsed = registry.parse(&bytes, "sample.html", "text/html")?;

    assert_eq!(parsed.title.as_deref(), Some("Field Notes & Reports"));
    let text = &parsed.text;
    assert!(
        text.contains("First paragraph with an entity: R&D <phase 2>."),
        "{text}"
    );
    assert!(text.contains("Second block\nwith a line break"), "{text}");
    assert!(text.contains("trailing inline text"));
    assert!(!text.contains("font-family"), "{text}");
    assert!(!text.contains("window.track"), "{text}");
    Ok(())
}

#[test]
fn the_registry_routes_by_extension_too() -> Result<()> {
    let bytes = fixture("sample.md");
    let registry = ParserRegistry::with_text_defaults();
    // mime_guess can mislabel; the extension must still route to markdown.
    let parsed = registry.parse(&bytes, "sample.md", "application/octet-stream")?;
    assert!(parsed.meta["headings"].as_array().is_some());
    Ok(())
}

#[test]
fn unknown_binary_formats_are_rejected_as_unsupported() {
    let registry = ParserRegistry::with_defaults();
    // No parser claims this (text bytes with no meaningful signature or extension).
    let err = registry
        .parse(
            b"\x00\x01\x02\x03 binary junk",
            "scan.dat",
            "application/octet-stream",
        )
        .unwrap_err();
    assert!(
        matches!(&err, Error::Parse(e) if e.kind == ParseErrorKind::Unsupported),
        "{err:?}"
    );
    assert!(err.to_string().contains("scan.dat"), "{err}");

    // No mime at all and no extension: still refused, never silently parsed as text.
    let err = registry
        .parse(&[0x00, 0x01, 0x02], "blob", "application/octet-stream")
        .unwrap_err();
    assert!(matches!(&err, Error::Parse(e) if e.kind == ParseErrorKind::Unsupported));
}

#[test]
fn a_corrupt_pdf_routes_to_the_pdf_parser_and_still_fails_loudly() {
    // Since IDX-10 the registry claims pdf; a malformed payload now fails *inside*
    // PdfParser (its refusals are `Unsupported` too) instead of "no parser".
    let registry = ParserRegistry::with_defaults();
    let err = registry
        .parse(b"%PDF-1.7\n%binary marker\n", "scan.pdf", "application/pdf")
        .unwrap_err();
    assert!(
        matches!(&err, Error::Parse(e) if e.kind == ParseErrorKind::Unsupported),
        "{err:?}"
    );
    assert!(err.to_string().contains("scan.pdf"), "{err}");
}

#[test]
fn image_extensions_route_to_the_image_parser_only_in_the_ingest_registry() -> Result<()> {
    // The text defaults stay text-only; `hgem ingest` uses `with_defaults` (IDX-9).
    assert!(
        ParserRegistry::with_text_defaults()
            .find("image/png", "png")
            .is_none()
    );

    let registry = ParserRegistry::with_defaults();
    for (mime, ext) in [
        ("image/png", "png"),
        ("image/jpeg", "jpg"),
        ("image/jpeg", "jpeg"),
        ("image/gif", "gif"),
        ("image/webp", "webp"),
    ] {
        assert!(
            registry.find(mime, ext).is_some(),
            "no parser for ({mime}, {ext})"
        );
    }
    // mime_guess can mislabel; the extension must still route to the image parser.
    let bytes = png_fixture();
    let parsed = registry.parse(&bytes, "beach_trip.png", "application/octet-stream")?;
    assert_eq!(parsed.images.len(), 1);
    assert_eq!(parsed.text, "beach trip");
    assert_eq!(parsed.meta["parser"], "image");
    Ok(())
}

#[test]
fn a_corrupt_image_is_an_unsupported_payload_not_a_crash() -> Result<()> {
    let registry = ParserRegistry::with_defaults();
    // Valid magic, truncated body: the header read fails loudly (IDX-9).
    let bytes: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00];
    let err = registry
        .parse(bytes, "broken.png", "image/png")
        .unwrap_err();
    assert!(
        matches!(&err, Error::Parse(e) if e.kind == ParseErrorKind::Unsupported),
        "{err:?}"
    );
    assert!(err.to_string().contains("broken.png"), "{err}");
    Ok(())
}

#[test]
fn malformed_markdown_is_still_extracted_per_line_rules() -> Result<()> {
    // Markdown is a tolerant format: unparsable constructs pass through as text.
    let registry = ParserRegistry::with_text_defaults();
    let parsed = registry.parse(
        b"\xff\xfe binary noise\n# Heading\n",
        "odd.md",
        "text/markdown",
    )?;
    assert_eq!(parsed.title.as_deref(), Some("Heading"));
    assert!(parsed.text.contains("binary noise"));
    Ok(())
}

#[test]
fn markdown_parser_reports_headings_via_its_public_type() -> Result<()> {
    let parsed = MarkdownParser.parse(b"# One\n\ntext\n", "a.md")?;
    let heading = Heading {
        level: 1,
        text: "One".into(),
    };
    assert!(parsed.text.contains("# One"));
    let headings: Vec<Heading> =
        serde_json::from_value(parsed.meta["headings"].clone()).map_err(|e| {
            hiddengems_core::Error::Config {
                key: "test".into(),
                message: e.to_string(),
            }
        })?;
    assert_eq!(headings, vec![heading]);
    Ok(())
}
