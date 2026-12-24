//! Files whose name says another format than their content.

mod common;

use common::office_fixtures::{xlsx, zip_of};
use hiddengems_core::contract::ParsedDocument;
use hiddengems_core::error::{Error, ParseError, ParseErrorKind, Result};
use hiddengems_core::parse::ParserRegistry;

const CONTENT_TYPES: (&str, &str) = ("[Content_Types].xml", "<Types/>");
const WORD: (&str, &str) = (
    "word/document.xml",
    r#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Word text</w:t></w:r></w:p></w:body></w:document>"#,
);
const ODF: &str = r#"<office:document-content xmlns:office="o" xmlns:text="t"><text:p>Open text</text:p></office:document-content>"#;

fn png() -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    let picture = image::RgbImage::new(2, 2);
    picture
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// The parsed file, and the type it was read as.
fn read(bytes: &[u8], name: &str) -> Result<(ParsedDocument, String)> {
    let mime = match name.rsplit('.').next().unwrap() {
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "png" => "image/png",
        "rtf" => "text/rtf",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        // The extension alone finds the parser.
        _ => "application/octet-stream",
    };
    ParserRegistry::with_defaults().parse_by_content(bytes, name, mime)
}

fn refused(bytes: &[u8], name: &str) -> ParseError {
    match read(bytes, name) {
        Err(Error::Parse(error)) => error,
        other => panic!("{name}: {other:?}"),
    }
}

#[test]
fn an_office_file_is_read_under_any_name() {
    let word = zip_of(&[CONTENT_TYPES, WORD]);
    for name in ["a.pdf", "a.txt", "a.xlsx", "a.zip", "a.docx"] {
        let (parsed, mime) = read(&word, name).unwrap();
        assert_eq!(parsed.text, "Word text", "{name}");
        assert!(
            mime.ends_with("wordprocessingml.document"),
            "{name}: {mime}"
        );
    }
    let (parsed, mime) = read(&xlsx(), "costs.csv").unwrap();
    assert!(parsed.text.contains("Database migration"));
    assert!(mime.ends_with("spreadsheetml.sheet"), "{mime}");

    let open = zip_of(&[
        ("mimetype", "application/vnd.oasis.opendocument.text"),
        ("content.xml", ODF),
    ]);
    assert_eq!(read(&open, "a.docx").unwrap().0.text, "Open text");
}

#[test]
fn other_formats_are_never_read_as_text() {
    let (parsed, mime) = read(br"{\rtf1 Rich text}", "a.txt").unwrap();
    assert_eq!(
        (parsed.text.trim(), &*mime),
        ("Rich text", "application/rtf")
    );
    let (parsed, mime) = read(&png(), "a.txt").unwrap();
    assert_eq!((parsed.images.len(), &*mime), (1, "image/png"));

    // Damaged, and named by its real name in the message.
    let error = refused(b"%PDF-1.7\nnothing more", "a.txt");
    assert_eq!(error.input, "a.txt", "{error:?}");
    // Word before 2007.
    let old = [b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1".as_slice(), &[b'x'; 500]].concat();
    for name in ["a.txt", "a.md", "a.docx"] {
        assert_eq!(refused(&old, name).kind, ParseErrorKind::Unsupported);
    }
}

#[test]
fn text_that_only_resembles_another_format_stays_text() {
    for text in [
        "A PDF begins with %PDF-1.7.",
        "BMW 320, serviced in May",
        "PK is short for primary key",
        "GIF or JPEG?",
        r"Write {\rtf1 to begin.",
    ] {
        let (parsed, mime) = read(text.as_bytes(), "a.txt").unwrap();
        assert_eq!((&*parsed.text, &*mime), (text, "text/plain"));
    }
}

#[test]
fn a_plain_archive_does_not_replace_a_damaged_office_file() {
    let plain = zip_of(&[("notes.txt", "Something")]);
    assert_eq!(refused(&plain, "a.docx").kind, ParseErrorKind::Unsupported);
    let (parsed, mime) = read(&plain, "a.txt").unwrap();
    assert!(parsed.text.contains("Something") && mime == "application/zip");
    // Folders called like the ones in an Office file are only folders.
    let folders = zip_of(&[("word/letter.txt", "Dear Ada"), ("xl/list.txt", "One")]);
    assert_eq!(read(&folders, "a.zip").unwrap().1, "application/zip");
}

#[test]
fn a_name_that_is_right_changes_nothing() {
    for (bytes, name, expected) in [
        (png().as_slice(), "a.png", "image/png"),
        (br"{\rtf1 Rich text}", "a.rtf", "text/rtf"),
        (b"a,b", "a.csv", "text/csv"),
    ] {
        assert_eq!(read(bytes, name).unwrap().1, expected);
    }
}
