//! Plain-text parser (IDX-2): the decoded bytes are already the text; nothing to strip.

use crate::contract::{ParsedDocument, Parser};
use crate::error::Result;

/// Claims `text/plain` and plain-text markup/data extensions (`.txt`, `.json`, `.rst`,
/// `.adoc`, `.tex`).
#[derive(Debug, Default)]
pub struct TxtParser;

/// The (mime, ext) keys [`TxtParser`] registers with the [`super::ParserRegistry`].
pub const KEYS: [(&str, &str); 6] = [
    ("text/plain", "txt"),
    ("application/json", "json"),
    ("text/x-rst", "rst"),
    ("text/asciidoc", "adoc"),
    ("text/x-tex", "tex"),
    ("application/x-latex", "tex"),
];

impl Parser for TxtParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        mime.eq_ignore_ascii_case("text/plain")
            || KEYS.iter().any(|(key_mime, key_ext)| {
                mime.eq_ignore_ascii_case(key_mime) || ext.eq_ignore_ascii_case(key_ext)
            })
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        let text = super::decode::text(bytes, name)?.into_owned();
        Ok(ParsedDocument {
            text,
            images: Vec::new(),
            title: None,
            meta: serde_json::json!({ "parser": "txt", "input": name }),
        })
    }
}

/// Registers the parser under its (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&KEYS, TxtParser);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_plain_text_and_markup_formats() {
        assert!(TxtParser.supports("text/plain", "txt"));
        assert!(TxtParser.supports("TEXT/PLAIN", "weird"));
        assert!(TxtParser.supports("application/x-other", "txt"));
        for (mime, ext) in [
            ("application/json", "json"),
            ("text/x-rst", "rst"),
            ("text/asciidoc", "adoc"),
            ("text/x-tex", "tex"),
            ("application/x-latex", "tex"),
        ] {
            assert!(TxtParser.supports(mime, ""), "{mime}");
            assert!(TxtParser.supports("application/octet-stream", ext), "{ext}");
        }
        assert!(!TxtParser.supports("text/html", "html"));
        assert!(!TxtParser.supports("application/octet-stream", "bin"));
    }

    #[test]
    fn text_passes_through_with_lossy_utf8() {
        let parsed = TxtParser
            .parse("plain body\nsecond line\n".as_bytes(), "note.txt")
            .unwrap();
        assert_eq!(parsed.text, "plain body\nsecond line\n");
        assert!(parsed.images.is_empty());
        assert_eq!(parsed.title, None);
        // Invalid UTF-8 degrades per byte instead of failing the whole ingest.
        let parsed = TxtParser.parse(&[0x68, 0x69, 0x81], "note.txt").unwrap();
        assert!(parsed.text.contains('\u{fffd}'));
    }
}
