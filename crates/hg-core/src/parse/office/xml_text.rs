//! Shared streaming-XML text extraction for the OOXML/ODF parsers (IDX-12), on
//! `quick-xml`. One event mapper feeds docx/pptx paragraphs, ODF text and tables, and
//! the title/creator metadata probes, so the security stance lives in exactly one
//! place:
//!
//! * **Entity expansion is refused, not resolved.** quick-xml surfaces references as
//!   their own event and never resolves them for us; only the five predefined entities
//!   and numeric character references decode here. A document that declares (DAML
//!   "billion laughs" style) or references any custom entity fails with
//!   [`ParseErrorKind::Malformed`] — there is no expansion, recursive or external.
//! * External DTDs are never fetched; `DOCTYPE`/PI/comment events are skipped.
//! * Pathological nesting (depth > 512) is refused instead of growing a stack.
//! * Every error path is [`ParseErrorKind::Malformed`] — bad XML can never panic the
//!   parsers built on this module.

use std::borrow::Cow;

use quick_xml::escape::resolve_xml_entity;
use quick_xml::events::Event;
use quick_xml::events::attributes::Attributes;
use quick_xml::reader::Reader;

use crate::error::{Error, ParseError, ParseErrorKind, Result};

/// Nesting deeper than this is rejected as pathological (real documents sit under 20).
const MAX_DEPTH: usize = 512;

/// One mapped XML event. Names are local (`t`, not `w:t`); attribute values are
/// already reference-decoded. `Empty` elements arrive as `Start` + `End` pair? No —
/// as a single [`XmlEvent::Empty`] (callers treat it as open-then-close).
pub(crate) enum XmlEvent<'b> {
    Start {
        local: &'b str,
        attrs: Vec<(String, String)>,
    },
    End {
        local: &'b str,
    },
    /// A self-closing element (`<w:br/>`): open and close in one event.
    Empty {
        local: &'b str,
        attrs: Vec<(String, String)>,
    },
    /// Decoded character content (text nodes, CDATA, and resolved references).
    Text(String),
}

/// Walks `xml`, forwarding decoded [`XmlEvent`]s to `on`; `on` returns `false` to stop
/// early (metadata probes use that). XML errors map to a [`ParseErrorKind::Malformed`]
/// parse error naming `input`.
pub(crate) fn for_each_event(
    xml: &[u8],
    input: &str,
    on: &mut dyn FnMut(XmlEvent<'_>) -> Result<bool>,
) -> Result<()> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut depth = 0usize;
    loop {
        // The event borrows `buf`; the borrow ends with the iteration, so clearing the
        // buffer each round keeps memory flat on large sheets (quick-xml's own pattern).
        let kept = match reader.read_event_into(&mut buf) {
            Err(error) => return Err(malformed(input, format!("xml read: {error}"))),
            // Strict close: quick-xml flags mismatched end tags but accepts documents
            // that simply stop; truncated XML is malformed input and refuses here.
            Ok(Event::Eof) => {
                return if depth == 0 {
                    Ok(())
                } else {
                    Err(malformed(
                        input,
                        format!("xml ends with {depth} unclosed element(s)"),
                    ))
                };
            }
            Ok(Event::Start(start)) => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err(malformed(input, "xml nests deeper than 512 elements"));
                }
                on(XmlEvent::Start {
                    local: local_of(start.name().as_ref()),
                    attrs: decode_attrs(start.attributes(), input)?,
                })?
            }
            Ok(Event::Empty(empty)) => on(XmlEvent::Empty {
                local: local_of(empty.name().as_ref()),
                attrs: decode_attrs(empty.attributes(), input)?,
            })?,
            Ok(Event::End(end)) => {
                depth = depth.saturating_sub(1);
                on(XmlEvent::End {
                    local: local_of(end.name().as_ref()),
                })?
            }
            // With references split into their own event, text nodes carry no `&..;`
            // sequences; decoding is a cheap no-op pass-through in the common case.
            Ok(Event::Text(text)) => {
                let raw: &str = &text;
                let decoded = decode_references(raw, input)?.into_owned();
                on(XmlEvent::Text(decoded))?
            }
            Ok(Event::CData(cdata)) => {
                let raw: &str = &cdata;
                on(XmlEvent::Text(raw.to_owned()))?
            }
            // A reference: resolve predefined entities and character refs ourselves;
            // anything else is refused (the billion-laughs stance, see module docs).
            Ok(Event::GeneralRef(reference)) => {
                let name: &str = &reference;
                let decoded = decode_references(&format!("&{name};"), input)?.into_owned();
                on(XmlEvent::Text(decoded))?
            }
            Ok(_) => true, // DocType, Comment, Declaration, ProcessingInstruction, ...
        };
        if !kept {
            return Ok(());
        }
        buf.clear();
    }
}

/// The local part of a qualified element name (`w:t` -> `t`).
pub(crate) fn local_of(name: &str) -> &str {
    name.rsplit_once(':')
        .map(|(_, local)| local)
        .unwrap_or(name)
}

/// The decoded value of `attr_local` on the first `element_local` element, or `None`
/// when the element/attribute is absent (attribute probes: ODF `table:name`, epub
/// `rootfile@full-path`, OPF `item@href` / `itemref@idref`).
pub(crate) fn first_attribute(
    xml: &[u8],
    element_local: &str,
    attr_local: &str,
    input: &str,
) -> Result<Option<String>> {
    let mut found = None;
    for_each_event(xml, input, &mut |event| {
        match event {
            XmlEvent::Start { local, attrs } | XmlEvent::Empty { local, attrs }
                if local == element_local =>
            {
                if let Some(value) = attrs
                    .iter()
                    .find(|(key, _)| key == attr_local)
                    .map(|(_, value)| value.clone())
                {
                    found = Some(value);
                    return Ok(false);
                }
            }
            _ => {}
        }
        Ok(true)
    })?;
    Ok(found)
}

/// The decoded text content of the first `element_local` element, or `None`.
pub(crate) fn first_element_text(
    xml: &[u8],
    element_local: &str,
    input: &str,
) -> Result<Option<String>> {
    let mut found: Option<String> = None;
    let mut capturing = 0usize;
    let mut text = String::new();
    for_each_event(xml, input, &mut |event| {
        match event {
            XmlEvent::Start { local, .. } => {
                if capturing > 0 || local == element_local {
                    capturing += 1;
                }
            }
            XmlEvent::End { .. } => {
                if capturing > 0 {
                    capturing -= 1;
                    if capturing == 0 {
                        found = Some(text.trim().to_owned()).filter(|text| !text.is_empty());
                        return Ok(false);
                    }
                }
            }
            XmlEvent::Text(piece) => {
                if capturing > 0 {
                    text.push_str(&piece);
                }
            }
            XmlEvent::Empty { .. } => {}
        }
        Ok(true)
    })?;
    Ok(found)
}

/// Decodes attribute values (same reference rules as text content).
fn decode_attrs(attrs: Attributes<'_>, input: &str) -> Result<Vec<(String, String)>> {
    let mut decoded = Vec::new();
    for attr in attrs {
        let attr = attr.map_err(|error| malformed(input, format!("xml attribute: {error}")))?;
        let value = decode_references(attr.value.as_ref(), input)?.into_owned();
        let key: &str = attr.key.as_ref();
        decoded.push((local_of(key).to_owned(), value));
    }
    Ok(decoded)
}

/// Decodes the five predefined entities and numeric character references; any other
/// named entity (in particular user-defined DTD entities) is refused.
pub(crate) fn decode_references<'a>(raw: &'a str, input: &str) -> Result<Cow<'a, str>> {
    if !raw.contains('&') {
        return Ok(Cow::Borrowed(raw));
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let end = after
            .find(';')
            .ok_or_else(|| malformed(input, "unterminated entity reference"))?;
        let name = &after[..end];
        let replacement = if let Some(digits) = name.strip_prefix("#x").or(name.strip_prefix("#X"))
        {
            char_from_digits(digits, 16, input)?
        } else if let Some(digits) = name.strip_prefix('#') {
            char_from_digits(digits, 10, input)?
        } else {
            // Predefined entities are single characters; anything else is refused.
            resolve_xml_entity(name)
                .and_then(|decoded| decoded.chars().next())
                .ok_or_else(|| {
                    malformed(
                        input,
                        format!("entity `&{name};` is not resolvable (custom DTD entities are never expanded)"),
                    )
                })?
        };
        out.push(replacement);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(Cow::Owned(out))
}

fn char_from_digits(digits: &str, radix: u32, input: &str) -> Result<char> {
    let code = u32::from_str_radix(digits, radix)
        .ok()
        .and_then(char::from_u32)
        .ok_or_else(|| malformed(input, format!("bad character reference `&#{digits};`")))?;
    Ok(code)
}

pub(crate) fn malformed(input: &str, message: impl Into<String>) -> Error {
    Error::Parse(ParseError::new(
        ParseErrorKind::Malformed,
        input,
        message.into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predefined_and_numeric_references_decode_but_custom_ones_are_refused() {
        assert_eq!(
            decode_references("a &amp; b &lt;c&gt;", "x").unwrap(),
            "a & b <c>"
        );
        assert_eq!(decode_references("&#65;&#x42;", "x").unwrap(), "AB");
        assert_eq!(decode_references("plain", "x").unwrap(), "plain");
        // Billion-laughs stance: a reference to a declared entity is a loud refusal.
        let error = decode_references("&laugh1;", "x").unwrap_err();
        assert!(
            matches!(&error, Error::Parse(e) if e.kind == ParseErrorKind::Malformed),
            "{error:?}"
        );
        assert!(error.to_string().contains("never expanded"), "{error}");
        assert!(decode_references("broken &x", "x").is_err());
        assert!(decode_references("&#FFFFFFFF;", "x").is_err());
    }
}
