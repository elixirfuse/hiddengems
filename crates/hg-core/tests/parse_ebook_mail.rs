//! EPUB, XHTML, mail and calendar regressions.

#[path = "common/office_fixtures.rs"]
mod office_fixtures;

use hiddengems_core::contract::{ParsedDocument, Parser};
use hiddengems_core::error::{Error, ParseErrorKind};
use hiddengems_core::parse::{EmailParser, EpubParser, HtmlParser};

const CONTAINER: &str =
    "<container><rootfiles><rootfile full-path=\"OEBPS/b.opf\"/></rootfiles></container>";

/// A book whose spine is `hrefs` in order, plus `files`.
fn book(hrefs: &[&str], files: &[(&str, &str)]) -> Result<ParsedDocument, Error> {
    let mut manifest = String::new();
    let mut spine = String::new();
    for (index, href) in hrefs.iter().enumerate() {
        manifest += &format!("<item id=\"c{index}\" href=\"{href}\"/>");
        spine += &format!("<itemref idref=\"c{index}\"/>");
    }
    let opf = format!("<package><manifest>{manifest}</manifest><spine>{spine}</spine></package>");
    let mut entries = vec![("META-INF/container.xml", CONTAINER), ("OEBPS/b.opf", &opf)];
    entries.extend_from_slice(files);
    EpubParser::default().parse(&office_fixtures::zip_of(&entries), "b.epub")
}

fn kind(result: Result<ParsedDocument, Error>) -> ParseErrorKind {
    match result.unwrap_err() {
        Error::Parse(parse) => parse.kind,
        other => panic!("expected a parse error, got {other:?}"),
    }
}

#[test]
fn self_closing_xhtml_elements_do_not_swallow_the_chapter() {
    for element in ["title", "script", "style", "textarea", "iframe", "noscript"] {
        let chapter = format!(
            "<?xml version=\"1.0\"?><html><head><{element} class=\"a>b\" /></head>\
             <body><p>Chapter words</p></body></html>"
        );
        let parsed = book(&["a.xhtml"], &[("OEBPS/a.xhtml", &chapter)]).unwrap();
        assert_eq!(parsed.text, "Chapter words", "epub <{element}/>");
        let parsed = HtmlParser.parse(chapter.as_bytes(), "a.xhtml").unwrap();
        assert_eq!(parsed.text, "Chapter words", "xhtml <{element}/>");
    }
}

#[test]
fn xhtml_page_anchors_do_not_nest_and_void_elements_stay_void() {
    // Unclosed in HTML terms, a thousand of these would trip the nesting bound.
    let body = "<div id=\"p\"/><p>line<br/>break</p><hr/>".repeat(1_000);
    let page = format!("<html><body><!-- <title/> -->{body}</body></html>");
    let parsed = HtmlParser.parse(page.as_bytes(), "a.xhtml").unwrap();
    assert_eq!(parsed.text.matches("line\nbreak").count(), 1_000);
}

#[test]
fn epub_hrefs_are_percent_decoded_and_lose_their_fragment() {
    let parsed = book(
        &[
            "Text/ch%201.xhtml#start",
            "caf%C3%A9.xhtml",
            "50%25.xhtml",
            "raw%20name.xhtml",
        ],
        &[
            ("OEBPS/Text/ch 1.xhtml", "<p>One</p>"),
            ("OEBPS/caf\u{e9}.xhtml", "<p>Two</p>"),
            ("OEBPS/50%.xhtml", "<p>Three</p>"),
            // Some packagers store the escaped name itself.
            ("OEBPS/raw%20name.xhtml", "<p>Four</p>"),
        ],
    )
    .unwrap();
    assert_eq!(parsed.text, "One\n\nTwo\n\nThree\n\nFour");
}

#[test]
fn an_epub_without_any_readable_chapter_is_malformed() {
    assert_eq!(kind(book(&["gone.xhtml"], &[])), ParseErrorKind::Malformed);
    assert_eq!(
        kind(book(&["%2e%2e/%2e%2e/etc/passwd"], &[])),
        ParseErrorKind::Malformed
    );
}

fn encryption(uri: &str) -> String {
    format!(
        "<encryption xmlns:enc=\"e\"><enc:EncryptedData><enc:CipherData>\
         <enc:CipherReference URI=\"{uri}\"/></enc:CipherData></enc:EncryptedData></encryption>"
    )
}

#[test]
fn encrypted_chapters_refuse_and_obfuscated_fonts_do_not() {
    let read = |uri: &str| {
        book(
            &["ch%201.xhtml"],
            &[
                ("OEBPS/ch 1.xhtml", "<p>Words</p>"),
                ("META-INF/encryption.xml", &encryption(uri)),
            ],
        )
    };
    assert_eq!(
        kind(read("OEBPS/ch%201.xhtml")),
        ParseErrorKind::Unsupported
    );
    assert_eq!(read("OEBPS/fonts/a.otf").unwrap().text, "Words");
}

fn mail(body: &str) -> ParsedDocument {
    EmailParser.parse(body.as_bytes(), "a.eml").unwrap()
}

#[test]
fn a_blank_plain_part_falls_back_to_the_html_body() {
    let parsed = mail(
        "Subject: S\nContent-Type: multipart/alternative; boundary=b\n\n\
         --b\nContent-Type: text/plain\n\n \n\n--b\nContent-Type: text/html\n\n<p>Real body</p>\n--b--\n",
    );
    assert_eq!(parsed.text, "Subject: S\n\nReal body");
    assert_eq!(parsed.meta["html_body"], true);
}

#[test]
fn inline_plain_parts_join_and_attachments_stay_out() {
    let parsed = mail(
        "Subject: S\nContent-Type: multipart/mixed; boundary=b\n\n\
         --b\nContent-Type: text/plain\n\nFirst part\n\
         --b\nContent-Type: text/plain\nContent-Disposition: attachment\n\nAttached\n\
         --b\nContent-Type: text/plain\n\nSecond part\n--b--\n",
    );
    assert_eq!(
        parsed.text.trim_end(),
        "Subject: S\n\nFirst part\n\nSecond part"
    );
    assert_eq!(parsed.meta["attachments"], 1);
}

#[test]
fn alternative_plain_parts_are_the_same_text_once() {
    let parsed = mail(
        "Subject: S\nContent-Type: multipart/alternative; boundary=b\n\n\
         --b\nContent-Type: text/plain\n\nBody\n\
         --b\nContent-Type: text/plain; format=flowed\n\nBody again\n--b--\n",
    );
    assert_eq!(parsed.text.trim_end(), "Subject: S\n\nBody");
}

fn calendar(event: &[u8]) -> ParsedDocument {
    let bytes = [
        b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\n".as_slice(),
        event,
        b"\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    ]
    .concat();
    EmailParser.parse(&bytes, "a.ics").unwrap()
}

#[test]
fn a_fold_inside_a_character_rejoins_it() {
    // The two bytes of `é` sit on either side of the fold.
    assert_eq!(
        calendar(b"SUMMARY:caf\xc3\r\n \xa9 talk").text,
        "caf\u{e9} talk"
    );
}

#[test]
fn the_calendar_title_is_the_summary_even_when_it_is_not_first() {
    let parsed = calendar(b"DTSTART:20270104T090000\r\nSUMMARY:Budget review");
    assert_eq!(parsed.title.as_deref(), Some("Budget review"));
}

#[test]
fn quoted_parameters_may_contain_colons() {
    let parsed = calendar(b"SUMMARY;ALTREP=\"http://x.test/a;b\":Budget review");
    assert_eq!(parsed.text, "Budget review");
}

#[test]
fn a_calendar_may_start_with_a_byte_order_mark() {
    let bytes = b"\xEF\xBB\xBFBEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:x\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    assert_eq!(EmailParser.parse(bytes, "a.ics").unwrap().text, "x");
}
