//! HTML text extraction (IDX-2).
//!
//! Parses with `html5ever` (the maintained browser-grade HTML5 parser, so entities and
//! malformed markup are handled by the spec algorithm) over the `markup5ever_rcdom` DOM,
//! then walks the tree: `script`/`style`/`template`/`head` are dropped, block-level
//! elements introduce line breaks, `<br>` becomes a newline, runs of blank space collapse
//! to at most one blank line. The `<title>` becomes [`ParsedDocument::title`].
//!
//! [`extract`] is the shared entry for epub chapters and html mail bodies. The DOM is
//! bounded while it grows ([`dom`]) and walked with an explicit stack, because nesting
//! depth is the input's choice and a stack overflow aborts the process.

mod charset;
mod dom;
mod xhtml;

pub(in crate::parse) use charset::decode_html;
pub(in crate::parse) use dom::NodeBudget;

use html5ever::{LocalName, local_name};
use markup5ever_rcdom::{Handle, NodeData};

use crate::contract::{ParsedDocument, Parser};
use crate::error::Result;

/// Claims the HTML mimes and the `.html` family of extensions.
#[derive(Debug, Default)]
pub struct HtmlParser;

pub const KEYS: [(&str, &str); 4] = [
    ("text/html", "html"),
    ("text/html", "htm"),
    ("application/xhtml+xml", "xhtml"),
    ("application/xhtml+xml", "html"),
];

/// Elements whose entire subtree is not document text. (`head` is walked for its
/// `<title>` child, then skipped otherwise.)
const SKIP: [LocalName; 4] = [
    local_name!("script"),
    local_name!("style"),
    local_name!("template"),
    local_name!("noscript"),
];

/// Block-level elements: their boundaries become line breaks in the extracted text.
const BLOCK: [LocalName; 39] = [
    local_name!("p"),
    local_name!("div"),
    local_name!("section"),
    local_name!("article"),
    local_name!("header"),
    local_name!("footer"),
    local_name!("main"),
    local_name!("nav"),
    local_name!("aside"),
    local_name!("figure"),
    local_name!("figcaption"),
    local_name!("h1"),
    local_name!("h2"),
    local_name!("h3"),
    local_name!("h4"),
    local_name!("h5"),
    local_name!("h6"),
    local_name!("ul"),
    local_name!("ol"),
    local_name!("li"),
    local_name!("dt"),
    local_name!("dd"),
    local_name!("table"),
    local_name!("tr"),
    local_name!("td"),
    local_name!("th"),
    local_name!("pre"),
    local_name!("blockquote"),
    local_name!("hr"),
    local_name!("address"),
    local_name!("caption"),
    local_name!("details"),
    local_name!("summary"),
    local_name!("dl"),
    local_name!("fieldset"),
    local_name!("legend"),
    local_name!("form"),
    local_name!("optgroup"),
    local_name!("option"),
];

impl Parser for HtmlParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        let mime = mime.to_ascii_lowercase();
        let ext = ext.to_ascii_lowercase();
        matches!(ext.as_str(), "html" | "htm" | "xhtml")
            || (mime == "text/html" || mime == "application/xhtml+xml")
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        let html = decode_html(bytes, name)?;
        let xhtml = super::ParserRegistry::extension_of(name) == "xhtml";
        let page = extract(&html, xhtml, &mut NodeBudget::default(), name)?;
        Ok(ParsedDocument {
            text: page.text,
            images: Vec::new(),
            title: page.title,
            meta: serde_json::json!({ "parser": "html", "input": name }),
        })
    }
}

/// The text layer of one html document.
pub(in crate::parse) struct Page {
    pub text: String,
    pub title: Option<String>,
}

/// Extracts the text and title of `html`; `xhtml` input may self-close any element.
pub(in crate::parse) fn extract(
    html: &str,
    xhtml: bool,
    budget: &mut NodeBudget,
    name: &str,
) -> Result<Page> {
    let dom = if xhtml {
        dom::parse(&xhtml::expand_self_closing(html), budget, name)?
    } else {
        dom::parse(html, budget, name)?
    };
    let mut extracted = Extracted::default();
    walk(&dom.document, &mut extracted);
    Ok(Page {
        text: normalize(&extracted.parts),
        title: extracted.title,
    })
}

/// Registers the parser under its (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&KEYS, HtmlParser);
}

/// What the DOM walk accumulates: text pieces and the `<title>` when present.
#[derive(Default)]
struct Extracted {
    parts: Vec<String>,
    title: Option<String>,
}

/// One pending step of the walk.
enum Step {
    Visit(Handle),
    /// The line break that closes a block element.
    Break,
}

fn walk(document: &Handle, out: &mut Extracted) {
    let mut steps = vec![Step::Visit(document.clone())];
    while let Some(step) = steps.pop() {
        let Step::Visit(handle) = step else {
            out.parts.push("\n".into());
            continue;
        };
        match &handle.data {
            NodeData::Text { contents } => {
                // Kept raw: whitespace runs (including the newlines the DOM inserts) are
                // collapsed once, in [`normalize`], so inline text keeps its separators.
                out.parts.push(contents.borrow().to_string());
                continue;
            }
            NodeData::Element { name, .. } => {
                // Non-<head> <title> (e.g. inline SVG icon labels) is not body text.
                if SKIP.contains(&name.local) || name.local == local_name!("title") {
                    continue;
                }
                if name.local == local_name!("head") {
                    // Only the document `<title>` matters inside head; everything else
                    // is metadata.
                    if out.title.is_none() {
                        out.title = title_of(&handle);
                    }
                    continue;
                }
                if name.local == local_name!("br") {
                    out.parts.push("\n".into());
                    continue;
                }
                if BLOCK.contains(&name.local) {
                    out.parts.push("\n".into());
                    steps.push(Step::Break);
                }
            }
            _ => {}
        }
        // Reversed, so the first child is the next step.
        steps.extend(
            handle
                .children
                .borrow()
                .iter()
                .rev()
                .cloned()
                .map(Step::Visit),
        );
    }
}

/// The text of the first `<title>` child of `head`.
fn title_of(head: &Handle) -> Option<String> {
    let children = head.children.borrow();
    children.iter().find_map(|child| match &child.data {
        NodeData::Element { name, .. } if name.local == local_name!("title") => {
            Some(text_of(child))
        }
        _ => None,
    })
}

/// The concatenated text directly under `handle` (for `<title>`).
fn text_of(handle: &Handle) -> String {
    handle
        .children
        .borrow()
        .iter()
        .filter_map(|child| match &child.data {
            NodeData::Text { contents } => Some(contents.borrow().to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
        .trim()
        .to_owned()
}

/// Joins the pieces and collapses the whitespace: multiple spaces become one, trailing
/// spaces before newlines are removed, and runs of newlines become a single blank line.
fn normalize(parts: &[String]) -> String {
    let mut out = String::with_capacity(parts.iter().map(|p| p.len() + 1).sum());
    for part in parts {
        out.push_str(part);
    }
    let mut normalized = String::with_capacity(out.len());
    let mut spaces = 0usize;
    let mut newlines = 0usize;
    for c in out.chars() {
        match c {
            '\n' => {
                while normalized.ends_with(' ') {
                    normalized.pop();
                }
                spaces = 0;
                newlines += 1;
                // The first newline of a run is a line break, the second is the blank
                // line between paragraphs; anything more collapses away.
                if newlines <= 2 {
                    normalized.push('\n');
                }
            }
            ' ' | '\t' | '\r' if newlines > 0 => {}
            ' ' | '\t' | '\r' => {
                spaces += 1;
                if spaces == 1 {
                    normalized.push(' ');
                }
            }
            _ => {
                spaces = 0;
                newlines = 0;
                normalized.push(c);
            }
        }
    }
    normalized.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_text_and_title_and_drops_script_style() {
        let html = b"<html><head><title>My Page</title><style>p { color: red }</style>\
             <script>var x = 1;</script></head>\
             <body><h1>Heading</h1><p>First &amp; second &lt;tag&gt;.</p>\
             <p>line one<br>line two</p><span> inline </span></body></html>";
        let parsed = HtmlParser.parse(html, "page.html").unwrap();
        assert_eq!(parsed.title.as_deref(), Some("My Page"));
        assert!(parsed.text.contains("Heading"), "{}", parsed.text);
        assert!(parsed.text.contains("First & second <tag>."));
        assert!(parsed.text.contains("line one\nline two"));
        assert!(parsed.text.contains("inline"));
        assert!(!parsed.text.contains("color: red"));
        assert!(!parsed.text.contains("var x"));
    }

    #[test]
    fn malformed_markup_still_yields_text() {
        // html5ever recovers per the HTML5 algorithm; this must not error or crash.
        let parsed = HtmlParser
            .parse(b"<p>unclosed <b>bold <i>text", "broken.html")
            .unwrap();
        assert!(
            parsed.text.contains("unclosed bold text"),
            "{}",
            parsed.text
        );
    }

    #[test]
    fn comment_and_entities() {
        let parsed = HtmlParser
            .parse(
                b"<p>a &copy; b &mdash; c&#8212;d</p><!-- hidden -->",
                "e.html",
            )
            .unwrap();
        assert!(parsed.text.contains("a © b — c—d"), "{}", parsed.text);
        assert!(!parsed.text.contains("hidden"));
    }

    #[test]
    fn claim_rules() {
        assert!(HtmlParser.supports("text/html", "html"));
        assert!(HtmlParser.supports("text/html", "HTM"));
        assert!(HtmlParser.supports("application/xhtml+xml", "xhtml"));
        // The extension routes even when the detected mime disagrees.
        assert!(HtmlParser.supports("application/json", "html"));
        assert!(!HtmlParser.supports("text/plain", "txt"));
        assert!(!HtmlParser.supports("application/json", "json"));
    }

    #[test]
    fn list_items_table_rows_and_noscript_are_handled_cleanly() {
        let html = b"<html><head></head><body>\
            <noscript>enable js</noscript>\
            <svg><title>Close icon</title></svg>\
            <ul><li>One</li><li>Two</li></ul>\
            <table><tr><td>A</td><td>B</td></tr></table>\
            <p>trailing   \nnext</p></body></html>";
        let parsed = HtmlParser.parse(html, "list.html").unwrap();
        assert_eq!(parsed.title, None);
        assert!(!parsed.text.contains("enable js"), "{}", parsed.text);
        assert!(!parsed.text.contains("Close icon"), "{}", parsed.text);
        assert!(parsed.text.contains("One\n\nTwo") || parsed.text.contains("One\nTwo"));
        assert!(!parsed.text.contains("OneTwo"), "{}", parsed.text);
        assert!(!parsed.text.contains("AB"), "{}", parsed.text);
        assert!(!parsed.text.contains("trailing "), "{}", parsed.text);
    }
}
