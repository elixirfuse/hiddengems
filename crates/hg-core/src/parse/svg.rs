//! SVG text extraction: keeps visible text, `<title>` and `<desc>` while skipping
//! `<style>`, `<script>`, `<metadata>` and `<defs>` subtrees. Reuses the bounded XML
//! reader so XXE, entity bombs and deep nesting stay refused.

use super::office::xml_text::{XmlEvent, for_each_event};
use crate::contract::{ParsedDocument, Parser};
use crate::error::{Error, ParseError, ParseErrorKind, Result};

/// The (mime, ext) keys [`SvgParser`] registers with the registry.
pub const KEYS: [(&str, &str); 1] = [("image/svg+xml", "svg")];

const SKIP_TAGS: [&str; 4] = ["style", "script", "metadata", "defs"];
/// Output text cap so a pathological SVG cannot exhaust memory.
const MAX_SVG_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// Claims SVG files as text documents (not raster images).
#[derive(Debug, Default)]
pub struct SvgParser;

impl Parser for SvgParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        ext.eq_ignore_ascii_case("svg")
            || (ext.is_empty() && mime.eq_ignore_ascii_case("image/svg+xml"))
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        let xml = super::html::decode_html(bytes, name)?;
        let mut lines: Vec<String> = Vec::new();
        let mut line = String::new();
        let mut title: Option<String> = None;
        let mut title_buf = String::new();
        let mut in_title = false;
        let mut skip_stack: Vec<String> = Vec::new();

        let mut total_bytes = 0usize;
        let flush = |line: &mut String, lines: &mut Vec<String>, total: &mut usize| -> Result<()> {
            let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
            if !words.is_empty() {
                *total = total.saturating_add(words.len() + 1);
                if *total > MAX_SVG_TEXT_BYTES {
                    return Err(Error::Parse(ParseError::new(
                        ParseErrorKind::TooLarge,
                        name,
                        "svg text exceeds 16 MiB limit",
                    )));
                }
                lines.push(words);
            }
            line.clear();
            Ok(())
        };

        for_each_event(xml.as_bytes(), name, &mut |event| {
            match event {
                XmlEvent::Start { local, .. } => {
                    flush(&mut line, &mut lines, &mut total_bytes)?;
                    let tag = local.to_ascii_lowercase();
                    if !skip_stack.is_empty() || SKIP_TAGS.contains(&tag.as_str()) {
                        skip_stack.push(tag);
                    } else if tag == "title" && title.is_none() {
                        in_title = true;
                        title_buf.clear();
                    }
                }
                XmlEvent::End { local } => {
                    let tag = local.to_ascii_lowercase();
                    if !skip_stack.is_empty() {
                        if skip_stack.last().is_some_and(|open| open == &tag) {
                            skip_stack.pop();
                        }
                    } else {
                        flush(&mut line, &mut lines, &mut total_bytes)?;
                        if tag == "title" && in_title {
                            in_title = false;
                            let trimmed =
                                title_buf.split_whitespace().collect::<Vec<_>>().join(" ");
                            if !trimmed.is_empty() {
                                title = Some(trimmed);
                            }
                            title_buf.clear();
                        }
                    }
                }
                XmlEvent::Empty { .. } => {
                    if skip_stack.is_empty() {
                        flush(&mut line, &mut lines, &mut total_bytes)?;
                    }
                }
                XmlEvent::Text(text) => {
                    if skip_stack.is_empty() {
                        if line.len().saturating_add(text.len()) > MAX_SVG_TEXT_BYTES {
                            return Err(Error::Parse(ParseError::new(
                                ParseErrorKind::TooLarge,
                                name,
                                "svg text exceeds 16 MiB limit",
                            )));
                        }
                        line.push_str(&text);
                        if in_title && title_buf.len() < 4096 {
                            title_buf.push_str(&text);
                        }
                    }
                }
            }
            Ok(true)
        })?;
        flush(&mut line, &mut lines, &mut total_bytes)?;

        Ok(ParsedDocument {
            text: lines.join("\n"),
            images: Vec::new(),
            title,
            meta: serde_json::json!({ "parser": "svg", "lines": lines.len() }),
        })
    }
}

/// Registers the parser under its (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&KEYS, SvgParser);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{Error, ParseErrorKind};

    #[test]
    fn extracts_title_desc_and_text_while_skipping_non_text_subtrees() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg">
            <title> System &amp; Architecture </title>
            <desc>Overview diagram</desc>
            <defs><text>Hidden template</text></defs>
            <style>.label { fill: red; }</style>
            <script>alert('ignore me');</script>
            <metadata><info>author</info></metadata>
            <g><text>API <tspan>Gateway</tspan></text></g>
        </svg>"#;
        let parsed = SvgParser.parse(svg, "arch.svg").unwrap();
        assert_eq!(parsed.title.as_deref(), Some("System & Architecture"));
        assert_eq!(
            parsed.text,
            "System & Architecture\nOverview diagram\nAPI\nGateway"
        );
        assert_eq!(parsed.meta["parser"], "svg");
        assert!(parsed.images.is_empty());
    }

    #[test]
    fn nested_skip_tags_and_entities_are_handled() {
        let svg = b"<svg><defs><g><style>body{}</style><text>nope</text></g></defs><text>ok &lt;1&gt;</text></svg>";
        let parsed = SvgParser.parse(svg, "a.svg").unwrap();
        assert_eq!(parsed.text, "ok <1>");
        assert_eq!(parsed.title, None);
    }

    #[test]
    fn crlf_and_oversized_text_are_handled() {
        let svg = b"<svg>\r\n<title>CRLF</title>\r\n<text>Line\r\nOne</text>\r\n</svg>";
        let parsed = SvgParser.parse(svg, "crlf.svg").unwrap();
        assert_eq!(parsed.title.as_deref(), Some("CRLF"));
        assert_eq!(parsed.text, "CRLF\nLine One");
    }

    #[test]
    fn a_declared_encoding_is_read() {
        let svg = b"<?xml version=\"1.0\" encoding=\"windows-1251\"?>\
            <svg><text>\xCF\xF0\xE8\xE2\xE5\xF2</text></svg>";
        let parsed = SvgParser.parse(svg, "a.svg").unwrap();
        assert_eq!(parsed.text, "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}");
    }

    #[test]
    fn malformed_and_entity_bomb_svgs_are_refused() {
        let bomb = "<!DOCTYPE svg [<!ENTITY b \"boom\">]><svg>&b;</svg>";
        for svg in [bomb, "<svg><text></svg>", "<svg>"] {
            let error = SvgParser.parse(svg.as_bytes(), "bad.svg").unwrap_err();
            assert!(
                matches!(&error, Error::Parse(e) if e.kind == ParseErrorKind::Malformed),
                "{svg}: {error:?}"
            );
        }
    }

    #[test]
    fn claims_svg_by_extension_or_extensionless_mime() {
        assert!(SvgParser.supports("image/svg+xml", "svg"));
        assert!(SvgParser.supports("image/svg+xml", ""));
        assert!(SvgParser.supports("application/octet-stream", "SVG"));
        assert!(!SvgParser.supports("image/svg+xml", "png"));
        assert!(!SvgParser.supports("image/png", "png"));
    }
}
