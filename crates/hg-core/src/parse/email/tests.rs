use super::*;

use crate::error::{Error, ParseErrorKind};

fn kind_of(error: &Error) -> ParseErrorKind {
    match error {
        Error::Parse(parse) => parse.kind,
        other => panic!("expected a parse error, got {other:?}"),
    }
}

/// A multipart/alternative mail: plain body wins over the html part; one attachment.
const MULTIPART_EML: &str = "From: Ada Lovelace <ada@example.com>\r\n\
     To: Grace Hopper <grace@example.com>\r\n\
     Subject: Budget =?utf-8?Q?review?=\r\n\
     Date: Thu, 17 Dec 2026 09:15:00 +0000\r\n\
     MIME-Version: 1.0\r\n\
     Content-Type: multipart/mixed; boundary=\"BOUND\"\r\n\
     \r\n\
     --BOUND\r\n\
     Content-Type: text/plain; charset=utf-8\r\n\
     Content-Transfer-Encoding: quoted-printable\r\n\
     \r\n\
     The infrastructure spend lands in January=2C pending review.\r\n\
     --BOUND\r\n\
     Content-Type: text/html; charset=utf-8\r\n\
     \r\n\
     <html><body><p>Ignored html twin</p></body></html>\r\n\
     --BOUND\r\n\
     Content-Type: application/pdf; name=\"plan.pdf\"\r\n\
     Content-Disposition: attachment; filename=\"plan.pdf\"\r\n\
     \r\n\
     %PDF-not-really\r\n\
     --BOUND--\r\n";

#[test]
fn eml_prefers_plain_bodies_and_counts_attachments() {
    let parsed = EmailParser
        .parse(MULTIPART_EML.as_bytes(), "thread.eml")
        .unwrap();
    // Headers in order, then the decoded plain body (QP `,` and UTF-8 bytes decoded).
    assert!(
        parsed
            .text
            .starts_with("Subject: Budget review\nFrom: Ada Lovelace <ada@example.com>\nTo: Grace Hopper <grace@example.com>"),
        "{}",
        parsed.text
    );
    assert!(
        parsed.text.contains("Date: Thu, 17 Dec 2026"),
        "{}",
        parsed.text
    );
    assert!(
        parsed
            .text
            .contains("The infrastructure spend lands in January, pending review."),
        "{}",
        parsed.text
    );
    assert!(
        !parsed.text.contains("Ignored html twin"),
        "{}",
        parsed.text
    );
    assert_eq!(parsed.title.as_deref(), Some("Budget review"));
    assert_eq!(parsed.meta["parser"], "eml");
    assert_eq!(parsed.meta["attachments"], 1);
    assert_eq!(parsed.meta["html_body"], false);
}

#[test]
fn eml_prefers_the_plain_body_even_when_the_html_part_comes_first() {
    // Review finding 12: html-first alternative parts used to keep the html body
    // because "first plain wins" was really "first text part wins".
    let eml = "Subject: Order\r\nFrom: a@example.com\r\n\
         Content-Type: multipart/alternative; boundary=\"ALT\"\r\n\r\n\
         --ALT\r\n\
         Content-Type: text/html; charset=utf-8\r\n\r\n\
         <html><body><p>Html twin to ignore</p></body></html>\r\n\
         --ALT\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\n\
         Plain twin to keep.\r\n\
         --ALT--\r\n";
    let parsed = EmailParser.parse(eml.as_bytes(), "order.eml").unwrap();
    assert!(
        parsed.text.contains("Plain twin to keep."),
        "{}",
        parsed.text
    );
    assert!(!parsed.text.contains("Html twin"), "{}", parsed.text);
    assert_eq!(parsed.meta["html_body"], false);
}

#[test]
fn eml_with_only_an_html_body_converts_through_the_html_parser() {
    let eml = "Subject: Welcome\r\nFrom: a@example.com\r\n\
         Content-Type: text/html; charset=utf-8\r\n\r\n\
         <html><head><style>p { color: red }</style></head>\
         <body><p>Hello <b>world</b></p></body></html>\r\n";
    let parsed = EmailParser.parse(eml.as_bytes(), "welcome.eml").unwrap();
    assert!(parsed.text.contains("Hello world"), "{}", parsed.text);
    assert!(!parsed.text.contains("color: red"), "{}", parsed.text);
    assert_eq!(parsed.meta["html_body"], true);
    assert_eq!(parsed.title.as_deref(), Some("Welcome"));
}

/// `inner` as a part of another mail, the way mail programs forward one.
fn forwarded(headers: &str, inner: &str) -> String {
    format!(
        "Subject: Fwd: Lease\r\nFrom: bob@example.com\r\n\
         Content-Type: multipart/mixed; boundary=\"FWD\"\r\n\r\n\
         --FWD\r\nContent-Type: text/plain\r\n\r\nSee below.\r\n\
         --FWD\r\nContent-Type: message/rfc822\r\n{headers}\r\n{inner}\r\n--FWD--\r\n"
    )
}

#[test]
fn a_forwarded_mail_is_part_of_the_text() {
    let inner = "Subject: Lease\r\nFrom: landlord@example.com\r\n\
         Content-Type: multipart/mixed; boundary=\"IN\"\r\n\r\n\
         --IN\r\nContent-Type: text/html\r\n\r\n<p>The rent is <b>900</b>.</p>\r\n\
         --IN\r\nContent-Type: application/pdf\r\n\r\n%PDF\r\n--IN--";
    let attached = "Content-Disposition: attachment; filename=\"Lease.eml\"\r\n";
    for headers in ["", attached] {
        let mail = forwarded(headers, inner);
        let parsed = EmailParser.parse(mail.as_bytes(), "fwd.eml").unwrap();
        assert_eq!(
            parsed.text.trim_end(),
            "Subject: Fwd: Lease\nFrom: bob@example.com\n\nSee below.\n\n\
             Subject: Lease\nFrom: landlord@example.com\n\nThe rent is 900."
        );
        assert_eq!(parsed.title.as_deref(), Some("Fwd: Lease"));
        assert_eq!(parsed.meta["attachments"], 1, "the PDF inside");
    }
}

#[test]
fn a_forwarded_mail_that_cannot_be_read_costs_only_itself() {
    let broken = forwarded("", " overhang without a header\r\n\r\nlost");
    let parsed = EmailParser.parse(broken.as_bytes(), "fwd.eml").unwrap();
    assert!(parsed.text.ends_with("See below."), "{}", parsed.text);
    assert_eq!(parsed.meta["attachments"], 1);

    let mut nested = "Subject: core\r\n\r\ninnermost".to_owned();
    for _ in 0..200 {
        nested = format!("Content-Type: message/rfc822\r\n\r\n{nested}");
    }
    let parsed = EmailParser.parse(nested.as_bytes(), "deep.eml").unwrap();
    assert!(!parsed.text.contains("innermost"));
}

#[test]
fn eml_body_decode_failures_are_malformed_not_panics() {
    // mailparse is deliberately lenient (robust QP, permissive base64, space-prefixed
    // lines fold into the previous header) — but a message whose FIRST header line
    // starts with a space is a hard error.
    let eml = " this header overhangs a missing fold\r\nSubject: Broken\r\n\r\nbody\r\n";
    let error = EmailParser.parse(eml.as_bytes(), "broken.eml").unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
}

#[test]
fn ics_renders_events_and_skips_valarm_subtrees() {
    // One source line; the RFC-5545 fold is the "\r\n t" in the DESCRIPTION property.
    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:Team & Events\r\n\
         BEGIN:VEVENT\r\nUID:1@example\r\nSUMMARY:Budget review\\, second pass\r\n\
         DTSTART;TZID=America/New_York:20270104T090000\r\n\
         DTEND;TZID=America/New_York:20270104T100000\r\nLOCATION:Room 4\r\n\
         DESCRIPTION:Bring the repor\r\n t drafts and the numbers.\r\n\
         BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\n\
         END:VEVENT\r\nBEGIN:VEVENT\r\nSUMMARY:Standup\r\n\
         DTSTART:20270105T143000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let parsed = EmailParser.parse(ics.as_bytes(), "calendar.ics").unwrap();
    assert_eq!(parsed.title.as_deref(), Some("Team & Events"));
    assert_eq!(parsed.meta["events"], 2);
    let first = parsed.text.split("\n\n").next().unwrap();
    assert_eq!(
        first,
        "Budget review, second pass\nWhen: 20270104T090000\nUntil: 20270104T100000\n\
         Where: Room 4\nBring the report drafts and the numbers.",
        "{first}"
    );
    assert!(
        parsed.text.contains("Standup\nWhen: 20270105T143000Z"),
        "{}",
        parsed.text
    );
    assert!(!parsed.text.contains("DISPLAY"), "{}", parsed.text);
    assert!(!parsed.text.contains("TRIGGER"), "{}", parsed.text);
}

#[test]
fn ics_malformed_and_foreign_inputs_fail_with_parse_errors() {
    // Not a calendar at all: refuses.
    let error = EmailParser.parse(b"hello there", "stuff.ics").unwrap_err();
    assert!(
        matches!(error, Error::Parse(ref e) if e.kind == ParseErrorKind::Malformed),
        "{error:?}"
    );
    // A BEGIN that is not VCALENDAR: Unsupported (foreign payload).
    let error = EmailParser
        .parse(b"BEGIN:VTODO\nEND:VTODO\n", "todo.ics")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Unsupported);
    // Broken component nesting: Malformed.
    let broken = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nEND:VTODO\nEND:VCALENDAR\n";
    let error = EmailParser
        .parse(broken.as_bytes(), "broken.ics")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
    let orphan = "BEGIN:VCALENDAR\nEND:VEVENT\nEND:VCALENDAR\n";
    let error = EmailParser
        .parse(orphan.as_bytes(), "orphan.ics")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
}

#[test]
fn ics_requires_a_vcalendar_root_before_persisting_anything() {
    // Review finding 13: a bare SUMMARY used to parse as an (empty) calendar because
    // any property line cleared the "calendar started" flag.
    let error = EmailParser
        .parse(b"SUMMARY:Phantom calendar\n", "phantom.ics")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Unsupported);

    // BEGIN without the matching END: no record is persisted either.
    let unterminated = "BEGIN:VCALENDAR\nVERSION:2.0\nSUMMARY:Unfinished\n";
    let error = EmailParser
        .parse(unterminated.as_bytes(), "unterminated.ics")
        .unwrap_err();
    assert_eq!(kind_of(&error), ParseErrorKind::Malformed);

    // A valid minimal calendar still parses.
    let minimal = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Minimal\r\nEND:VCALENDAR\r\n";
    let parsed = EmailParser
        .parse(minimal.as_bytes(), "minimal.ics")
        .unwrap();
    assert_eq!(parsed.title.as_deref(), Some("Minimal"));
    assert_eq!(parsed.meta["events"], 0);
}

#[test]
fn claims_eml_and_ics_by_mime_or_extension() {
    assert!(EmailParser.supports("message/rfc822", "eml"));
    assert!(EmailParser.supports("text/calendar", "ICS"));
    assert!(EmailParser.supports("application/octet-stream", "eml"));
    assert!(EmailParser.supports("application/octet-stream", "ics"));
    // A detected rfc822/calendar mime claims the file regardless of extension, but an
    // unknown extension without such a mime does not.
    assert!(EmailParser.supports("message/rfc822", "mbx"));
    assert!(!EmailParser.supports("application/octet-stream", "mbx"));
    assert!(!EmailParser.supports("text/plain", "txt"));

    let mut registry = crate::parse::ParserRegistry::new();
    register(&mut registry);
    for (mime, ext) in KEYS {
        assert!(
            registry.find(mime, ext).is_some(),
            "no parser for ({mime}, {ext})"
        );
    }
}

#[test]
fn ics_lower_case_names_are_read_and_stray_lines_stay_text() {
    let lower = "begin:VCALENDAR\r\nbegin:VEVENT\r\nsummary:Standup\r\n\
         dtstart:20270105T143000Z\r\ndescription:First\r\nend:VEVENT\r\nend:VCALENDAR\r\n";
    let parsed = EmailParser.parse(lower.as_bytes(), "lower.ics").unwrap();
    assert_eq!(parsed.text, "Standup\nWhen: 20270105T143000Z\nFirst");

    let upper = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDESCRIPTION:First\r\n\
         Note: bring laptop\r\nhttps://example.com/a\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let parsed = EmailParser.parse(upper.as_bytes(), "upper.ics").unwrap();
    assert_eq!(
        parsed.text,
        "First\nNote: bring laptop\nhttps://example.com/a"
    );
}
