//! Paragraph-oriented XML text extraction (docx/pptx/odt/odp shapes) on top of the
//! shared [`for_each_event`] mapper: character content inside the configured
//! "text" elements accumulates into a paragraph that flushes when a configured
//! paragraph element closes (or a nested one opens: text boxes sit inside the paragraph
//! that anchors them). OOXML counts `<w:t>` / `<a:t>` runs and ODF everything inside
//! `text:p` / `text:h`; everything else in those documents is formatting. Breaks and
//! tabs are elements, not characters, so they emit the space that keeps words apart.

use super::xml_text::{XmlEvent, for_each_event};
use crate::error::Result;

/// Which elements carry text and which ones bound paragraphs, per format.
pub(super) struct ParagraphPlan {
    /// Local names whose `End` flushes the open paragraph (e.g. `p`, `h`).
    pub paragraph_ends: &'static [&'static str],
    /// Local names inside which character content counts as text.
    pub text_within: &'static [&'static str],
    /// Local names of break/tab elements, self-closing or not: each reads as a space.
    pub breaks: &'static [&'static str],
    /// Local names whose whole subtree is not document text.
    pub skip: &'static [&'static str],
}

/// Extracts paragraphs in document order. Empty paragraphs are dropped; runs of
/// whitespace collapse to single spaces inside a paragraph (the XML pretty-printing
/// newlines real writers sprinkle around must not survive into chunk text).
pub(super) fn extract_paragraphs(
    xml: &[u8],
    plan: &ParagraphPlan,
    input: &str,
) -> Result<Vec<String>> {
    let mut paragraphs = Vec::new();
    let mut current = String::new();
    let mut inside = 0usize; // open text elements
    let mut skipping = 0usize; // open elements of the subtree being skipped
    for_each_event(xml, input, &mut |event| {
        match event {
            XmlEvent::Start { .. } if skipping > 0 => skipping += 1,
            XmlEvent::End { .. } if skipping > 0 => skipping -= 1,
            _ if skipping > 0 => {}
            XmlEvent::Start { local, .. } if plan.skip.contains(&local) => skipping = 1,
            XmlEvent::Start { local, .. } => {
                if plan.paragraph_ends.contains(&local) {
                    flush(&mut current, &mut paragraphs);
                }
                if plan.breaks.contains(&local) {
                    current.push(' ');
                }
                inside += usize::from(plan.text_within.contains(&local));
            }
            XmlEvent::Empty { local, .. } => {
                if plan.breaks.contains(&local) {
                    current.push(' ');
                }
            }
            XmlEvent::End { local } => {
                inside -= usize::from(plan.text_within.contains(&local));
                if plan.paragraph_ends.contains(&local) {
                    flush(&mut current, &mut paragraphs);
                }
            }
            XmlEvent::Text(piece) => {
                if inside > 0 {
                    current.push_str(&piece);
                }
            }
        }
        Ok(true)
    })?;
    // Truncated XML never reaches here: `for_each_event` refuses unclosed elements.
    Ok(paragraphs)
}

/// Closes the open paragraph, dropping it when it holds no text.
fn flush(current: &mut String, paragraphs: &mut Vec<String>) {
    let paragraph = collapse(current);
    if !paragraph.is_empty() {
        paragraphs.push(paragraph);
    }
    current.clear();
}

/// Collapses whitespace runs to single spaces and trims the ends.
fn collapse(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}
