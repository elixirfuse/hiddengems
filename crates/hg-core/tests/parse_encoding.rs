//! Decoding regressions for the plain-text formats: byte-order marks, binary input,
//! declared legacy charsets.

use hiddengems_core::contract::Parser;
use hiddengems_core::error::{Error, ParseErrorKind};
use hiddengems_core::parse::{CsvParser, HtmlParser, MarkdownParser, SubtitleParser, TxtParser};

const SAMPLE: &str = "# H\u{e9}llo \u{1f600}\nbody";

fn utf16(text: &str, unit: fn(u16) -> [u8; 2]) -> Vec<u8> {
    text.encode_utf16().flat_map(unit).collect()
}

fn unsupported<T: std::fmt::Debug>(result: Result<T, Error>) {
    match result.unwrap_err() {
        Error::Parse(parse) => assert_eq!(parse.kind, ParseErrorKind::Unsupported),
        other => panic!("expected a parse error, got {other:?}"),
    }
}

#[test]
fn byte_order_marks_decode_and_disappear() {
    for bytes in [
        [b"\xEF\xBB\xBF".as_slice(), SAMPLE.as_bytes()].concat(),
        [vec![0xFF, 0xFE], utf16(SAMPLE, u16::to_le_bytes)].concat(),
        [vec![0xFE, 0xFF], utf16(SAMPLE, u16::to_be_bytes)].concat(),
    ] {
        assert_eq!(TxtParser.parse(&bytes, "a.txt").unwrap().text, SAMPLE);
        // A mark glued to the first `#` used to hide the title heading.
        let parsed = MarkdownParser.parse(&bytes, "a.md").unwrap();
        assert_eq!(parsed.title.as_deref(), Some("H\u{e9}llo \u{1f600}"));
        let parsed = HtmlParser.parse(&bytes, "a.html").unwrap();
        assert_eq!(parsed.text, SAMPLE);
    }
}

#[test]
fn nul_heavy_input_without_a_mark_is_unsupported() {
    let unmarked = utf16(SAMPLE, u16::to_le_bytes);
    // UTF-32 LE starts with the UTF-16 LE mark; its padding still gives it away.
    let utf32: Vec<u8> = std::iter::once('\u{feff}')
        .chain(SAMPLE.chars())
        .flat_map(|char| u32::from(char).to_le_bytes())
        .collect();
    for bytes in [unmarked, utf32, vec![0; 64]] {
        unsupported(TxtParser.parse(&bytes, "a.txt"));
        unsupported(MarkdownParser.parse(&bytes, "a.md"));
        unsupported(HtmlParser.parse(&bytes, "a.html"));
    }
}

#[test]
fn stray_nuls_with_invalid_bytes_stay_lossy() {
    let mut log = "a perfectly ordinary log line\n".repeat(20).into_bytes();
    log.extend_from_slice(b"\0\xff");
    let parsed = TxtParser.parse(&log, "a.txt").unwrap();
    assert!(parsed.text.ends_with("\0\u{fffd}"), "{:?}", parsed.text);
    assert_eq!(TxtParser.parse(b"", "a.txt").unwrap().text, "");
}

#[test]
fn html_honors_a_declared_legacy_charset() {
    for declaration in [
        "<meta charset=\"windows-1252\">",
        "<META CHARSET=ISO-8859-1>",
        "<meta http-equiv=\"Content-Type\" content=\"text/html; charset=iso-8859-1\">",
        "<?xml version=\"1.0\" encoding='ISO-8859-1'?>",
    ] {
        let page = [declaration.as_bytes(), b"<p>caf\xe9 \x93x\x94</p>"].concat();
        let parsed = HtmlParser.parse(&page, "a.html").unwrap();
        assert_eq!(parsed.text, "caf\u{e9} \u{201c}x\u{201d}", "{declaration}");
    }
}

#[test]
fn a_wrong_or_missing_declaration_never_breaks_utf8() {
    let page = "<meta charset=iso-8859-1><p>caf\u{e9}</p>";
    let parsed = HtmlParser.parse(page.as_bytes(), "a.html").unwrap();
    assert_eq!(parsed.text, "caf\u{e9}");
    // Unknown labels, and UTF-16 declared in readable ASCII, mean nothing.
    for label in ["klingon", "utf-16le", "utf-8"] {
        let page = format!("<meta charset={label}><p>caf\u{e9}</p>");
        let parsed = HtmlParser.parse(page.as_bytes(), "a.html").unwrap();
        assert_eq!(parsed.text, "caf\u{e9}", "{label}");
    }
}

#[test]
fn html_honors_every_charset_a_browser_knows() {
    for (label, text) in [
        ("windows-1251", "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}"),
        ("koi8-r", "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}"),
        (
            "Shift_JIS",
            "\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{6587}\u{66f8}",
        ),
        ("iso-2022-jp", "\u{65e5}\u{672c}\u{8a9e}"),
        ("gb2312", "\u{4e2d}\u{6587}"),
        ("euc-kr", "\u{d55c}\u{ad6d}\u{c5b4}"),
        ("iso-8859-2", "\u{159}e\u{10d}"),
    ] {
        let encoding = encoding_rs::Encoding::for_label(label.as_bytes()).unwrap();
        let page = format!("<meta charset=\"{label}\"><title>{text}</title><p>{text}</p>");
        let (bytes, _, lost) = encoding.encode(&page);
        assert!(!lost, "{label}");
        let parsed = HtmlParser.parse(&bytes, "a.html").unwrap();
        assert_eq!(parsed.title.as_deref(), Some(text), "{label}");
        assert!(parsed.text.ends_with(text), "{label}: {}", parsed.text);
    }
}

/// `caf\xe9 \x93x\x94` is how Windows programs saved Western text before UTF-8.
#[test]
fn undeclared_windows_text_keeps_its_accents() {
    let text = "caf\u{e9} \u{201c}x\u{201d}";
    let parsed = TxtParser.parse(b"caf\xe9 \x93x\x94", "a.txt").unwrap();
    assert_eq!(parsed.text, text);
    let page = b"<p>caf\xe9 \x93x\x94</p>";
    assert_eq!(HtmlParser.parse(page, "a.html").unwrap().text, text);
    let cues = b"1\n00:00:01,000 --> 00:00:02,000\ncaf\xe9 \x93x\x94\n";
    assert_eq!(SubtitleParser.parse(cues, "a.srt").unwrap().text, text);
    let table = b"name,city\ncaf\xe9,\x93x\x94\n";
    let parsed = CsvParser.parse(table, "a.csv").unwrap();
    assert_eq!(parsed.text, "name\tcity\ncaf\u{e9}\t\u{201c}x\u{201d}");
}

#[test]
fn damaged_utf8_and_asian_text_are_not_taken_for_windows_text() {
    // One lost byte must not garble the accents around it.
    let damaged = b"caf\xc3\xa9, th\xc3\xa9, cr\xc3me";
    let parsed = TxtParser.parse(damaged, "a.txt").unwrap();
    assert_eq!(parsed.text, "caf\u{e9}, th\u{e9}, cr\u{fffd}me");
    // Shift_JIS without a declaration: unreadable, but not disguised as French.
    let (japanese, ..) = encoding_rs::SHIFT_JIS.encode("\u{3053}\u{308c}\u{3001}\u{306f}");
    let parsed = TxtParser.parse(&japanese, "a.txt").unwrap();
    assert!(parsed.text.contains('\u{fffd}'), "{}", parsed.text);
}

#[test]
fn tables_and_subtitles_in_utf16_parse() {
    let marked = |text: &str| [vec![0xFF, 0xFE], utf16(text, u16::to_le_bytes)].concat();
    let parsed = CsvParser
        .parse(&marked("a,b\nJos\u{e9},1\n"), "a.csv")
        .unwrap();
    assert_eq!(parsed.text, "a\tb\nJos\u{e9}\t1");
    let cues = marked("1\r\n00:00:01,000 --> 00:00:02,000\r\nOl\u{e9}\r\n");
    let parsed = SubtitleParser.parse(&cues, "a.srt").unwrap();
    assert_eq!(parsed.text, "Ol\u{e9}");
    // The mark Excel writes for UTF-8 is not part of the first column name.
    let parsed = CsvParser.parse(b"\xEF\xBB\xBFa,b\n", "a.csv").unwrap();
    assert_eq!(parsed.text, "a\tb");
}
