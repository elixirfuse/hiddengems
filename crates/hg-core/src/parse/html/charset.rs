//! The html decoding step: the shared byte-to-text rules plus the one declaration html
//! adds, a legacy charset named in a `<meta>` tag or an XML declaration. Any label the
//! HTML standard knows works.

use std::borrow::Cow;

use encoding_rs::{Encoding, ISO_2022_JP, UTF_8};

use crate::error::Result;
use crate::parse::decode;

/// How far the HTML standard lets a declaration sit from the start of the file.
const WINDOW: usize = 1024;

/// Decodes an html or xml file. A declared legacy charset applies only to bytes that are not
/// valid UTF-8: pages converted to UTF-8 with a stale declaration are common, while
/// legacy text that happens to be valid UTF-8 practically does not occur. The exception is
/// ISO-2022-JP, which spells Japanese in plain ASCII bytes.
pub(in crate::parse) fn decode_html<'a>(bytes: &'a [u8], name: &str) -> Result<Cow<'a, str>> {
    let marked = [&b"\xEF\xBB\xBF"[..], b"\xFF\xFE", b"\xFE\xFF"]
        .iter()
        .any(|mark| bytes.starts_with(mark));
    if !marked
        && let Some(encoding) = declared(bytes)
            .and_then(|label| Encoding::for_label(label.as_bytes()))
            // A page declaring UTF-16 in readable ASCII cannot be UTF-16.
            .filter(|encoding| encoding.output_encoding() != UTF_8)
        && (std::str::from_utf8(bytes).is_err() || encoding == ISO_2022_JP && bytes.contains(&0x1B))
    {
        return Ok(encoding.decode_without_bom_handling(bytes).0);
    }
    decode::text(bytes, name)
}

/// The declared charset label, lowercased.
fn declared(bytes: &[u8]) -> Option<String> {
    let window = &bytes[..bytes.len().min(WINDOW)];
    let head = String::from_utf8_lossy(window).to_ascii_lowercase();
    if let Some(declaration) = head.strip_prefix("<?xml") {
        let declaration = declaration.split("?>").next().unwrap_or("");
        if let Some(label) = value_of(declaration, "encoding") {
            return Some(label);
        }
    }
    head.split("<meta").skip(1).find_map(|tag| {
        let tag = tag.split('>').next().unwrap_or("");
        value_of(tag, "charset")
    })
}

/// The value after `key =`, quoted or not.
fn value_of(text: &str, key: &str) -> Option<String> {
    let (_, after) = text.split_once(key)?;
    let value = after.trim_start().strip_prefix('=')?;
    let label: String = value
        .trim_start()
        .trim_start_matches(['"', '\''])
        .chars()
        .take_while(|char| char.is_ascii_alphanumeric() || matches!(char, '-' | '_' | ':'))
        .collect();
    Some(label).filter(|label| !label.is_empty())
}
