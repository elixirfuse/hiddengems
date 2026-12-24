//! Finds a passage inside a document's text. Chunks are rebuilt from tokens, so their
//! spacing can differ from the original; matching ignores whitespace.

use serde::Serialize;

/// Text sent on each side of a passage. A whole book would stall the page for words
/// nobody scrolls to.
const CONTEXT_CHARS: usize = 20_000;

#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Passage {
    before: String,
    hit: String,
    after: String,
    /// Text exists beyond what `before` and `after` carry.
    cut_before: bool,
    cut_after: bool,
}

/// `text` without whitespace, for comparison only.
pub fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// `marks`, sentences in reading order, narrow the highlight to the part of `wanted` that
/// matters. They are looked for there only: the same words elsewhere are not the source.
pub fn around(content: &str, wanted: Option<&str>, marks: &[String]) -> Passage {
    let (start, end) = match wanted.filter(|text| !text.trim().is_empty()) {
        None => (0, 0),
        Some(wanted) => match find(content, wanted) {
            Some((start, end)) => find(&content[start..end], &marks.concat())
                .map_or((start, end), |(from, to)| (start + from, start + to)),
            // The index holds words the stored text lacks (OCR): show those alone
            // instead of pointing at the wrong place.
            None => {
                return Passage {
                    hit: wanted.trim().to_owned(),
                    ..Passage::default()
                };
            }
        },
    };
    let from = back(content, start, CONTEXT_CHARS);
    let to = forward(content, end, CONTEXT_CHARS);
    Passage {
        before: content[from..start].to_owned(),
        hit: content[start..end].to_owned(),
        after: content[end..to].to_owned(),
        cut_before: from > 0,
        cut_after: to < content.len(),
    }
}

/// The byte range of `wanted` in `content`, ignoring whitespace on both sides.
fn find(content: &str, wanted: &str) -> Option<(usize, usize)> {
    let needle = squeeze(wanted);
    if needle.is_empty() {
        return None;
    }
    let mut squeezed = String::new();
    // One byte offset per character in `squeezed`, avoiding 8x per-byte expansion.
    let mut origin = Vec::new();
    for (at, c) in content.char_indices().filter(|(_, c)| !c.is_whitespace()) {
        squeezed.push(c);
        origin.push(at);
    }
    let first_byte = squeezed.find(&needle)?;
    let first_char = squeezed[..first_byte].chars().count();
    let needle_chars = needle.chars().count();
    let last = origin[first_char + needle_chars - 1];
    let last_len = content[last..].chars().next().map_or(0, char::len_utf8);
    Some((origin[first_char], last + last_len))
}

fn back(content: &str, from: usize, chars: usize) -> usize {
    content[..from]
        .char_indices()
        .rev()
        .take(chars)
        .last()
        .map_or(from, |(at, _)| at)
}

fn forward(content: &str, from: usize, chars: usize) -> usize {
    content[from..]
        .char_indices()
        .nth(chars)
        .map_or(content.len(), |(at, _)| from + at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_passage_whose_spacing_changed() {
        let found = around(
            "Intro.\n\nThe café\n  opens at nine. End.",
            Some("The café opens at nine."),
            &[],
        );
        assert_eq!(found.before, "Intro.\n\n");
        assert_eq!(found.hit, "The café\n  opens at nine.");
        assert_eq!(found.after, " End.");
        assert!(!found.cut_before && !found.cut_after);
    }

    #[test]
    fn a_mark_is_found_inside_its_passage_only() {
        let content = "Rent is due. Notes. The deposit is two months.  Rent is due. End.";
        let passage = Some("The deposit is two months. Rent is due.");
        let found = around(content, passage, &["Rent is due.".into()]);
        assert_eq!(found.hit, "Rent is due.");
        assert!(found.before.ends_with("two months.  "));
        let missing = around(content, passage, &["not there".into()]);
        assert_eq!(missing.hit, "The deposit is two months.  Rent is due.");
    }

    #[test]
    fn shows_the_words_alone_when_they_are_not_in_the_text() {
        let found = around("something else", Some("read from a scan"), &[]);
        assert_eq!(found.hit, "read from a scan");
        assert!(found.before.is_empty() && found.after.is_empty());
    }

    #[test]
    fn long_documents_are_cut_on_character_boundaries() {
        let content = format!("{}needle{}", "é".repeat(30_000), "ü".repeat(30_000));
        let found = around(&content, Some("needle"), &[]);
        assert_eq!(found.before.chars().count(), CONTEXT_CHARS);
        assert_eq!(found.after.chars().count(), CONTEXT_CHARS);
        assert!(found.cut_before && found.cut_after);
    }

    #[test]
    fn without_a_passage_it_starts_at_the_top() {
        let found = around("abc", None, &[]);
        assert_eq!((found.hit.as_str(), found.after.as_str()), ("", "abc"));
        assert_eq!(around("", None, &[]), Passage::default());
    }
}
