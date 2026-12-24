//! Valid files that used to be refused or lose text because of a part that does not matter
//! or was not looked at (RV-27 to RV-30).

#[path = "common/office_fixtures.rs"]
mod office_fixtures;

use hiddengems_core::contract::{ParsedDocument, Parser};
use hiddengems_core::error::{Error, ParseErrorKind};
use hiddengems_core::parse::{OfficeParser, ParserRegistry};
use office_fixtures::zip_of;

const DOCX: (&str, &str) = (
    "word/document.xml",
    "<w:document xmlns:w=\"w\"><w:body><w:p><w:r><w:t>Body.</w:t></w:r></w:p></w:body></w:document>",
);

fn office(entries: &[(&str, &str)], name: &str) -> Result<ParsedDocument, Error> {
    OfficeParser::default().parse(&zip_of(entries), name)
}

fn text(content: &str, mime: &str, name: &str) -> Result<ParsedDocument, Error> {
    let registry = ParserRegistry::with_defaults();
    let parser = registry
        .find(mime, &ParserRegistry::extension_of(name))
        .unwrap();
    parser.parse(content.as_bytes(), name)
}

fn mail(body: &str) -> Result<ParsedDocument, Error> {
    text(&format!("Subject: S\r\n{body}"), "message/rfc822", "a.eml")
}

fn workbook(rows: &str, extra: &[(&str, &str)]) -> Vec<u8> {
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let relations = |kind: &str, target: &str| {
        format!(
            "<Relationships xmlns=\"{PACKAGE}\"><Relationship Id=\"rId1\" \
             Type=\"{REL}/{kind}\" Target=\"{target}\"/></Relationships>"
        )
    };
    let root = relations("officeDocument", "xl/workbook.xml");
    let sheets = relations("worksheet", "worksheets/sheet1.xml");
    let book = format!(
        "<workbook xmlns=\"{MAIN}\" xmlns:r=\"{REL}\"><sheets>\
         <sheet name=\"Data\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>"
    );
    let sheet = format!("<worksheet xmlns=\"{MAIN}\"><sheetData>{rows}</sheetData></worksheet>");
    let mut entries = vec![
        (
            "[Content_Types].xml",
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"/>",
        ),
        ("_rels/.rels", root.as_str()),
        ("xl/workbook.xml", book.as_str()),
        ("xl/_rels/workbook.xml.rels", sheets.as_str()),
        ("xl/worksheets/sheet1.xml", sheet.as_str()),
    ];
    entries.extend_from_slice(extra);
    zip_of(&entries)
}

#[test]
fn an_empty_styled_cell_far_out_does_not_refuse_the_workbook() {
    let bytes = workbook(
        "<row r=\"1\"><c r=\"A1\"><v>42</v></c></row>\
         <row r=\"1048576\"><c r=\"XFD1048576\" s=\"1\"/></row>",
        &[],
    );
    let parsed = OfficeParser::default().parse(&bytes, "a.xlsx").unwrap();
    assert_eq!(parsed.text, "## Sheet \"Data\"\n42");
}

#[test]
fn broken_metadata_costs_only_the_metadata() {
    let broken = "<cp:coreProperties><dc:title>Plan</dc:title><dc:creator>";
    let parsed = office(&[DOCX, ("docProps/core.xml", broken)], "a.docx").unwrap();
    assert_eq!(parsed.text, "Body.");
    assert_eq!(
        parsed.title.as_deref(),
        Some("Plan"),
        "read before the damage"
    );

    let odt = "<office:document-content xmlns:office=\"o\" xmlns:text=\"t\">\
               <text:p>Body.</text:p></office:document-content>";
    let parsed = office(&[("content.xml", odt), ("meta.xml", "<a><b></a>")], "a.odt").unwrap();
    assert_eq!((parsed.text.as_str(), parsed.title), ("Body.", None));

    let bytes = workbook(
        "<row r=\"1\"><c r=\"A1\"><v>42</v></c></row>",
        &[
            ("docProps/core.xml", broken),
            ("docProps/app.xml", "<a><b>"),
        ],
    );
    let parsed = OfficeParser::default().parse(&bytes, "a.xlsx").unwrap();
    assert_eq!(parsed.text, "## Sheet \"Data\"\n42");
}

#[test]
fn docx_notes_and_comments_follow_the_body() {
    let part = |root: &str, item: &str, text: &str| {
        format!(
            "<w:{root} xmlns:w=\"w\"><w:{item} w:type=\"separator\"><w:p><w:r><w:separator/>\
             </w:r></w:p></w:{item}><w:{item} w:id=\"1\"><w:p><w:r><w:t>{text}</w:t></w:r></w:p>\
             </w:{item}></w:{root}>"
        )
    };
    let footnotes = part("footnotes", "footnote", "Signed in Bern.");
    let endnotes = part("endnotes", "endnote", "See the annex.");
    let comments = part("comments", "comment", "Check this number.");
    let parsed = office(
        &[
            DOCX,
            ("word/footnotes.xml", &footnotes),
            ("word/endnotes.xml", &endnotes),
            ("word/comments.xml", &comments),
        ],
        "a.docx",
    )
    .unwrap();
    assert_eq!(
        parsed.text,
        "Body.\n\n--- Footnotes\nSigned in Bern.\n\n--- Endnotes\nSee the annex.\
         \n\n--- Comments\nCheck this number."
    );
    // Word writes the parts with only separators in them: that is no section.
    let empty = "<w:footnotes xmlns:w=\"w\"><w:footnote><w:p/></w:footnote></w:footnotes>";
    let parsed = office(&[DOCX, ("word/footnotes.xml", empty)], "a.docx").unwrap();
    assert_eq!(parsed.text, "Body.");
}

/// HTML that the parser refuses.
fn refused_html() -> String {
    "<div>".repeat(30_000)
}

#[test]
fn a_bad_html_version_does_not_sink_the_plain_one() {
    let bomb = refused_html();
    let alone = mail(&format!("Content-Type: text/html\r\n\r\n{bomb}")).unwrap_err();
    assert!(matches!(alone, Error::Parse(error) if error.kind == ParseErrorKind::TooLarge));

    for (first, second) in [("html", "plain"), ("plain", "html")] {
        let part = |kind: &str| match kind {
            "html" => bomb.as_str(),
            _ => "The words.",
        };
        let parsed = mail(&format!(
            "Content-Type: multipart/alternative; boundary=B\r\n\r\n\
             --B\r\nContent-Type: text/{first}\r\n\r\n{}\r\n\
             --B\r\nContent-Type: text/{second}\r\n\r\n{}\r\n--B--\r\n",
            part(first),
            part(second),
        ))
        .unwrap();
        assert!(parsed.text.contains("The words."), "{first} first");
    }
}

#[test]
fn a_plain_footer_does_not_replace_the_html_body() {
    let parsed = mail(
        "Content-Type: multipart/mixed; boundary=B\r\n\r\n\
         --B\r\nContent-Type: text/html\r\n\r\n<p>The real message.</p>\r\n\
         --B\r\nContent-Type: text/plain\r\n\r\nUnsubscribe here.\r\n--B--\r\n",
    )
    .unwrap();
    let message = parsed.text.find("The real message.").expect("the body");
    assert!(message < parsed.text.find("Unsubscribe here.").expect("the footer"));
    assert_eq!(parsed.meta["html_body"], true);
}

#[test]
fn a_blank_line_inside_a_cue_keeps_the_file() {
    let srt = "1\n00:00:01,000 --> 00:00:03,000\nFirst.\n\nStill first.\n\n\
               2\n00:00:04,000 --> 00:00:06,000\n\nSecond.\n";
    let parsed = text(srt, "application/x-subrip", "a.srt").unwrap();
    assert_eq!(parsed.text, "First.\nStill first.\n\nSecond.");
    assert_eq!(parsed.meta["cues"], 2);

    let vtt = "WEBVTT\n\n00:01.000 --> 00:02.000\nFirst.\n\nStill first.\n\nNOTE hidden\n\n\
               00:03.000 --> 00:04.000\nSecond.\n";
    let parsed = text(vtt, "text/vtt", "a.vtt").unwrap();
    assert_eq!(parsed.text, "First.\nStill first.\n\nSecond.");
}
