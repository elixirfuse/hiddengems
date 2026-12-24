//! Pure text helpers for the scribble enhancer (AUD-8): splitting raw shorthand notes,
//! cleaning `<result>`/fence wrappers from model replies, and splitting enhanced Markdown
//! back into logical bullet items for `<earlier>` re-runs.

use crate::rag::prompts::enhance::OUTPUT_STOP;

/// Splits raw shorthand notes into non-empty items, stripping leading list bullets (`- `,
/// `* `, `• `) and preserving order.
pub fn parse_scribbles(raw: &str) -> Vec<String> {
    raw.lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let stripped = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("• "))
                .unwrap_or(trimmed)
                .trim();
            (!stripped.is_empty()).then(|| stripped.to_owned())
        })
        .collect()
}

/// Cleans model output: strips an outer Markdown code fence, removes a leading `<result>`
/// tag, and truncates at the first `</result>` stop marker (case-insensitive).
pub fn clean_enhanced_output(raw: &str) -> String {
    let mut text = raw.trim();
    text = strip_outer_fence(text);
    text = strip_leading_tag(text, "<result>");
    if let Some(pos) = find_ascii_case_insensitive(text, OUTPUT_STOP) {
        text = &text[..pos];
    }
    // Strip a fence that sat inside `<result>...</result>` too.
    strip_outer_fence(text.trim()).trim().to_owned()
}

/// Splits enhanced Markdown into logical bullet items. Lines starting with `* ` or `- `
/// begin a new bullet; indented non-empty continuation lines attach to the current bullet;
/// blank lines are skipped.
pub fn parse_enhanced_bullets(markdown: &str) -> Vec<String> {
    let mut bullets: Vec<String> = Vec::new();
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_bullet = trimmed.starts_with("* ") || trimmed.starts_with("- ");
        let is_indented = line.starts_with(' ') || line.starts_with('\t');
        if is_bullet {
            bullets.push(trimmed.to_owned());
        } else if is_indented && let Some(current) = bullets.last_mut() {
            current.push(' ');
            current.push_str(trimmed);
        } else {
            bullets.push(trimmed.to_owned());
        }
    }
    bullets
}

/// The earlier bullet of each scribble. `old` are the scribbles the bullets were made from: a
/// note is found by its words, because lines move and new ones come in between. Without `old`
/// only the order is known.
pub(super) fn previous_of_each(
    scribbles: &[String],
    old: Option<Vec<String>>,
    bullets: Vec<String>,
) -> Vec<Option<String>> {
    let Some(old) = old else {
        return (0..scribbles.len())
            .map(|i| bullets.get(i).cloned())
            .collect();
    };
    // The model left one out or added one, so nobody knows which is whose.
    if old.len() != bullets.len() {
        return vec![None; scribbles.len()];
    }
    scribbles
        .iter()
        .map(|scribble| old.iter().position(|o| o == scribble))
        .map(|found| found.map(|i| bullets[i].clone()))
        .collect()
}

fn strip_outer_fence(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("```") else {
        return text;
    };
    let Some(first_newline) = rest.find('\n') else {
        return text;
    };
    let body = &rest[first_newline + 1..];
    let Some(end) = body.trim_end().strip_suffix("```") else {
        return text;
    };
    end.trim()
}

fn strip_leading_tag<'a>(text: &'a str, tag: &str) -> &'a str {
    if text.len() >= tag.len()
        && text.is_char_boundary(tag.len())
        && text[..tag.len()].eq_ignore_ascii_case(tag)
    {
        text[tag.len()..].trim_start()
    } else {
        text
    }
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let needle_bytes = needle.as_bytes();
    haystack
        .as_bytes()
        .windows(needle_bytes.len())
        .position(|window| window.eq_ignore_ascii_case(needle_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_scribbles_strips_bullets_and_skips_blanks() {
        let raw = "\n  - PostgreSQL migration  \n* gRPC latency\n\n• Q3 SLO\n   \nplain line\n";
        assert_eq!(
            parse_scribbles(raw),
            vec![
                "PostgreSQL migration",
                "gRPC latency",
                "Q3 SLO",
                "plain line"
            ]
        );
    }

    #[test]
    fn clean_enhanced_output_strips_wrappers_fences_and_trailing_text() {
        let raw = "```markdown\n<RESULT>\n* **DB:** Use PostgreSQL.\n</Result>\nIgnore me.\n```";
        assert_eq!(clean_enhanced_output(raw), "* **DB:** Use PostgreSQL.");

        let inner_fence = "<result>\n```\n* **API:** Keep gRPC.\n```\n</result>";
        assert_eq!(clean_enhanced_output(inner_fence), "* **API:** Keep gRPC.");

        assert_eq!(
            clean_enhanced_output("* **Solo:** No tags."),
            "* **Solo:** No tags."
        );
    }

    #[test]
    fn parse_enhanced_bullets_joins_continuations_and_skips_blanks() {
        let md = "\
* **DB:** Moved to PostgreSQL
  for better indexing.

- **SLO:** Target 99.9% uptime.

Standalone note.
";
        assert_eq!(
            parse_enhanced_bullets(md),
            vec![
                "* **DB:** Moved to PostgreSQL for better indexing.",
                "- **SLO:** Target 99.9% uptime.",
                "Standalone note.",
            ]
        );
    }
}
