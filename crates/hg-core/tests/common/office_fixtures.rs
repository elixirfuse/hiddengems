//! In-repo fixture builders for the IDX-12 integration tests: minimal-but-real
//! office packages (docx/pptx/odt/ods/odp/xlsx) built with the `zip` writer at test
//! time — no binary fixtures are committed (the IDX-9 convention). They repeat the
//! module-level unit-test fixtures (which live inside `parse::office` and are private
//! to the lib's own test build).

#![allow(dead_code)]

use std::io::Write as _;

use zip::ZipWriter;
use zip::write::SimpleFileOptions;

/// A deflated zip of (name, content) entries.
pub fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut writer = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for (name, content) in entries {
        writer.start_file(name, options).unwrap();
        writer.write_all(content.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

const DOCX_DOC: &str = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{}</w:body></w:document>"#;
const PPTX_SLIDE: &str = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree>{}</p:spTree></p:cSld></p:sld>"#;
const ODF_CONTENT: &str = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0">{}</office:document-content>"#;
const CORE_TITLE: &str = r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{}</dc:title></cp:coreProperties>"#;

fn paragraph(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

fn run(text: &str) -> String {
    format!("<a:p><a:r><a:t>{text}</a:t></a:r></a:p>")
}

/// A two-paragraph docx with a core-properties title.
pub fn docx() -> Vec<u8> {
    let body = paragraph("The infrastructure spend lands in January")
        + &paragraph("The database migration is the largest single item");
    zip_of(&[
        ("word/document.xml", leak(xml(DOCX_DOC, &body))),
        ("docProps/core.xml", leak(xml(CORE_TITLE, "Budget Notes"))),
    ])
}

fn xml(template: &str, body: &str) -> String {
    template.replace("{}", body)
}

/// Two slides plus a title.
pub fn pptx() -> Vec<u8> {
    zip_of(&[
        (
            "ppt/slides/slide2.xml",
            leak(xml(PPTX_SLIDE, &run("Second slide covers staffing"))),
        ),
        (
            "ppt/slides/slide1.xml",
            leak(xml(PPTX_SLIDE, &run("First slide opens the review"))),
        ),
        ("docProps/core.xml", leak(xml(CORE_TITLE, "Deck"))),
    ])
}

/// Heading + paragraph ODT with an ODF meta title.
pub fn odt() -> Vec<u8> {
    let body = "<text:h>Plan</text:h><text:p>Ship the ingestion extras this week.</text:p>";
    let meta = r#"<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><office:meta><dc:title>Weekly Plan</dc:title></office:meta></office:document-meta>"#;
    zip_of(&[
        ("content.xml", leak(xml(ODF_CONTENT, body))),
        ("meta.xml", meta),
    ])
}

/// One draw:page ODP.
pub fn odp() -> Vec<u8> {
    let body = "<draw:page><text:p>Slide one text for the deck</text:p></draw:page>";
    zip_of(&[("content.xml", leak(xml(ODF_CONTENT, body)))])
}

/// Two-sheet ODS with tab-joined rows.
pub fn ods() -> Vec<u8> {
    let body = "<table:table table:name=\"Costs\"><table:table-row>\
         <table:table-cell><text:p>Item</text:p></table:table-cell>\
         <table:table-cell><text:p>Amount</text:p></table:table-cell></table:table-row>\
         <table:table-row><table:table-cell><text:p>Database migration</text:p></table:table-cell>\
         <table:table-cell><text:p>4200</text:p></table:table-cell></table:table-row>\
         </table:table><table:table table:name=\"Notes\"/>";
    zip_of(&[("content.xml", leak(xml(ODF_CONTENT, body)))])
}

/// A minimal-but-real xlsx (inline strings) calamine accepts, with a title.
pub fn xlsx() -> Vec<u8> {
    let sheet_rows = "<row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>Item</t></is></c>\
         <c r=\"B1\"><v>Cost</v></c></row>\
         <row r=\"2\"><c r=\"A2\" t=\"inlineStr\"><is><t>Database migration</t></is></c>\
         <c r=\"B2\"><v>4200</v></c></row>";
    zip_of(&[
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Budget" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            leak(format!(
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{sheet_rows}</sheetData></worksheet>"#
            )),
        ),
        (
            "docProps/core.xml",
            leak(xml(CORE_TITLE, "Budget Workbook")),
        ),
    ])
}

/// Leak a string for the `&'static str` fixture slots (test-only, bounded count).
fn leak(text: impl Into<String>) -> &'static str {
    Box::leak(text.into().into_boxed_str())
}

/// Convenience: a docx built from owned paragraph strings.
pub fn docx_from(paragraphs: &[&str], title: Option<&str>) -> Vec<u8> {
    let body = paragraphs
        .iter()
        .map(|text| paragraph(text))
        .collect::<Vec<_>>()
        .join("");
    let mut entries: Vec<(&str, &str)> = vec![("word/document.xml", leak(xml(DOCX_DOC, &body)))];
    if let Some(title) = title {
        entries.push(("docProps/core.xml", leak(xml(CORE_TITLE, title))));
    }
    zip_of(&entries)
}
