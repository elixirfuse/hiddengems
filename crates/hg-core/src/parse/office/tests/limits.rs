//! Malformed-input, expansion-cap and DTD-refusal tests (SafeZip contract).
use super::*;
#[test]
fn foreign_and_malformed_payloads_fail_with_parse_errors() {
    let docx = zip_of(vec![(
        "word/document.xml",
        xml(DOCX_DOC, &docx_paragraph("Hello")),
    )]);
    // Plain bytes under a docx name: no PK magic -> Unsupported (never garbage text).
    let error = OfficeParser::default()
        .parse(b"just some plain text bytes", "notes.docx")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Unsupported);
    // A zip without the mandatory part: Unsupported.
    let error = OfficeParser::default()
        .parse(
            &zip_of(vec![("mimetype", "application/epub+zip".to_owned())]),
            "fake.docx",
        )
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Unsupported);
    // Corrupt package XML (unclosed tags): Malformed.
    let truncated = zip_of(vec![(
        "word/document.xml",
        "<w:document><w:body><w:p><w:r><w:t>never closed".to_owned(),
    )]);
    let error = OfficeParser::default()
        .parse(&truncated, "broken.docx")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
    // pptx without slides: Malformed.
    let error = OfficeParser::default()
        .parse(
            &zip_of(vec![("docProps/core.xml", String::new())]),
            "empty.pptx",
        )
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
    // odp without draw:page.
    let odp = zip_of(vec![(
        "content.xml",
        xml(ODF_CONTENT, "<text:p>no slides</text:p>"),
    )]);
    let error = OfficeParser::default().parse(&odp, "deck.odp").unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
    assert!(
        error
            .to_string()
            .contains("This presentation has no slides."),
        "{error}"
    );
    // xlsx whose zip holds no spreadsheet parts.
    let error = OfficeParser::default()
        .parse(
            &zip_of(vec![("readme.txt", "not a spreadsheet".to_owned())]),
            "junk.xlsx",
        )
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
    assert!(
        error.to_string().contains("This workbook is damaged:"),
        "{error}"
    );
    // Corrupted compressed payload (the zip crate recovers entries from local headers
    // when the directory is gone, so truncation alone is survivable — the decompression
    // failure is what must refuse): Malformed from the bounded wrapper.
    let mut corrupt = docx.clone();
    for byte in &mut corrupt[56..72] {
        *byte ^= 0xFF;
    }
    let error = OfficeParser::default()
        .parse(&corrupt, "half.docx")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
}
#[test]
fn per_sheet_caps_bind_before_rendering_bloats_memory() {
    // The expansion happens through number-columns-repeated: the XML stays under the
    // entry cap while the rendered row (16 repeats of a 300-char cell) bursts it.
    let payload = "p".repeat(300);
    let body = format!(
        "<table:table table:name=\"Big\"><table:table-row>\
         <table:table-cell table:number-columns-repeated=\"16\"><text:p>{payload}</text:p>\
         </table:table-cell></table:table-row></table:table>"
    );
    let bytes = zip_of(vec![("content.xml", xml(ODF_CONTENT, &body))]);
    let parser = OfficeParser::with_limits(ZipLimits {
        max_entry_bytes: 2048,
        ..ZipLimits::default()
    });
    let error = parser.parse(&bytes, "huge.ods").unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::TooLarge);
    assert!(
        error
            .to_string()
            .contains("The text of this spreadsheet is over the limit"),
        "{error}"
    );
}

#[test]
fn custom_dtd_entities_are_refused_not_expanded() {
    let bytes = zip_of(vec![(
        "word/document.xml",
        xml(DOCX_DOC, &docx_paragraph("&laugh1; and &a;")),
    )]);
    let error = OfficeParser::default()
        .parse(&bytes, "bomb.docx")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
    assert!(error.to_string().contains("never expanded"), "{error}");
}
#[test]
fn a_hostile_repeat_count_refuses_before_any_cloning() {
    // Review finding 8: repeats were silently capped at 16. A hostile
    // number-columns-repeated with content now refuses through the pre-clone byte
    // projection instead of materializing (or silently clamping).
    let body = "<table:table table:name=\"Boom\"><table:table-row>\
         <table:table-cell table:number-columns-repeated=\"4000000000\"><text:p>x</text:p>\
         </table:table-cell></table:table-row></table:table>"
        .to_owned();
    let bytes = zip_of(vec![("content.xml", xml(ODF_CONTENT, &body))]);
    let error = OfficeParser::default()
        .parse(&bytes, "boom.ods")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::TooLarge, "{error:?}");
    assert!(
        error
            .to_string()
            .contains("The text of this spreadsheet is over the limit"),
        "{error}"
    );
}

#[test]
fn xlsx_text_survives_more_pictures_than_the_budget() {
    let book = xlsx_fixture(&[("Rent", "1200")], Some("Costs"));
    let mut writer = ZipWriter::new_append(std::io::Cursor::new(book)).unwrap();
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut photo = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(64, 64)
        .write_to(&mut photo, image::ImageFormat::Png)
        .unwrap();
    let mut photo = photo.into_inner();
    // Bytes after the end of a PNG are ignored.
    photo.resize(100 * 1024, 0);
    for n in 0..4 {
        writer
            .start_file(format!("xl/media/image{n}.png"), stored)
            .unwrap();
        writer.write_all(&photo).unwrap();
    }
    let bytes = writer.finish().unwrap().into_inner();
    let parser = OfficeParser::with_limits(ZipLimits {
        // Two pictures fit, and then less than the text needs.
        max_uncompressed_bytes: 201 * 1024,
        ..ZipLimits::default()
    });
    let parsed = parser.parse(&bytes, "photos.xlsx").unwrap();
    assert_eq!(parsed.text, "## Sheet \"Numbers\"\nRent\t1200");
    assert_eq!(parsed.title.as_deref(), Some("Costs"));
    assert_eq!(parsed.images.len(), 1, "what the text leaves room for");
}
