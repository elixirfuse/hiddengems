//! docx text extraction (IDX-12): `<w:t>` runs inside `<w:p>` paragraphs of
//! `word/document.xml`, one output line per paragraph. Titles come from
//! `docProps/core.xml` (`dc:title`) when the
//! writer recorded one. The package itself is bounded through
//! [`crate::parse::zip_safe`]; `<w:tab/>`/`<w:br/>` read as a space. Footnotes, endnotes and
//! comments live in parts of their own and follow the body, each under a separator line.

use super::core_props;
use super::paragraphs::{ParagraphPlan, extract_paragraphs};
use super::xml_text::{XmlEvent, for_each_event};
use crate::contract::ParsedDocument;
use crate::error::{Error, ParseError, ParseErrorKind, Result};
use crate::parse::zip_safe::SafeZip;

/// The one mandatory content part of the package, under its usual name. Without it (and
/// without another name for it in the content types) the input is a zip that is not a docx
/// (foreign payload -> `Unsupported`).
const DOCUMENT_XML: &str = "word/document.xml";

/// The optional parts with text, and the name each gets in the separator line.
const NOTES: [(&str, &str); 3] = [
    ("word/footnotes.xml", "Footnotes"),
    ("word/endnotes.xml", "Endnotes"),
    ("word/comments.xml", "Comments"),
];

const PLAN: ParagraphPlan = ParagraphPlan {
    paragraph_ends: &["p"],
    text_within: &["t"],
    breaks: &["br", "tab", "cr"],
    // `mc:Fallback` repeats its `mc:Choice` sibling for old readers (every text box);
    // `w:moveFrom` is the tracked-changes origin of text that also sits at `w:moveTo`.
    skip: &["Fallback", "moveFrom"],
};

/// Parses an already-sniffed, already-open docx package.
pub(super) fn parse(archive: &mut SafeZip, name: &str) -> Result<ParsedDocument> {
    // Microsoft 365 also writes `word/document2.xml` with `word/footnotes2.xml` and so on.
    let renamed = !archive.contains(DOCUMENT_XML);
    let document = match renamed {
        true => part_of_type(archive, "document.main", name)?,
        false => Some(DOCUMENT_XML.to_owned()),
    };
    let Some(document) = document else {
        return Err(Error::Parse(ParseError::new(
            ParseErrorKind::Unsupported,
            name,
            "not a docx package (no `word/document.xml` entry)",
        )));
    };
    let xml = archive.read(&document, name)?;
    let paragraphs = extract_paragraphs(&xml, &PLAN, name)?;
    let mut text = paragraphs.join("\n");
    for (part, title) in NOTES {
        let part = match renamed {
            true => part_of_type(archive, &title.to_ascii_lowercase(), name)?,
            false => Some(part.to_owned()).filter(|part| archive.contains(part)),
        };
        let Some(part) = part else { continue };
        let notes = extract_paragraphs(&archive.read(&part, name)?, &PLAN, name)?;
        if notes.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&format!("--- {title}\n{}", notes.join("\n")));
    }
    let props = core_props::ooxml(archive, name)?;
    let images = crate::parse::embedded_images::extract_from_zip(archive, &["word/media/"], name);
    let embedded_images = images.len();
    Ok(ParsedDocument {
        text,
        images,
        title: props.title,
        meta: serde_json::json!({
            "parser": "docx",
            "paragraphs": paragraphs.len(),
            "embedded_images": embedded_images,
            "creator": props.creator,
            "rejected_zip_entries": archive.rejected_entries(),
        }),
    })
}

/// The entry that `[Content_Types].xml` declares as WordprocessingML `kind`.
fn part_of_type(archive: &mut SafeZip, kind: &str, name: &str) -> Result<Option<String>> {
    const CONTENT_TYPES: &str = "[Content_Types].xml";
    if !archive.contains(CONTENT_TYPES) {
        return Ok(None);
    }
    let wanted = format!("wordprocessingml.{kind}+xml");
    let mut found = None;
    for_each_event(&archive.read(CONTENT_TYPES, name)?, name, &mut |event| {
        if let XmlEvent::Start { local, attrs } | XmlEvent::Empty { local, attrs } = event
            && local == "Override"
        {
            let pick = |wanted: &str| attrs.iter().find(|(key, _)| key == wanted);
            if pick("ContentType").is_some_and(|(_, value)| value.ends_with(&wanted)) {
                found = pick("PartName").map(|(_, part)| part.trim_start_matches('/').to_owned());
            }
        }
        Ok(found.is_none())
    })?;
    Ok(found.filter(|part| archive.contains(part)))
}
