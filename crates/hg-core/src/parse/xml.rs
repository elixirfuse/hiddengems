//! XML files: the text between the tags, one line per piece.
//! Attribute values stay out, they are mostly ids, colors and addresses.

use super::office::xml_text::{XmlEvent, for_each_event};
use crate::contract::{ParsedDocument, Parser};
use crate::error::Result;

/// The (mime, ext) keys [`XmlParser`] registers with the registry.
pub const KEYS: [(&str, &str); 2] = [("text/xml", "xml"), ("application/xml", "xml")];

/// Claims xml.
#[derive(Debug, Default)]
pub struct XmlParser;

impl Parser for XmlParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        // `mime_guess` gives these types to dozens of project and settings files too, so the
        // type only counts for a file without an extension.
        ext.eq_ignore_ascii_case("xml")
            || (ext.is_empty() && KEYS.iter().any(|(key, _)| mime.eq_ignore_ascii_case(key)))
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        let xml = super::html::decode_html(bytes, name)?;
        let mut lines: Vec<String> = Vec::new();
        // An entity such as `&amp;` arrives as a piece of its own, so a line ends at a tag.
        let mut line = String::new();
        let mut end = |line: &mut String| {
            let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
            if !words.is_empty() {
                lines.push(words);
            }
            line.clear();
        };
        for_each_event(xml.as_bytes(), name, &mut |event| {
            match event {
                XmlEvent::Text(text) => line.push_str(&text),
                _ => end(&mut line),
            }
            Ok(true)
        })?;
        end(&mut line);
        Ok(ParsedDocument {
            text: lines.join("\n"),
            images: Vec::new(),
            title: None,
            meta: serde_json::json!({ "parser": "xml", "lines": lines.len() }),
        })
    }
}

/// Registers the parser under its (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&KEYS, XmlParser);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{Error, ParseErrorKind};

    #[test]
    fn the_text_between_the_tags_is_kept_and_the_markup_is_not() {
        let xml = "<?xml version=\"1.0\"?><!-- no --><a id=\"x1\">\n <b>Heron &amp; egret</b>\n \
                   <c><![CDATA[by the <canal>]]></c><d/></a>";
        let parsed = XmlParser.parse(xml.as_bytes(), "birds.xml").unwrap();
        assert_eq!(parsed.text, "Heron & egret\nby the <canal>");
    }

    #[test]
    fn older_encodings_are_read() {
        let latin = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>caf\xE9</a>";
        assert_eq!(XmlParser.parse(latin, "a.xml").unwrap().text, "caf\u{e9}");
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-16\"?><a>caf\u{e9}</a>";
        let mut wide = vec![0xFF, 0xFE];
        wide.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(XmlParser.parse(&wide, "a.xml").unwrap().text, "caf\u{e9}");
        let cyrillic =
            b"<?xml version=\"1.0\" encoding=\"windows-1251\"?><a>\xCF\xF0\xE8\xE2\xE5\xF2</a>";
        let word = "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}";
        assert_eq!(XmlParser.parse(cyrillic, "a.xml").unwrap().text, word);
        // Saved as UTF-8 later, with the old declaration left in place.
        let stale = format!("<?xml version=\"1.0\" encoding=\"windows-1251\"?><a>{word}</a>");
        let parsed = XmlParser.parse(stale.as_bytes(), "a.xml").unwrap();
        assert_eq!(parsed.text, word);
    }

    #[test]
    fn entities_of_the_file_itself_and_broken_files_are_refused() {
        let bomb = "<!DOCTYPE a [<!ENTITY b \"boom\">]><a>&b;</a>";
        for xml in [bomb, "<a><b></a>", "<a>"] {
            let error = XmlParser.parse(xml.as_bytes(), "a.xml").unwrap_err();
            assert!(
                matches!(&error, Error::Parse(e) if e.kind == ParseErrorKind::Malformed),
                "{xml}: {error:?}"
            );
        }
    }

    #[test]
    fn project_files_that_are_xml_inside_stay_unclaimed() {
        assert!(XmlParser.supports("text/xml", "xml"));
        assert!(XmlParser.supports("application/xml", ""));
        assert!(!XmlParser.supports("text/xml", "xsd"));
        assert!(!XmlParser.supports("application/xml", "config"));
    }
}
