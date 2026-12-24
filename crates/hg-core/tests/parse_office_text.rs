//! Office and OpenDocument text regressions: separators that used to glue words, and
//! subtrees (deletions, comments, duplicate fallbacks, style strings) that are not
//! document text.

#[path = "common/office_fixtures.rs"]
mod office_fixtures;

use hiddengems_core::contract::Parser;
use hiddengems_core::parse::OfficeParser;
use office_fixtures::zip_of;

fn docx(body: &str) -> String {
    let xml = format!(
        "<w:document xmlns:w=\"w\" xmlns:mc=\"mc\" xmlns:a=\"a\"><w:body>{body}</w:body></w:document>"
    );
    parse(&[("word/document.xml", &xml)], "a.docx")
}

fn pptx(body: &str) -> String {
    let xml = format!("<p:sld xmlns:p=\"p\" xmlns:a=\"a\" xmlns:mc=\"mc\">{body}</p:sld>");
    parse(&[("ppt/slides/slide1.xml", &xml)], "a.pptx")
}

fn odf(body: &str, name: &str) -> String {
    let xml = format!(
        "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\" xmlns:table=\"tb\" \
         xmlns:draw=\"d\" xmlns:dc=\"dc\" xmlns:number=\"n\">{body}</office:document-content>"
    );
    parse(&[("content.xml", &xml)], name)
}

fn parse(entries: &[(&str, &str)], name: &str) -> String {
    OfficeParser::default()
        .parse(&zip_of(entries), name)
        .unwrap()
        .text
}

#[test]
fn docx_breaks_and_tabs_separate_words() {
    let text = docx(
        "<w:p><w:pPr><w:tabs><w:tab w:val=\"left\"/></w:tabs></w:pPr>\
         <w:r><w:t>one</w:t><w:br/><w:t>two</w:t><w:tab/><w:t>three</w:t>\
         <w:br></w:br><w:t>four</w:t><w:cr/><w:t>five</w:t></w:r></w:p>",
    );
    assert_eq!(text, "one two three four five");
}

#[test]
fn pptx_line_breaks_separate_words() {
    let text = pptx(
        "<a:p><a:r><a:t>one</a:t></a:r><a:br/><a:r><a:t>two</a:t></a:r>\
         <a:br><a:rPr/></a:br><a:r><a:t>three</a:t></a:r></a:p>",
    );
    assert_eq!(text, "## Slide 1\none two three");
}

#[test]
fn odt_tabs_line_breaks_and_spaces_separate_words() {
    let text = odf(
        "<text:p>one<text:tab/>two<text:line-break/>three<text:s text:c=\"2\"/>four\
         <text:line-break></text:line-break>five</text:p>",
        "a.odt",
    );
    assert_eq!(text, "one two three four five");
}

const TEXT_BOX: &str =
    "<w:txbxContent><w:p><w:r><w:t>Boxed words</w:t></w:r></w:p></w:txbxContent>";

#[test]
fn docx_text_boxes_index_once_and_do_not_glue_to_their_anchor() {
    let text = docx(&format!(
        "<w:p><w:r><w:t>Before</w:t></w:r><w:r><mc:AlternateContent>\
         <mc:Choice Requires=\"wps\"><w:drawing>{TEXT_BOX}</w:drawing></mc:Choice>\
         <mc:Fallback><w:pict>{TEXT_BOX}</w:pict></mc:Fallback></mc:AlternateContent></w:r>\
         <w:r><w:t>After</w:t></w:r></w:p>"
    ));
    assert_eq!(text, "Before\nBoxed words\nAfter");
}

#[test]
fn pptx_fallback_shapes_index_once() {
    let shape = "<a:p><a:r><a:t>Shape words</a:t></a:r></a:p>";
    let text = pptx(&format!(
        "<mc:AlternateContent><mc:Choice Requires=\"p14\">{shape}</mc:Choice>\
         <mc:Fallback>{shape}</mc:Fallback></mc:AlternateContent>"
    ));
    assert_eq!(text, "## Slide 1\nShape words");
}

#[test]
fn docx_moved_text_indexes_at_its_destination_only() {
    let text = docx(
        "<w:p><w:moveFrom w:id=\"1\"><w:r><w:t>Moved line</w:t></w:r></w:moveFrom></w:p>\
         <w:p><w:r><w:t>Middle</w:t></w:r></w:p>\
         <w:p><w:moveTo w:id=\"2\"><w:r><w:t>Moved line</w:t></w:r></w:moveTo></w:p>",
    );
    assert_eq!(text, "Middle\nMoved line");
}

#[test]
fn odt_deletions_comments_and_style_strings_stay_out() {
    let text = odf(
        "<office:automatic-styles><number:date-style><number:text>/</number:text>\
         </number:date-style></office:automatic-styles>\
         <office:body><office:text><text:tracked-changes><text:changed-region>\
         <text:deletion><office:change-info><dc:creator>Eve</dc:creator></office:change-info>\
         <text:p>Deleted secret</text:p></text:deletion></text:changed-region>\
         </text:tracked-changes><text:h>Title</text:h>\
         <text:p>Kept<office:annotation><dc:creator>Eve</dc:creator><text:p>Side remark</text:p>\
         </office:annotation> words</text:p></office:text></office:body>",
        "a.odt",
    );
    assert_eq!(text, "Title\nKept words");
}

#[test]
fn ods_cells_separate_paragraphs_and_drop_comments() {
    let text = odf(
        "<table:table table:name=\"S\"><table:tracked-changes><table:deletion>\
         <text:p>gone</text:p></table:deletion></table:tracked-changes><table:table-row>\
         <table:table-cell><office:annotation><dc:date>2026</dc:date><text:p>note</text:p>\
         </office:annotation><text:p>first</text:p><text:p>second<text:line-break/>third</text:p>\
         </table:table-cell><table:table-cell><text:p>x</text:p></table:table-cell>\
         </table:table-row></table:table>",
        "a.ods",
    );
    assert_eq!(text, "## Sheet \"S\"\nfirst second third\tx");
}

#[test]
fn xlsx_chart_sheets_are_skipped_and_the_worksheets_survive() {
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let rels = format!(
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
         <Relationship Id=\"rId1\" Type=\"{REL}/chartsheet\" Target=\"chartsheets/sheet1.xml\"/>\
         <Relationship Id=\"rId2\" Type=\"{REL}/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
         </Relationships>"
    );
    let workbook = format!(
        "<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
         xmlns:r=\"{REL}\"><sheets><sheet name=\"Chart1\" sheetId=\"1\" r:id=\"rId1\"/>\
         <sheet name=\"Data\" sheetId=\"2\" r:id=\"rId2\"/></sheets></workbook>"
    );
    let bytes = zip_of(&[
        (
            "[Content_Types].xml",
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>",
        ),
        (
            "_rels/.rels",
            &format!(
                "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
                 <Relationship Id=\"rId1\" Type=\"{REL}/officeDocument\" Target=\"xl/workbook.xml\"/>\
                 </Relationships>"
            ),
        ),
        ("xl/workbook.xml", &workbook),
        ("xl/_rels/workbook.xml.rels", &rels),
        (
            "xl/chartsheets/sheet1.xml",
            "<chartsheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
             <sheetViews><sheetView workbookViewId=\"0\"/></sheetViews></chartsheet>",
        ),
        (
            "xl/worksheets/sheet1.xml",
            "<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
             <sheetData><row r=\"1\"><c r=\"A1\"><v>42</v></c></row></sheetData></worksheet>",
        ),
    ]);
    let parsed = OfficeParser::default().parse(&bytes, "a.xlsx").unwrap();
    assert_eq!(parsed.text, "## Sheet \"Data\"\n42");
    assert_eq!(parsed.meta["sheet_count"], 1);
    assert_eq!(parsed.meta["sheets"], serde_json::json!(["Data"]));
}
