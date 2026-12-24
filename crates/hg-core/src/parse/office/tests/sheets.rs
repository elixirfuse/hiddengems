//! xlsx/ods sheet extraction and bounding tests.
use super::*;
#[test]
fn ods_renders_sheet_blocks_with_tab_joined_rows() {
    let body = "<table:table table:name=\"Grail\">\
         <table:table-row><table:table-cell><text:p>Item</text:p></table:table-cell>\
         <table:table-cell><text:p>Cost</text:p></table:table-cell></table:table-row>\
         <table:table-row><table:table-cell><text:p>Swarovski</text:p></table:table-cell>\
         <table:table-cell table:number-columns-repeated=\"2\"><text:p>12</text:p></table:table-cell></table:table-row>\
         <table:table-row><table:table-cell/></table:table-row>\
         </table:table><table:table table:name=\"Empty\"/>";
    let bytes = zip_of(vec![("content.xml", xml(ODF_CONTENT, body))]);
    let parsed = OfficeParser::default().parse(&bytes, "budget.ods").unwrap();
    assert_eq!(
        parsed.text,
        "## Sheet \"Grail\"\nItem\tCost\nSwarovski\t12\t12\n\n## Sheet \"Empty\""
    );
    assert_eq!(parsed.meta["sheet_count"], 2);
    assert_eq!(parsed.meta["sheets"][0], "Grail");
}

#[test]
fn xlsx_reads_sheets_rows_and_title_through_calamine() {
    let bytes = xlsx_fixture(
        &[("Celsius", "22.5"), ("Boiling", "100")],
        Some("Temperatures"),
    );
    let parsed = OfficeParser::default()
        .parse(&bytes, "temperatures.xlsx")
        .unwrap();
    assert_eq!(parsed.title.as_deref(), Some("Temperatures"));
    assert_eq!(
        parsed.text,
        "## Sheet \"Numbers\"\nCelsius\t22.5\nBoiling\t100"
    );
    assert_eq!(parsed.meta["sheet_count"], 1);
    assert_eq!(parsed.meta["sheets"][0], "Numbers");
}
#[test]
fn xlsx_bounds_expansion_and_sparse_cells_before_materializing_ranges() {
    let parser = OfficeParser::with_limits(ZipLimits {
        max_entry_bytes: 1024,
        max_uncompressed_bytes: 4096,
        ..Default::default()
    });
    let row = r#"<row r="1"><c r="A1" t="s"><v>0</v></c></row>"#;
    let strings = "<sst><si><t>item</t></si></sst>";
    let normal = workbook(row, None, Some(strings));
    assert_eq!(
        parser.parse(&normal, "ok.xlsx").unwrap().text,
        "## Sheet \"Numbers\"\nitem"
    );
    let huge = format!("<sst><si><t>{}</t></si></sst>", "x".repeat(1024));
    let sparse = format!(r#"{row}<row r="999"><c r="B999"><v>3</v></c></row>"#);
    assert_eq!(
        parser
            .parse(&workbook(&sparse, None, Some(strings)), "sparse.xlsx")
            .unwrap()
            .text,
        "## Sheet \"Numbers\"\nitem\n\t3"
    );
    let far = format!(r#"{row}<row r="1048576"><c r="XFD1048576"><v>42</v></c></row>"#);
    let far_text = parser
        .parse(&workbook(&far, None, Some(strings)), "far.xlsx")
        .unwrap()
        .text;
    assert!(
        far_text.contains("item") && far_text.contains("42"),
        "{far_text:?}"
    );
    // Compact cells (< 20 bytes of XML each) stay under the byte cap while exceeding
    // `max_cells = max_uncompressed_bytes / size_of::<DataRef>()`.
    let cell_cap_parser = OfficeParser::with_limits(ZipLimits {
        max_entry_bytes: 64 * 1024,
        max_uncompressed_bytes: 24 * 1024,
        ..Default::default()
    });
    let cells: String = (0..1200).map(|_| "<c><v>1</v></c>").collect();
    let too_many_cells = format!(r#"<row r="1">{cells}</row>"#);
    let error = cell_cap_parser
        .parse(&workbook(&too_many_cells, None, None), "bounded.xlsx")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::TooLarge);
    assert!(error.to_string().contains("cell count"), "{error}");

    for (bytes, reason) in [
        (workbook(row, None, Some(&huge)), "entry cap"),
        (
            workbook(
                row,
                None,
                Some(&format!("<sst>{}</sst>", "<si/>".repeat(190))),
            ),
            "shared strings",
        ),
    ] {
        let error = parser.parse(&bytes, "bounded.xlsx").unwrap_err();
        assert_eq!(kind_of(&error), ParseErrorKind::TooLarge);
        assert!(error.to_string().contains(reason), "{error}");
    }
}
#[test]
fn ods_preserves_interior_blanks_and_self_closing_cells() {
    // Review finding 8: a row with A, blank, C rendered as two adjacent cells because
    // empty cells were dropped. Interior blanks stay placeholders (and trailing writer
    // padding never renders).
    let body = "<table:table table:name=\"Align\">\
         <table:table-row>\
         <table:table-cell><text:p>A</text:p></table:table-cell>\
         <table:table-cell><text:p> </text:p></table:table-cell>\
         <table:table-cell><text:p>C</text:p></table:table-cell>\
         </table:table-row>\
         <table:table-row>\
         <table:table-cell><text:p>Left</text:p></table:table-cell>\
         <table:table-cell/>\
         <table:table-cell table:number-columns-repeated=\"2\"><text:p>R</text:p></table:table-cell>\
         <table:table-cell table:number-columns-repeated=\"9\"/>\
         </table:table-row>\
         </table:table>";
    let bytes = zip_of(vec![("content.xml", xml(ODF_CONTENT, body))]);
    let parsed = OfficeParser::default().parse(&bytes, "align.ods").unwrap();
    assert_eq!(
        parsed.text, "## Sheet \"Align\"\nA\t\tC\nLeft\t\tR\tR",
        "interior blanks kept, trailing repeated blanks trimmed"
    );
}

#[test]
fn repeated_blank_cells_cannot_push_a_row_past_the_column_bound() {
    // Each blank cell used to be clamped on its own, so many of them grew one row
    // without limit (24 bytes per phantom column, from ~60 bytes of compressed xml).
    let blanks = "<table:table-cell table:number-columns-repeated=\"16384\"/>".repeat(20);
    let body = format!(
        "<table:table table:name=\"Wide\"><table:table-row>\
         <table:table-cell><text:p>first</text:p></table:table-cell>{blanks}\
         <table:table-cell><text:p>beyond</text:p></table:table-cell>\
         </table:table-row></table:table>"
    );
    let bytes = zip_of(vec![("content.xml", xml(ODF_CONTENT, &body))]);
    let parsed = OfficeParser::default().parse(&bytes, "wide.ods").unwrap();
    assert_eq!(parsed.text, "## Sheet \"Wide\"\nfirst");
}

#[test]
fn many_small_sheets_cannot_expand_past_the_document_cap() {
    // Every sheet stays under the per-sheet cap; together they exceed the document's.
    let sheet = "<table:table><table:table-row>\
         <table:table-cell table:number-columns-repeated=\"900\"><text:p>x</text:p>\
         </table:table-cell></table:table-row></table:table>";
    let bytes = zip_of(vec![("content.xml", xml(ODF_CONTENT, &sheet.repeat(8)))]);
    let parser = OfficeParser::with_limits(ZipLimits {
        max_entry_bytes: 4096,
        max_uncompressed_bytes: 8192,
        ..Default::default()
    });
    let error = parser.parse(&bytes, "many.ods").unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::TooLarge, "{error:?}");
}

#[test]
fn xlsx_dates_read_as_dates_not_as_day_numbers() {
    // Style 1 is a date, 2 a date with a time, 3 a duration, 4 a plain number.
    let styles = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts count="1"><numFmt numFmtId="164" formatCode="[h]:mm:ss"/></numFmts><cellXfs count="5"><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="22"/><xf numFmtId="164"/><xf numFmtId="2"/></cellXfs></styleSheet>"#;
    let cells = [
        (1, "46374"),
        (2, "46374.5416666667"),
        (1, "0.75"),
        (3, "1.0625"),
        (4, "46374"),
        (1, "-3"),
    ];
    let rows: String = (1..)
        .zip(cells)
        .map(|(row, (style, value))| {
            format!(r#"<row r="{row}"><c r="A{row}" s="{style}"><v>{value}</v></c></row>"#)
        })
        .collect();
    let bytes = with_entry(
        &workbook(&rows, None, None),
        "xl/_rels/workbook.xml.rels",
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
    );
    let bytes = with_entry(&bytes, "xl/styles.xml", styles);
    let parsed = OfficeParser::default().parse(&bytes, "plan.xlsx").unwrap();
    assert_eq!(
        parsed.text,
        "## Sheet \"Numbers\"\n2026-12-18\n2026-12-18 13:00\n18:00\n25:30:00\n46374\n-3"
    );
}

/// The package `bytes` with one part added or replaced.
fn with_entry(bytes: &[u8], path: &str, content: &str) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut entries: Vec<(String, String)> = Vec::new();
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut file, &mut text).unwrap();
        entries.push((file.name().unwrap().into_owned(), text));
    }
    entries.retain(|(name, _)| name != path);
    entries.push((path.to_owned(), content.to_owned()));
    let entries = entries
        .iter()
        .map(|(name, text)| (name.as_str(), text.clone()));
    zip_of(entries.collect())
}
