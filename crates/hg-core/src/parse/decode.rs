//! Byte-to-text decoding shared by the text formats (txt, markdown, html, ics, csv,
//! subtitles).
//!
//! A byte-order mark decides first (UTF-8 or UTF-16). Without one, input dominated by
//! NUL bytes is binary data or unmarked UTF-16: lossy UTF-8 would index it as garbage,
//! so it refuses as `Unsupported`. The rest is UTF-8, or Windows-1252 where the bytes say
//! so; damaged UTF-8 stays readable around the replacement characters.

use std::borrow::Cow;

use crate::error::{Error, ParseError, ParseErrorKind, Result};

/// One NUL per this many units makes input binary. Real text holds none; a log with a
/// stray NUL run stays readable.
const NUL_SHARE: usize = 20;
/// Office files from before 2007, and protected newer ones. Their long texts can keep the
/// share of NUL bytes low.
const OLE: &[u8] = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1";

/// Decodes `bytes`: BOM, then UTF-8 or Windows-1252, then the NUL check.
pub(super) fn text<'a>(bytes: &'a [u8], name: &str) -> Result<Cow<'a, str>> {
    if bytes.starts_with(OLE) {
        return Err(Error::Parse(ParseError::new(
            ParseErrorKind::Unsupported,
            name,
            "an old or protected Office file, not text",
        )));
    }
    let decoded = match utf16(bytes) {
        Some(decoded) => Cow::Owned(decoded),
        None if is_windows_1252(bytes) => Cow::Owned(windows_1252(bytes)),
        None => String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)),
    };
    // Checked on the decoded text, so UTF-32 behind a UTF-16-looking BOM refuses too.
    let nuls = decoded.bytes().filter(|byte| *byte == 0).count();
    if nuls * NUL_SHARE > decoded.len() {
        return Err(Error::Parse(ParseError::new(
            ParseErrorKind::Unsupported,
            name,
            "binary data or UTF-16 without a byte-order mark (too many NUL bytes)",
        )));
    }
    Ok(decoded)
}

/// Whether `bytes` read better as Windows-1252, the encoding older Windows programs save
/// Western text in. UTF-8 with a damaged byte or two still holds intact accents, and the
/// five values Windows-1252 leaves undefined are everyday bytes in Asian encodings and in
/// binary data, as is NUL.
fn is_windows_1252(bytes: &[u8]) -> bool {
    let (mut intact, mut broken) = (0_usize, 0_usize);
    for chunk in bytes.utf8_chunks() {
        intact += chunk.valid().chars().filter(|c| !c.is_ascii()).count();
        broken += usize::from(!chunk.invalid().is_empty());
    }
    let undefined = |byte: &u8| matches!(byte, 0 | 0x81 | 0x8D | 0x8F | 0x90 | 0x9D);
    broken > intact && !bytes.iter().any(undefined)
}

/// The text behind a UTF-16 byte-order mark, `None` when there is no such mark.
fn utf16(bytes: &[u8]) -> Option<String> {
    let (little, body) = match bytes {
        [0xFF, 0xFE, body @ ..] => (true, body),
        [0xFE, 0xFF, body @ ..] => (false, body),
        _ => return None,
    };
    // Two stray high bytes ahead of plain ASCII are noise, not a mark: real UTF-16
    // always carries a NUL or a non-ASCII byte somewhere.
    if !body.is_empty() && body.iter().all(|byte| (0x01..0x80).contains(byte)) {
        return None;
    }
    let (pairs, rest) = body.as_chunks::<2>();
    let units = pairs.iter().map(|pair| match little {
        true => u16::from_le_bytes(*pair),
        false => u16::from_be_bytes(*pair),
    });
    let mut decoded: String = char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    if !rest.is_empty() {
        decoded.push(char::REPLACEMENT_CHARACTER);
    }
    Some(decoded)
}

/// Decodes Windows-1252 bytes (a superset of ISO-8859-1's printable range, which is why
/// HTML treats both labels as this encoding).
fn windows_1252(bytes: &[u8]) -> String {
    bytes.iter().copied().map(cp1252).collect()
}

/// The Windows-1252 high-byte table (0x80..=0x9F only: the rest of Latin-1 maps onto
/// the same code points).
fn cp1252(byte: u8) -> char {
    match byte {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        other => other as char,
    }
}
