//! Subtitle parsers (IDX-12): SRT and WebVTT, hand-rolled. Cue blocks are split on blank
//! lines, the ordinal and timestamp
//! lines are dropped, and the cue text lines become the document in cue order — one
//! cue per paragraph, the cue count recorded in `meta` (segments keep their playback
//! order without carrying timestamp noise into the embedding space). WebVTT tags go too,
//! except that the name of a speaker is kept. Malformed inputs
//! refuse: a cue block without a `-->` timing line is `Malformed`, a VTT without the
//! `WEBVTT` signature is `Unsupported` — never a panic.

use crate::contract::{ParsedDocument, Parser};
use crate::error::{Error, ParseError, ParseErrorKind, Result};

/// The (mime, ext) keys [`SubtitleParser`] registers with the registry.
pub const KEYS: [(&str, &str); 2] = [("application/x-subrip", "srt"), ("text/vtt", "vtt")];

/// Claims srt and vtt.
#[derive(Debug, Default)]
pub struct SubtitleParser;

impl Parser for SubtitleParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        let mime = mime.to_ascii_lowercase();
        let ext = ext.to_ascii_lowercase();
        matches!(ext.as_str(), "srt" | "vtt")
            || mime == "application/x-subrip"
            || mime == "text/vtt"
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        let text = crate::parse::decode::text(bytes, name)?;
        match crate::parse::ParserRegistry::extension_of(name).as_str() {
            "srt" => parse_srt(&text, name),
            "vtt" => parse_vtt(&text, name),
            _ => Err(Error::Parse(ParseError::unsupported(
                name,
                "unknown subtitle extension",
                "",
            ))),
        }
    }
}

/// The cue texts of blank-line-separated blocks, in order. A block without a timing line
/// belongs to the cue before it: the text of a cue may contain a blank line, and strict
/// readers would lose the rest of the file over it (RV-30). `skip` gets a block and
/// whether it comes before the first cue, and says if it is something other than text. Without any cue the file is `Malformed`: subtitles without cues carry no text at
/// all, and refusing beats indexing an empty document.
fn cues(text: &str, name: &str, skip: fn(&[&str], bool) -> bool) -> Result<Vec<String>> {
    let mut blocks: Vec<Vec<&str>> = vec![Vec::new()];
    for line in text.lines() {
        if line.trim().is_empty() {
            blocks.push(Vec::new());
        } else if let Some(block) = blocks.last_mut() {
            block.push(line);
        }
    }
    let mut cues: Vec<String> = Vec::new();
    for block in blocks.iter().filter(|block| !block.is_empty()) {
        if let Some(timestamp) = timestamp_line(block) {
            cues.push(cue_text(&block[timestamp + 1..]));
        } else if skip(block, cues.is_empty()) {
            continue;
        } else if let Some(cue) = cues.last_mut() {
            if !cue.is_empty() {
                cue.push('\n');
            }
            cue.push_str(&cue_text(block));
        } else {
            return Err(Error::Parse(ParseError::malformed(
                name,
                format!("text before the first `-->` timing line: `{}`", block[0]),
            )));
        }
    }
    if cues.is_empty() {
        return Err(Error::Parse(ParseError::malformed(
            name,
            "no subtitle cues found (no `-->` timing lines)",
        )));
    }
    Ok(cues)
}

/// The index of a block's timestamp line (`00:00:01,000 --> 00:00:03,000`), if any.
fn timestamp_line(block: &[&str]) -> Option<usize> {
    block.iter().position(|line| line.contains("-->"))
}

/// The lines after the timestamp, verbatim. Numeric lines are dialogue too (review finding
/// 14: a cue reading `2026` was dropped because the first numeric line was mistaken for a
/// duplicated cue ordinal; SRT/VTT ordinals sit BEFORE the timestamp line, so nothing after
/// it can be one).
fn cue_text(lines: &[&str]) -> String {
    let lines: Vec<&str> = lines.iter().map(|line| line.trim_end()).collect();
    lines.join("\n").trim().to_owned()
}

fn parse_srt(text: &str, name: &str) -> Result<ParsedDocument> {
    let cues = cues(text, name, |_, _| false)?;
    Ok(as_document(&cues, "srt", name))
}

fn parse_vtt(text: &str, name: &str) -> Result<ParsedDocument> {
    let bom_stripped = text.trim_start_matches('\u{FEFF}');
    if !bom_stripped.starts_with("WEBVTT") {
        return Err(Error::Parse(ParseError::new(
            ParseErrorKind::Unsupported,
            name,
            "not a vtt file (no WEBVTT signature)",
        )));
    }
    // Everything before the first timed block is the header region: the signature line,
    // metadata, and NOTE/STYLE/REGION blocks. Those three may legally follow cues too.
    let cues = cues(bom_stripped, name, |block, in_header| {
        let keyword = block[0].split_ascii_whitespace().next().unwrap_or("");
        in_header || matches!(keyword, "NOTE" | "STYLE" | "REGION")
    })?;
    let cues: Vec<String> = cues.iter().map(|cue| without_markup(cue)).collect();
    Ok(as_document(&cues, "vtt", name))
}

/// The text of a WebVTT cue without tags and escapes. A voice tag (`<v Ada>`) names who is
/// speaking, which is worth finding, so it becomes `Ada: ` at the start of a line.
fn without_markup(cue: &str) -> String {
    let mut text = String::with_capacity(cue.len());
    let mut rest = cue;
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        rest = &rest[start..];
        // `3 < 4` is not valid here, but people write it.
        let is_tag = |c: char| c.is_ascii_alphanumeric() || c == '/';
        if !rest[1..].starts_with(is_tag) {
            text.push('<');
            rest = &rest[1..];
            continue;
        }
        let Some(end) = rest.find('>') else {
            break;
        };
        if let Some((kind, speaker)) = rest[1..end].split_once(char::is_whitespace)
            && kind.split('.').next() == Some("v")
            && !speaker.trim().is_empty()
        {
            text.truncate(text.trim_end().len());
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(speaker.trim());
            text.push_str(": ");
        }
        rest = &rest[end + 1..];
    }
    text.push_str(rest);
    // `&amp;` last: `&amp;lt;` stands for the text `&lt;`.
    for (escape, plain) in [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&nbsp;", " "),
        ("&lrm;", ""),
        ("&rlm;", ""),
        ("&amp;", "&"),
    ] {
        if text.contains(escape) {
            text = text.replace(escape, plain);
        }
    }
    text.trim().to_owned()
}

fn as_document(cues: &[String], kind: &str, name: &str) -> ParsedDocument {
    let text = cues.join("\n\n");
    ParsedDocument {
        text,
        images: Vec::new(),
        title: None,
        meta: serde_json::json!({
            "parser": kind,
            "cues": cues.len(),
            "input": name,
        }),
    }
}

/// Registers the parser under its (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&KEYS, SubtitleParser);
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::error::Error;

    fn kind_of(error: &Error) -> ParseErrorKind {
        match error {
            Error::Parse(parse) => parse.kind,
            other => panic!("expected a parse error, got {other:?}"),
        }
    }

    const SRT: &str = "1\r\n00:00:01,000 --> 00:00:03,500\r\nHello there.\r\n\r\n2\r\n00:00:04,000 --> 00:00:06,000\r\nSecond cue,\r\nnow with two lines.\r\n";

    #[test]
    fn srt_cues_keep_text_and_order_without_timestamps() {
        let parsed = SubtitleParser.parse(SRT.as_bytes(), "talk.srt").unwrap();
        assert_eq!(
            parsed.text,
            "Hello there.\n\nSecond cue,\nnow with two lines."
        );
        assert_eq!(parsed.title, None);
        assert_eq!(parsed.meta["parser"], "srt");
        assert_eq!(parsed.meta["cues"], 2);
    }

    #[test]
    fn vtt_keeps_cues_and_skips_note_blocks() {
        let vtt = "WEBVTT - the title\r\n\
             \r\n\
             NOTE this is a comment\r\nspanning lines.\r\n\
             \r\n\
             intro-cue\r\n00:00.000 --> 00:02.000 align:start\r\nOpening words.\r\n\
             \r\n\
             00:03.500 --> 00:05.000\r\nClosing words.\r\n\
             \r\n\
             NOTE\r\nA trailing note block is legal.\r\n";
        let parsed = SubtitleParser.parse(vtt.as_bytes(), "talk.vtt").unwrap();
        assert_eq!(parsed.text, "Opening words.\n\nClosing words.");
        assert_eq!(parsed.meta["parser"], "vtt");
        assert_eq!(parsed.meta["cues"], 2);
    }

    #[test]
    fn malformed_subtitles_fail_with_parse_errors() {
        // SRT block with no timing line.
        let junk = "1\r\nno timing here\r\ntext\r\n";
        let error = SubtitleParser
            .parse(junk.as_bytes(), "junk.srt")
            .unwrap_err();
        assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
        // VTT without the signature.
        let error = SubtitleParser.parse(SRT.as_bytes(), "bad.vtt").unwrap_err();
        assert_eq!(kind_of(&error), ParseErrorKind::Unsupported);
        // A vtt whose blocks are all junk (after the signature).
        let no_cues = "WEBVTT\r\n\r\nnothing anywhere\r\n";
        let error = SubtitleParser
            .parse(no_cues.as_bytes(), "empty.vtt")
            .unwrap_err();
        assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
        // Non-cue junk in an srt file: Malformed, not a panic.
        let error = SubtitleParser
            .parse(b"\xff\xfe garbage", "bin.srt")
            .unwrap_err();
        assert_eq!(kind_of(&error), ParseErrorKind::Malformed);
    }

    #[test]
    fn numeric_cue_text_stays_dialogue_in_both_formats() {
        // Review finding 14: a cue whose only line is a number (a year, a count) used
        // to vanish because numeric text after the timestamp was mistaken for a
        // duplicated cue ordinal.
        let srt = "1\n00:00:01,000 --> 00:00:03,000\n2026\n";
        let parsed = SubtitleParser.parse(srt.as_bytes(), "year.srt").unwrap();
        assert_eq!(parsed.text, "2026", "{}", parsed.text);
        assert_eq!(parsed.meta["cues"], 1);

        let vtt = "WEBVTT\n\nintro\n00:01.000 --> 00:02.000\n2026\n";
        let parsed = SubtitleParser.parse(vtt.as_bytes(), "year.vtt").unwrap();
        assert_eq!(parsed.text, "2026", "{}", parsed.text);
        assert_eq!(parsed.meta["cues"], 1);

        // Mixed cues keep their numeric lines in position.
        let srt = "1\n00:00:01,000 --> 00:00:03,000\nCue one.\n\n\
                   2\n00:00:04,000 --> 00:00:06,000\n2026\nmore text\n";
        let parsed = SubtitleParser.parse(srt.as_bytes(), "mix.srt").unwrap();
        assert_eq!(parsed.text, "Cue one.\n\n2026\nmore text");
    }

    #[test]
    fn vtt_markup_becomes_plain_text_with_speakers() {
        // As Teams and Zoom write a meeting.
        let vtt = "WEBVTT\n\n\
             00:01.000 --> 00:02.000\n<v Ada Lovelace>The budget is &lt; 5k &amp; final.</v>\n\n\
             00:02.000 --> 00:03.000\n<v.loud Bob>Agreed.</v> <v Ada Lovelace>Good.</v>\n\n\
             00:03.000 --> 00:04.000\n<00:03.200><c.yellow>Two</c> <i>styled</i>\nlines&nbsp;here\n\n\
             00:04.000 --> 00:05.000\nif 3 < 4 or 5 > 4, &amp;lt; stays\n";
        let parsed = SubtitleParser.parse(vtt.as_bytes(), "meeting.vtt").unwrap();
        assert_eq!(
            parsed.text,
            "Ada Lovelace: The budget is < 5k & final.\n\n\
             Bob: Agreed.\nAda Lovelace: Good.\n\n\
             Two styled\nlines here\n\n\
             if 3 < 4 or 5 > 4, &lt; stays"
        );
    }

    #[test]
    fn unfinished_vtt_tags_stay_text_and_cost_little() {
        assert_eq!(without_markup("a <b c"), "a <b c");
        let endless = "<a".repeat(2_000_000);
        assert_eq!(without_markup(&endless), endless);
    }

    #[test]
    fn claims_srt_and_vtt_by_mime_or_extension() {
        assert!(SubtitleParser.supports("application/x-subrip", "srt"));
        assert!(SubtitleParser.supports("text/vtt", "VTT"));
        assert!(SubtitleParser.supports("application/octet-stream", "srt"));
        assert!(!SubtitleParser.supports("text/plain", "txt"));
        assert!(!SubtitleParser.supports("text/x-ssa", "ass"));

        let mut registry = crate::parse::ParserRegistry::new();
        register(&mut registry);
        for (mime, ext) in KEYS {
            assert!(
                registry.find(mime, ext).is_some(),
                "no parser for ({mime}, {ext})"
            );
        }
    }
}
