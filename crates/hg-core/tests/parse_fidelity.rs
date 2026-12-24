//! Text that parsed without an error but came out wrong, fused or not at all (RV-47).

#[path = "common/office_fixtures.rs"]
mod office_fixtures;

use hiddengems_core::chunk::{TokenChunker, Tokenizer};
use hiddengems_core::contract::{Chunker, ParsedDocument};
use hiddengems_core::parse::ParserRegistry;
use office_fixtures::zip_of;

fn parse(bytes: &[u8], name: &str) -> ParsedDocument {
    let registry = ParserRegistry::with_defaults();
    let ext = ParserRegistry::extension_of(name);
    let parser = registry.find("application/octet-stream", &ext).unwrap();
    parser.parse(bytes, name).unwrap()
}

#[test]
fn a_semicolon_csv_has_columns_and_keeps_decimal_commas() {
    let csv = b"Name;Betrag\n\"Miete; warm\";1,50\n";
    assert_eq!(parse(csv, "a.csv").text, "Name\tBetrag\nMiete; warm\t1,50");
    // Semicolons inside a comma file's quotes do not count.
    let csv = b"\"a;b;c\",d\n1,2\n";
    assert_eq!(parse(csv, "b.csv").text, "a;b;c\td\n1\t2");
}

#[test]
fn an_ics_line_that_was_not_folded_continues_the_value() {
    let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:Standup\r\nDESCRIPTION:First\r\n\
               second line\r\nSee you there: room 4\r\nNote: bring laptop\r\nAgenda: Q3\r\n\
               https://example.com/meeting\r\nLOCATION:Berlin\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    assert_eq!(
        parse(ics.as_bytes(), "a.ics").text,
        "Standup\nFirst\nsecond line\nSee you there: room 4\nNote: bring laptop\nAgenda: Q3\n\
         https://example.com/meeting\nWhere: Berlin"
    );
}

#[test]
fn rtf_text_boxes_are_read_once() {
    let rtf = br"{\rtf1\ansi Before{\shp{\*\shpinst\shpleft0{\sp{\sn shapeType}{\sv 202}}{\shptxt \pard Boxed words\par}}{\shprslt{\*\do\dptxbx{\dptxbxtext Boxed words\par}}}}after\par}";
    assert_eq!(parse(rtf, "a.rtf").text, "Before\nBoxed words\nafter");
    // Other ignorable groups stay out, with or without a shape in them.
    let rtf = br"{\rtf1{\*\background{\shp{\*\shpinst{\shptxt Paper}}}}{\*\unknown x}Text}";
    assert_eq!(parse(rtf, "b.rtf").text, "Text");
}

#[test]
fn rtf_bytes_use_the_code_page_of_the_document_or_the_font() {
    let rtf = br"{\rtf1\ansi\ansicpg1251 \'cf\'f0\'e8\'e2\'e5\'f2}";
    assert_eq!(parse(rtf, "a.rtf").text, "Привет");
    // WordPad: a Western document with one Cyrillic font, back to Western afterwards.
    let rtf = br"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fnil\fcharset0 Arial;}{\f1\fnil\fcharset204 Arial;}}caf\'e9 {\f1 \'cf\'f0} \'e9\f1\'e8\plain\'e8}";
    assert_eq!(parse(rtf, "b.rtf").text, "café Пр éиè");
    // Two bytes for one character, the second one a plain letter in the file.
    let rtf = br"{\rtf1\ansi\ansicpg932 \'93\'fa\'83e}";
    assert_eq!(parse(rtf, "c.rtf").text, "日テ");
}

#[test]
fn html_disclosures_and_options_do_not_fuse_words() {
    let html = b"<details><summary>More</summary>Hidden</details>\
                 <select><option>Red</option><option>Blue</option></select>";
    let text = parse(html, "a.html").text;
    let words: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(words, ["More", "Hidden", "Red", "Blue"]);
}

#[test]
fn xhtml_cdata_is_text() {
    let xhtml = b"<html><body><p>One <![CDATA[a < b && c]]> two</p></body></html>";
    assert_eq!(parse(xhtml, "a.xhtml").text, "One a < b && c two");
}

#[test]
fn a_docx_names_its_parts_in_the_content_types() {
    let paragraph = |root: &str, text: &str| {
        format!("<w:{root} xmlns:w=\"w\"><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:{root}>")
    };
    let (body, notes) = (
        paragraph("document", "Body."),
        paragraph("footnotes", "Note."),
    );
    const TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml";
    let types = format!(
        "<Types><Override PartName=\"/word/document2.xml\" ContentType=\"{TYPE}.document.main+xml\"/>\
         <Override PartName=\"/word/footnotes2.xml\" ContentType=\"{TYPE}.footnotes+xml\"/></Types>"
    );
    let docx = zip_of(&[
        ("[Content_Types].xml", &types),
        ("word/document2.xml", &body),
        ("word/footnotes2.xml", &notes),
    ]);
    assert_eq!(parse(&docx, "a.docx").text, "Body.\n\n--- Footnotes\nNote.");
}

#[test]
fn blank_ods_padding_leaves_positions_alone() {
    let padding = "<table:table-cell table:number-columns-repeated=\"16384\"/>";
    let row = format!("<table:table-row>{padding}</table:table-row>");
    let xml = format!(
        "<office:document-content xmlns:office=\"o\" xmlns:table=\"t\" xmlns:text=\"x\">\
         <table:table table:name=\"S\">{}<table:table-row><table:table-cell/>\
         <table:table-cell><text:p>End</text:p></table:table-cell>{padding}</table:table-row>\
         </table:table></office:document-content>",
        row.repeat(20)
    );
    let ods = zip_of(&[("content.xml", &xml)]);
    assert_eq!(parse(&ods, "a.ods").text, "## Sheet \"S\"\n\tEnd");
}

#[test]
fn a_chunk_never_ends_inside_a_character() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/tokenizer.model"
    );
    let Ok(tokenizer) = Tokenizer::open(fixture) else {
        return;
    };
    // Not in the vocabulary: four byte tokens for each `𠮷` and `🫨`, three for `ꙮ`.
    let text = "𠮷野家🫨🫨aꙮ𠮷";
    assert_eq!(tokenizer.encode(text).unwrap().len(), 22);
    let chunker = TokenChunker::new(tokenizer);
    for max_tokens in 1..12 {
        assert_eq!(chunker.chunk(text, max_tokens, 0).concat(), text);
        for chunk in chunker.chunk(text, max_tokens, 3) {
            assert!(text.contains(&chunk), "{max_tokens}: {chunk:?}");
        }
    }
}
