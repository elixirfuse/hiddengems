use super::*;

use std::io::Write as _;

use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::error::{Error, ParseErrorKind};
use crate::parse::zip_safe::ZipLimits;

fn kind_of(error: &Error) -> ParseErrorKind {
    match error {
        Error::Parse(parse) => parse.kind,
        other => panic!("expected a parse error, got {other:?}"),
    }
}

fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut writer = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for (name, content) in entries {
        writer.start_file(name, options).unwrap();
        writer.write_all(content.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

const CONTAINER_XML: &str = r#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;

/// A real-shaped OPF: metadata, manifest (incl. an entry the spine never references
/// and one the spine references that is MISSING from the archive), spine in reading
/// order that differs from the manifest order.
const OPF_XML: &str = r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Mars &amp; Back</dc:title>
    <dc:creator>A. Writer</dc:creator>
  </metadata>
  <manifest>
    <item id="ch2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="ghost" href="Text/missing.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
    <itemref idref="ghost"/>
  </spine>
</package>"#;

const CHAPTER_ONE: &str = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>One</title></head>
<body><h1>Liftoff</h1><p>The rocket cleared the &lt;tower&gt;.</p></body></html>"#;
const CHAPTER_TWO: &str =
    r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Orbit &amp; back.</p></body></html>"#;

fn epub_fixture() -> Vec<u8> {
    zip_of(&[
        ("mimetype", "application/epub+zip"),
        ("META-INF/container.xml", CONTAINER_XML),
        ("OEBPS/content.opf", OPF_XML),
        ("OEBPS/Text/ch1.xhtml", CHAPTER_ONE),
        ("OEBPS/Text/ch2.xhtml", CHAPTER_TWO),
    ])
}

#[test]
fn epub_walks_the_spine_with_titles_and_skips_dangling_refs() {
    let parsed = EpubParser::default()
        .parse(&epub_fixture(), "book.epub")
        .unwrap();
    assert_eq!(parsed.title.as_deref(), Some("Mars & Back"));
    assert_eq!(parsed.meta["parser"], "epub");
    assert_eq!(parsed.meta["creator"], "A. Writer");
    assert_eq!(parsed.meta["chapters"], 2);
    assert_eq!(parsed.meta["spine"], 3);
    // Spine order (ch1 then ch2), not manifest order; the dangling ref is skipped.
    assert_eq!(
        parsed.text,
        "Liftoff\n\nThe rocket cleared the <tower>.\n\nOrbit & back."
    );
}

#[test]
fn epub_malformed_and_foreign_payloads_fail_with_parse_errors() {
    // No container entry: Unsupported (a zip that is not an epub).
    let error = EpubParser::default()
        .parse(&zip_of(&[("readme.txt", "hi")]), "fake.epub")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Unsupported);
    // Plain bytes: no PK magic, so the zip open itself fails -> Malformed.
    let error = EpubParser::default()
        .parse(b"just some text", "plain.epub")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
    // Container without a rootfile: Malformed.
    let no_root = zip_of(&[(
        "META-INF/container.xml",
        "<container><rootfiles/></container>",
    )]);
    let error = EpubParser::default()
        .parse(&no_root, "nopoint.epub")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
    // OPF names nothing on the spine: Malformed.
    let empty_spine = zip_of(&[
        ("META-INF/container.xml", CONTAINER_XML),
        (
            "OEBPS/content.opf",
            r#"<package xmlns="http://www.idpf.org/2007/opf"><manifest/><spine/></package>"#,
        ),
    ]);
    let error = EpubParser::default()
        .parse(&empty_spine, "empty.epub")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
    // Zip bomb chapter through the parser path: the bounded wrapper refuses it.
    let mut writer = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file("META-INF/container.xml", SimpleFileOptions::default())
        .unwrap();
    writer.write_all(CONTAINER_XML.as_bytes()).unwrap();
    writer
        .start_file("OEBPS/content.opf", SimpleFileOptions::default())
        .unwrap();
    writer.write_all(OPF_XML.as_bytes()).unwrap();
    writer
        .start_file("OEBPS/Text/ch1.xhtml", SimpleFileOptions::default())
        .unwrap();
    writer.write_all(&vec![b'x'; 400_000]).unwrap();
    let bomb = writer.finish().unwrap().into_inner();
    let parser = EpubParser::with_limits(ZipLimits {
        max_entry_bytes: 512 * 1024,
        max_uncompressed_bytes: 1024 * 1024,
        ..ZipLimits::default()
    });
    let error = parser.parse(&bomb, "bomb.epub").unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::TooLarge);
    assert!(error.to_string().contains("ratio"), "{error}");
}

#[test]
fn rtf_strips_control_words_and_decodes_escapes() {
    // One line on purpose: the walker only emits newlines for \par / \line.
    let rtf = r"{\rtf1\ansi\deff0{\fonttbl{\f0 Helvetica;}}{\colortbl;\red0\green0\blue255;}{\info{\title Ignored}{\author Nobody}}{\*\unknown Destination group dropped}\pard\ql Ledger \b bold \b0 text\'2D dash\tab tabbed\par Second \u8212? line\'e9\line third}";
    let parsed = RtfParser.parse(rtf.as_bytes(), "doc.rtf").unwrap();
    assert_eq!(parsed.meta["parser"], "rtf");
    assert!(!parsed.text.contains("Helvetica"), "{}", parsed.text);
    assert!(!parsed.text.contains("red0"), "{}", parsed.text);
    assert!(!parsed.text.contains("Ignored"), "{}", parsed.text);
    assert!(
        !parsed.text.contains("Destination group"),
        "{}",
        parsed.text
    );
    // \'2D is '-', \t a tab, \'e9 cp1252 for 'é', \u8212? an em dash (the ANSI
    // fallback '?' swallowed), \par and \line newlines.
    assert_eq!(
        parsed.text, "Ledger bold text- dash\ttabbed\nSecond — lineé\nthird",
        "{}",
        parsed.text
    );
    assert_eq!(parsed.title, None);
}

#[test]
fn rtf_malformed_and_foreign_payloads_fail_with_parse_errors() {
    // Not RTF at all (no `{\rtf` signature).
    let error = RtfParser
        .parse(b"{\\plainly not rtf", "fake.rtf")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Unsupported);
    let error = RtfParser.parse(b"just words", "plain.rtf").unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Unsupported);
    // `\'` escape with non-hex digits: Malformed.
    let bad_hex: &[u8] = b"{\\rtf1 \\'zz}";
    let error = RtfParser.parse(bad_hex, "hex.rtf").unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
    // `\u` without a numeric parameter: Malformed.
    let bad_u: &[u8] = b"{\\rtf1 \\u? x}";
    let error = RtfParser.parse(bad_u, "uni.rtf").unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
}

#[test]
fn claims_epub_and_rtf_by_mime_or_extension() {
    assert!(EpubParser::default().supports("application/epub+zip", "epub"));
    assert!(EpubParser::default().supports("application/octet-stream", "EPUB"));
    assert!(!EpubParser::default().supports("application/x-mobipocket-ebook", "mobi"));
    assert!(RtfParser.supports("application/rtf", "rtf"));
    assert!(RtfParser.supports("text/rtf", "RTF"));
    assert!(RtfParser.supports("application/octet-stream", "rtf"));
    assert!(!RtfParser.supports("text/plain", "txt"));

    let mut registry = crate::parse::ParserRegistry::new();
    register(&mut registry);
    for (mime, ext) in KEYS {
        assert!(
            registry.find(mime, ext).is_some(),
            "no parser for ({mime}, {ext})"
        );
    }
}
