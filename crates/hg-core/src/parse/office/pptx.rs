//! pptx text extraction (IDX-12): the `<a:t>` runs of `ppt/slides/slide<N>.xml`, one
//! block per slide in slide-number order, each introduced by `## Slide <N>`, so that a passage
//! says which slide it is from (`slide_count` is its meta key).
//! Titles come from `docProps/core.xml`. Notes slides and shape formatting are not
//! document text and stay out.

use super::core_props;
use super::paragraphs::{ParagraphPlan, extract_paragraphs};
use crate::contract::ParsedDocument;
use crate::error::{Error, ParseError, ParseErrorKind, Result};
use crate::parse::zip_safe::SafeZip;

const PLAN: ParagraphPlan = ParagraphPlan {
    paragraph_ends: &["p"],
    text_within: &["t"],
    breaks: &["br"],
    skip: &["Fallback"], // repeats its `mc:Choice` sibling for old readers
};

/// Parses an already-sniffed, already-open pptx package.
pub(super) fn parse(archive: &mut SafeZip, name: &str) -> Result<ParsedDocument> {
    let slides = slide_numbers(archive);
    if slides.is_empty() {
        return Err(Error::Parse(ParseError::new(
            ParseErrorKind::Malformed,
            name,
            "this presentation has no slides (no `ppt/slides/slide<N>.xml` entries)",
        )));
    }
    let mut blocks = Vec::with_capacity(slides.len());
    for number in &slides {
        let entry = format!("ppt/slides/slide{number}.xml");
        let xml = archive.read(&entry, name)?;
        let paragraphs = extract_paragraphs(&xml, &PLAN, name)?;
        let mut block = format!("## Slide {number}");
        for paragraph in paragraphs {
            block.push('\n');
            block.push_str(&paragraph);
        }
        blocks.push(block);
    }
    let props = core_props::ooxml(archive, name)?;
    let images = crate::parse::embedded_images::extract_from_zip(archive, &["ppt/media/"], name);
    let embedded_images = images.len();
    Ok(ParsedDocument {
        text: blocks.join("\n\n"),
        images,
        title: props.title,
        meta: serde_json::json!({
            "parser": "pptx",
            "slide_count": slides.len(),
            "slides": slides,
            "embedded_images": embedded_images,
            "creator": props.creator,
            "rejected_zip_entries": archive.rejected_entries(),
        }),
    })
}

/// The slide numbers present in the package (presentation order = numeric order of
/// `slide<N>.xml`); a hostile archive cannot smuggle slides in via zip-slip names
/// because the archive never surfaces them.
fn slide_numbers(archive: &SafeZip) -> Vec<usize> {
    const PREFIX: &str = "ppt/slides/slide";
    const SUFFIX: &str = ".xml";
    let mut numbers: Vec<usize> = archive
        .names()
        .iter()
        .filter_map(|name| {
            let number = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
            // `slide10.xml` qualifies; `slide1notes.xml` or a bare `slide.xml` does not.
            if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            number.parse::<usize>().ok()
        })
        .collect();
    numbers.sort_unstable();
    numbers.dedup();
    numbers
}
