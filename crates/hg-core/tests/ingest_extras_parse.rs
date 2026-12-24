//! IDX-12 acceptance (M2 gate, parse half): one generated fixture per format routes
//! through `ParserRegistry::with_defaults()` and parses to its expected text, and the
//! malformed twin fails with an `Error::Parse` — no panics anywhere. Email, ebook,
//! subtitle and csv fixtures are plain strings built inline; the office packages come
//! from [`common::office_fixtures`].

mod common;

use common::office_fixtures;
use hiddengems_core::contract::Parser;
use hiddengems_core::error::{Error, ParseErrorKind};
use hiddengems_core::parse::ParserRegistry;
use hiddengems_core::parse::{
    CsvParser, EmailParser, EpubParser, OfficeParser, RtfParser, SubtitleParser,
};

/// One row per format: registry keys, a generated golden fixture, text it must
/// contain, and a malformed twin that must refuse.
struct Case {
    ext: &'static str,
    mime: &'static str,
    golden: Vec<u8>,
    expect: &'static str,
    malformed: Vec<u8>,
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            ext: "docx",
            mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            expect: "infrastructure spend lands in January",
            golden: office_fixtures::docx(),
            malformed: b"plain text, not a zip package at all".to_vec(),
        },
        Case {
            ext: "pptx",
            mime: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            expect: "## Slide 1\nFirst slide opens the review",
            golden: office_fixtures::pptx(),
            malformed: plain_zip(&[("readme.txt", "not a presentation")]),
        },
        Case {
            ext: "xlsx",
            mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            expect: "## Sheet \"Budget\"\nItem\tCost\nDatabase migration\t4200",
            golden: office_fixtures::xlsx(),
            malformed: plain_zip(&[("readme.txt", "not a spreadsheet")]),
        },
        Case {
            ext: "odt",
            mime: "application/vnd.oasis.opendocument.text",
            expect: "Plan\nShip the ingestion extras this week.",
            golden: office_fixtures::odt(),
            malformed: plain_zip(&[("content.xml", "<unclosed>")]),
        },
        Case {
            ext: "ods",
            mime: "application/vnd.oasis.opendocument.spreadsheet",
            expect: "## Sheet \"Costs\"\nItem\tAmount\nDatabase migration\t4200",
            golden: office_fixtures::ods(),
            malformed: b"{\\rtf1 an rtf masquerading as ods".to_vec(),
        },
        Case {
            ext: "odp",
            mime: "application/vnd.oasis.opendocument.presentation",
            expect: "Slide one text for the deck",
            golden: office_fixtures::odp(),
            malformed: plain_zip(&[(
                "content.xml",
                "<office:document-content><text:p>no slides here</text:p></office:document-content>",
            )]),
        },
        Case {
            ext: "eml",
            mime: "message/rfc822",
            expect: "Subject: Ingest extras review\nFrom: ada@example.com",
            golden: EML.as_bytes().to_vec(),
            malformed: b" this mail starts with a stray fold\r\nSubject: broken\r\n".to_vec(),
        },
        Case {
            ext: "ics",
            mime: "text/calendar",
            expect: "Budget review, second pass\nWhen: 20270104T090000",
            golden: ICS.as_bytes().to_vec(),
            malformed: b"just some text, not a calendar".to_vec(),
        },
        Case {
            ext: "epub",
            mime: "application/epub+zip",
            expect: "Liftoff",
            golden: epub_fixture(),
            malformed: plain_zip(&[("mimetype", "application/epub+zip")]),
        },
        Case {
            ext: "rtf",
            mime: "application/rtf",
            expect: "Ledger bold text- dash",
            golden: RTF.as_bytes().to_vec(),
            malformed: b"{\\rtf1 \\'zz}".to_vec(),
        },
        Case {
            ext: "srt",
            mime: "application/x-subrip",
            expect: "Hello there.\n\nSecond cue,\nnow with two lines.",
            golden: SRT.as_bytes().to_vec(),
            // Text without a time, before any cue it could belong to.
            malformed: b"broken block\r\n\r\n1\r\n00:00:01,000 --> 00:00:02,000\r\nfine\r\n"
                .to_vec(),
        },
        Case {
            ext: "vtt",
            mime: "text/vtt",
            expect: "Opening words.\n\nClosing words.",
            golden: VTT.as_bytes().to_vec(),
            malformed: SRT_MISLABELED.as_bytes().to_vec(),
        },
        Case {
            ext: "csv",
            mime: "text/csv",
            expect: "quarter\titem\tcost\nQ1\tinfra\t1200",
            golden: CSV.as_bytes().to_vec(),
            malformed: b"a,b\n\xff\xfe\x00binary".to_vec(),
        },
    ]
}

const EML: &str = "Subject: Ingest extras review\r\nFrom: ada@example.com\r\n\
     To: grace@example.com\r\nDate: Fri, 18 Dec 2026 10:00:00 +0000\r\n\
     Content-Type: text/plain; charset=utf-8\r\n\r\n\
     The review covers zip safety and the new parsers.\r\n";

const ICS: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:Reviews\r\n\
     BEGIN:VEVENT\r\nSUMMARY:Budget review\\, second pass\r\n\
     DTSTART;TZID=America/New_York:20270104T090000\r\nDTEND:20270104T100000Z\r\n\
     END:VEVENT\r\nEND:VCALENDAR\r\n";

const RTF: &str = r"{\rtf1\ansi{\fonttbl{\f0 Helvetica;}}\pard\ql Ledger \b bold \b0 text\'2D dash\tab tabbed\par done}";

const SRT: &str = "1\r\n00:00:01,000 --> 00:00:03,500\r\nHello there.\r\n\r\n2\r\n00:00:04,000 --> 00:00:06,000\r\nSecond cue,\r\nnow with two lines.\r\n";

const SRT_MISLABELED: &str = SRT; // an srt body under .vtt lacks the WEBVTT signature

const VTT: &str = "WEBVTT\r\n\r\n00:00.000 --> 00:02.000\r\nOpening words.\r\n\r\n\
     00:03.500 --> 00:05.000\r\nClosing words.\r\n";

const CSV: &str = "quarter,item,cost\nQ1,infra,1200\n";

const EPUB_CONTAINER: &str = r#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
const EPUB_OPF: &str = r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Rocket Manual</dc:title><dc:creator>A. Writer</dc:creator></metadata><manifest><item id="c1" href="Text/c1.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#;
const EPUB_CHAPTER: &str = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Liftoff</h1><p>Countdown complete.</p></body></html>"#;

fn epub_fixture() -> Vec<u8> {
    office_fixtures::zip_of(&[
        ("mimetype", "application/epub+zip"),
        ("META-INF/container.xml", EPUB_CONTAINER),
        ("OEBPS/content.opf", EPUB_OPF),
        ("OEBPS/Text/c1.xhtml", EPUB_CHAPTER),
    ])
}

fn plain_zip(entries: &[(&str, &str)]) -> Vec<u8> {
    office_fixtures::zip_of(entries)
}

#[test]
fn every_format_routes_and_parses_through_the_registry() {
    let registry = ParserRegistry::with_defaults();
    for case in cases() {
        // Routing: both the exact (mime, ext) key and the bare extension find a parser.
        assert!(
            registry.find(case.mime, case.ext).is_some(),
            "no parser registered for ({}, {})",
            case.mime,
            case.ext
        );
        assert!(
            registry
                .find("application/octet-stream", case.ext)
                .is_some(),
            "no parser claims extension {}",
            case.ext
        );
        // Golden fixture parses to the expected text.
        let parsed = registry
            .parse(
                &case.golden,
                &format!("sample.{ext}", ext = case.ext),
                case.mime,
            )
            .unwrap_or_else(|error| panic!("{}.{} failed to parse: {error}", case.ext, case.mime));
        assert!(
            parsed.text.contains(case.expect),
            "{}: text {:?} misses expected {:?}",
            case.ext,
            parsed.text,
            case.expect
        );
    }
}

#[test]
fn every_format_refuses_its_malformed_twin_with_a_parse_error() {
    let registry = ParserRegistry::with_defaults();
    for case in cases() {
        let error = registry
            .parse(
                &case.malformed,
                &format!("broken.{ext}", ext = case.ext),
                case.mime,
            )
            .err()
            .unwrap_or_else(|| panic!("broken.{} parsed without error", case.ext));
        assert!(
            matches!(error, Error::Parse(ref e) if e.kind == ParseErrorKind::Malformed || e.kind == ParseErrorKind::Unsupported || e.kind == ParseErrorKind::TooLarge),
            "{}: wrong error: {error:?}",
            case.ext
        );
    }
}

#[test]
fn the_ebook_and_email_parsers_register_their_claim_sets() {
    assert!(EpubParser::default().supports("application/epub+zip", "epub"));
    assert!(RtfParser.supports("text/rtf", "rtf"));
    assert!(EmailParser.supports("message/rfc822", "eml"));
    assert!(EmailParser.supports("text/calendar", "ics"));
    assert!(SubtitleParser.supports("application/x-subrip", "srt"));
    assert!(SubtitleParser.supports("text/vtt", "vtt"));
    assert!(CsvParser.supports("text/csv", "csv"));
    assert!(
        OfficeParser::default().supports("application/vnd.oasis.opendocument.presentation", "odp")
    );
}
