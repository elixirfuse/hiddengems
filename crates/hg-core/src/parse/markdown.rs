//! Markdown parser (IDX-2): strips code-fence markers to plain text while preserving the
//! heading structure: headings stay as body lines, because they are often the words that
//! people search for, and are also reported in `meta.headings` as an ordered list of
//! `{level, text}`.
//!
//! ATX headings (`#`..`######`) only; setext underlines are left as body text.

use crate::contract::{ParsedDocument, Parser};
use crate::error::Result;

/// Claims the markdown mimes and the `.md` family of extensions.
#[derive(Debug, Default)]
pub struct MarkdownParser;

pub const KEYS: [(&str, &str); 4] = [
    ("text/markdown", "md"),
    ("text/markdown", "markdown"),
    ("text/markdown", "mkd"),
    ("text/x-markdown", "md"),
];

/// One ATX heading: `#` count and the heading text, whitespace-trimmed.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Heading {
    pub level: u8,
    pub text: String,
}

impl Parser for MarkdownParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        let mime = mime.to_ascii_lowercase();
        let ext = ext.to_ascii_lowercase();
        matches!(ext.as_str(), "md" | "markdown" | "mkd")
            || (mime == "text/markdown" || mime == "text/x-markdown")
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        let body = super::decode::text(bytes, name)?;
        let mut headings = Vec::new();
        let mut out = Vec::new();
        let mut in_fence = false;
        let mut fence_marker = String::new();

        for line in body.lines() {
            if in_fence {
                // Closing fence: up to 3 leading spaces, at least as many matching chars
                // as the opener, then only optional spaces/tabs (no info string).
                if is_fence_close(line, &fence_marker) {
                    in_fence = false;
                    continue; // drop the fence line itself
                }
                out.push(line); // fenced content stays, as plain text
                continue;
            }
            if let Some(marker) = fence_open(line) {
                in_fence = true;
                fence_marker = marker;
                continue;
            }
            if let Some(heading) = atx_heading(line) {
                headings.push(heading.clone());
                out.push(line); // headings remain as body lines
                continue;
            }
            out.push(line);
        }

        let title = headings
            .iter()
            .find(|heading| heading.level == 1)
            .map(|heading| heading.text.clone());
        let meta = serde_json::json!({
            "parser": "markdown",
            "input": name,
            "headings": headings,
        });
        Ok(ParsedDocument {
            text: out.join("\n"),
            images: Vec::new(),
            title,
            meta,
        })
    }
}

/// Strips at most 3 leading ASCII spaces (CommonMark indentation limit for ATX headings
/// and fenced code blocks). Returns `None` if indented 4+ spaces or by a tab.
fn strip_indent(line: &str) -> Option<&str> {
    let spaces = line.bytes().take_while(|b| *b == b' ').count();
    if spaces > 3 {
        return None;
    }
    Some(&line[spaces..])
}

/// The fence marker (`"```"`, `"~~~"`, longer runs — optionally with an info string), if
/// `line` opens one. Up to 3 leading spaces are allowed; mixing backticks and tildes is not.
fn fence_open(line: &str) -> Option<String> {
    let trimmed = strip_indent(line)?;
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let run = trimmed.chars().take_while(|c| *c == first).count();
    if run < 3 {
        return None;
    }
    // CommonMark: backtick info strings may not contain backticks (prevents inline ```` ```foo``` ````
    // from opening a fence).
    if first == '`' && trimmed[run..].contains('`') {
        return None;
    }
    Some(first.to_string().repeat(run))
}

/// True if `line` closes the fence opened by `marker`: up to 3 leading spaces, at least as
/// many repeated fence characters, followed only by optional spaces or tabs.
fn is_fence_close(line: &str, marker: &str) -> bool {
    let Some(trimmed) = strip_indent(line) else {
        return false;
    };
    let Some(fence_char) = marker.chars().next() else {
        return false;
    };
    let run = trimmed.chars().take_while(|c| *c == fence_char).count();
    run >= marker.len() && trimmed[run..].bytes().all(|b| b == b' ' || b == b'\t')
}

/// An ATX heading (`# Title`), allowing the common optional closing run of `#`s preceded by
/// whitespace (per CommonMark, so `# C#` keeps its `#`).
fn atx_heading(line: &str) -> Option<Heading> {
    let trimmed = strip_indent(line)?;
    let level = trimmed.chars().take_while(|c| *c == '#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let rest = &trimmed[level..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None; // `#hashtag` is not a heading
    }
    let trimmed_rest = rest.trim_matches([' ', '\t']);
    let without_closing = trimmed_rest.trim_end_matches('#');
    let text = if without_closing.len() < trimmed_rest.len()
        && (without_closing.is_empty() || without_closing.ends_with([' ', '\t']))
    {
        without_closing.trim_end_matches([' ', '\t']).to_owned()
    } else {
        trimmed_rest.to_owned()
    };
    Some(Heading {
        level: level as u8,
        text,
    })
}

/// Registers the parser under its (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&KEYS, MarkdownParser);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_are_reported_and_kept_as_body_lines() {
        let body = "# Alpha\nintro text\n\n## Beta\nmore text\n### Gamma nested\n";
        let parsed = MarkdownParser.parse(body.as_bytes(), "doc.md").unwrap();
        assert_eq!(parsed.title.as_deref(), Some("Alpha"));
        let headings: Vec<Heading> =
            serde_json::from_value(parsed.meta["headings"].clone()).unwrap();
        assert_eq!(
            headings,
            vec![
                Heading {
                    level: 1,
                    text: "Alpha".into()
                },
                Heading {
                    level: 2,
                    text: "Beta".into()
                },
                Heading {
                    level: 3,
                    text: "Gamma nested".into()
                },
            ]
        );
        assert!(parsed.text.contains("# Alpha"));
        assert!(parsed.text.contains("### Gamma nested"));
    }

    #[test]
    fn code_fences_are_stripped_but_their_content_stays() {
        let body = "before\n```rust\nfn main() {}\n# not a heading\n```\n# After\n";
        let parsed = MarkdownParser.parse(body.as_bytes(), "doc.md").unwrap();
        assert!(!parsed.text.contains("```"), "{}", parsed.text);
        assert!(parsed.text.contains("fn main() {}"));
        // `#` inside the fence must not become a heading.
        let headings = parsed.meta["headings"].as_array().unwrap();
        assert_eq!(headings.len(), 1, "only `# After`: {headings:?}");
        assert_eq!(headings[0]["text"], "After");
    }

    #[test]
    fn hashtag_lookalikes_and_setext_are_left_alone() {
        let body = "#hashtag\nnot # heading\ntitle setext\n=====\n";
        let parsed = MarkdownParser.parse(body.as_bytes(), "doc.md").unwrap();
        assert!(parsed.meta["headings"].as_array().unwrap().is_empty());
        assert!(parsed.title.is_none());
        assert!(parsed.text.contains("#hashtag"));
        assert!(parsed.text.contains("====="));
    }

    #[test]
    fn claim_rules_and_tilde_fences() {
        assert!(MarkdownParser.supports("text/markdown", "md"));
        assert!(MarkdownParser.supports("text/markdown", "markdown"));
        assert!(MarkdownParser.supports("text/x-markdown", "mkd"));
        // The extension routes even when the detected mime disagrees.
        assert!(MarkdownParser.supports("text/html", "md"));
        assert!(!MarkdownParser.supports("text/plain", "txt"));
        assert!(!MarkdownParser.supports("application/json", "json"));

        let body = "~~~\ntilde fence\n~~~\n";
        let parsed = MarkdownParser.parse(body.as_bytes(), "doc.md").unwrap();
        assert!(!parsed.text.contains("~~~"));
        assert!(parsed.text.contains("tilde fence"));
    }

    #[test]
    fn atx_closing_hashes_require_preceding_whitespace_and_tabs_are_accepted() {
        let body = "# C#\n##\tTabbed Heading\n### With closing ###\n";
        let parsed = MarkdownParser.parse(body.as_bytes(), "doc.md").unwrap();
        let headings: Vec<Heading> =
            serde_json::from_value(parsed.meta["headings"].clone()).unwrap();
        assert_eq!(
            headings,
            vec![
                Heading {
                    level: 1,
                    text: "C#".into()
                },
                Heading {
                    level: 2,
                    text: "Tabbed Heading".into()
                },
                Heading {
                    level: 3,
                    text: "With closing".into()
                },
            ]
        );
    }

    #[test]
    fn fence_matching_enforces_indent_and_no_trailing_info_string() {
        let body = "```\ninside\n```not-a-close\n    ```\n# still inside\n```\n# Outside\n";
        let parsed = MarkdownParser.parse(body.as_bytes(), "doc.md").unwrap();
        assert!(parsed.text.contains("```not-a-close"));
        assert!(parsed.text.contains("    ```"));
        let headings: Vec<Heading> =
            serde_json::from_value(parsed.meta["headings"].clone()).unwrap();
        assert_eq!(
            headings,
            vec![Heading {
                level: 1,
                text: "Outside".into()
            }]
        );
    }

    #[test]
    fn inline_triple_backticks_do_not_open_a_fence() {
        let body = "```code```\n# Real Heading\n";
        let parsed = MarkdownParser.parse(body.as_bytes(), "doc.md").unwrap();
        assert!(parsed.text.contains("```code```"));
        assert_eq!(parsed.title.as_deref(), Some("Real Heading"));
    }
}
