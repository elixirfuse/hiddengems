//! XHTML leniency: HTML has no self-closing syntax, so html5ever reads `<title/>` as an
//! open tag and everything after it as title text. XHTML documents (epub chapters,
//! `.xhtml` files) use the short form freely; this pass spells it out before parsing.
//! `<![CDATA[...]]>` is a comment to html5ever and text in XHTML, so it becomes escaped text.

use std::borrow::Cow;

/// Elements that never have an end tag; html5ever already reads `<br/>` correctly, and
/// `</br>` would even add a second break.
const VOID: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Sections copied verbatim: nothing in them is a tag.
const OPAQUE: [(&str, &str); 2] = [("<!--", "-->"), ("<?", "?>")];

const CDATA: (&str, &str) = ("<![CDATA[", "]]>");

/// Rewrites `<name .../>` to `<name ...></name>` for every non-void element, and CDATA
/// sections to escaped text.
pub(super) fn expand_self_closing(xhtml: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut copied = 0; // everything before this offset is already in `out`
    let mut cursor = 0;
    while let Some(found) = xhtml[cursor..].find('<') {
        let start = cursor + found;
        let rest = &xhtml[start..];
        if let Some((open, close)) = OPAQUE.iter().find(|(open, _)| rest.starts_with(open)) {
            match rest[open.len()..].find(close) {
                Some(end) => cursor = start + open.len() + end + close.len(),
                None => break,
            }
            continue;
        }
        if let Some(section) = rest.strip_prefix(CDATA.0) {
            let Some(end) = section.find(CDATA.1) else {
                break;
            };
            out.push_str(&xhtml[copied..start]);
            out.push_str(&section[..end].replace('&', "&amp;").replace('<', "&lt;"));
            cursor = start + CDATA.0.len() + end + CDATA.1.len();
            copied = cursor;
            continue;
        }
        let Some(end) = tag_end(rest) else { break };
        cursor = start + end;
        let name = rest[1..]
            .split(|char: char| char.is_ascii_whitespace() || matches!(char, '/' | '>'))
            .next()
            .unwrap_or("");
        let named = name.starts_with(|char: char| char.is_ascii_alphabetic());
        let is_void = VOID.iter().any(|void| void.eq_ignore_ascii_case(name));
        if named && !is_void && rest[..end].ends_with("/>") {
            out.push_str(&xhtml[copied..cursor - 2]);
            out.push_str("></");
            out.push_str(name);
            out.push('>');
            copied = cursor;
        }
    }
    if copied == 0 {
        return Cow::Borrowed(xhtml);
    }
    out.push_str(&xhtml[copied..]);
    Cow::Owned(out)
}

/// The length of the tag at the start of `rest`, honoring quoted attribute values.
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    for (index, byte) in rest.bytes().enumerate() {
        match (quote, byte) {
            (None, b'>') => return Some(index + 1),
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), _) if open == byte => quote = None,
            _ => {}
        }
    }
    None
}
