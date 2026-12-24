//! The cross-reference tables: where the objects are.
//!
//! A table can be a stream, which can inflate without limit, and one whose entries are zero
//! bytes wide never ends. This walks the chain (`startxref`, then `/XRefStm` and `/Prev`) and
//! refuses such a stream.

use std::collections::{BTreeMap, HashSet};

use pdf_extract::xref::XrefEntry;
use pdf_extract::{Dictionary, Document, Object, ObjectId, Reader, Stream};

use super::repeats::Places;
use super::weight::decoded_size;
use super::{rejected, too_large};
use crate::error::Result;

/// The highest object number the PDF standard allows.
const MAX_ENTRIES: u64 = 8_388_607;
/// Total decoded size of the chain: real tables are a few megabytes at most.
const MAX_CHAIN_BYTES: u64 = 256 * 1024 * 1024;
/// A trailer holds a handful of references.
const TRAILER_WINDOW: usize = 64 * 1024;

/// What the tables say about the file.
pub(super) struct Tables {
    pub places: Places,
    pub trailer: Dictionary,
}

/// Reads the tables of a file that starts with its signature.
pub(super) fn read(bytes: &[u8], name: &str) -> Result<Tables> {
    let mut pending: Vec<usize> = start_of_chain(bytes).into_iter().collect();
    let mut seen = HashSet::new();
    let mut total = 0;
    let mut places = Places::default();
    let mut newest: Option<Dictionary> = None;
    while let Some(offset) = pending.pop() {
        if offset >= bytes.len() || !seen.insert(offset) {
            continue;
        }
        let dict = match object_at(bytes, offset) {
            Some(Object::Stream(stream)) => {
                total += table_size(&stream, name)? + stream.content.len() as u64;
                if total > MAX_CHAIN_BYTES {
                    return Err(too_large(name, "pdf cross-reference tables are too large"));
                }
                places.add_stream(&stream);
                stream.dict
            }
            _ => match trailer_after(&bytes[offset..]) {
                Some(dict) => {
                    places.add_table(&bytes[offset..]);
                    dict
                }
                None => continue,
            },
        };
        for key in [b"Prev".as_slice(), b"XRefStm"] {
            let next = dict.get(key).and_then(Object::as_i64).ok();
            pending.extend(next.and_then(|next| usize::try_from(next).ok()));
        }
        match &mut newest {
            None => newest = Some(dict),
            // An update that left these out must not turn encrypted content into text.
            Some(newest) => {
                for key in [b"Encrypt".as_slice(), b"ID"] {
                    if let (false, Ok(value)) = (newest.has(key), dict.get(key)) {
                        newest.set(key, value.clone());
                    }
                }
            }
        }
    }
    let trailer = newest.filter(|_| !places.is_empty()).ok_or_else(|| {
        rejected(
            name,
            "pdf extraction failed: no readable cross-reference table",
        )
    })?;
    places.check(bytes, name)?;
    Ok(Tables { places, trailer })
}

/// The decoded size of one cross-reference stream whose entries can be read.
fn table_size(stream: &Stream, name: &str) -> Result<u64> {
    let size = decoded_size(stream)
        .ok_or_else(|| too_large(name, "pdf cross-reference stream inflates past 64 MiB"))?;
    let widths: Vec<i64> = match stream.dict.get(b"W").and_then(Object::as_array) {
        Ok(widths) => widths.iter().flat_map(Object::as_i64).collect(),
        Err(_) => return Ok(size), // not a table; the loader says so
    };
    let entry: i64 = widths.iter().take(3).copied().fold(0, i64::saturating_add);
    let readable = widths.iter().all(|width| (0..=8).contains(width)) && entry > 0;
    if !readable || size / entry.unsigned_abs() > MAX_ENTRIES {
        return Err(too_large(
            name,
            "pdf cross-reference stream describes more objects than a pdf can hold",
        ));
    }
    Ok(size)
}

/// The offset after the last `startxref`, looked for where the loader looks.
fn start_of_chain(bytes: &[u8]) -> Option<usize> {
    let tail = bytes.len().saturating_sub(512);
    let end = tail + rfind(&bytes[tail..], b"%%EOF")?;
    let from = end.checked_sub(25)?;
    let at = from + rfind(&bytes[from..end], b"startxref")?;
    let number = std::str::from_utf8(&bytes[at + b"startxref".len()..end]).ok()?;
    number.trim().parse().ok()
}

/// Parses the `1 0 obj` at `offset` with the loader's own parser, decoding nothing.
pub(super) fn object_at(bytes: &[u8], offset: usize) -> Option<Object> {
    let id = object_id(&bytes[offset..])?;
    let mut document = Document::new();
    document.reference_table.insert(
        id.0,
        XrefEntry::Normal {
            offset: u32::try_from(offset).ok()?,
            generation: id.1,
        },
    );
    let reader = Reader {
        buffer: bytes,
        document,
        encryption_state: None,
        raw_objects: BTreeMap::new(),
        password: None,
        strict: false,
    };
    reader.get_object(id, &mut HashSet::new()).ok()
}

/// The `number generation` ahead of an object, after any space and comments.
pub(super) fn object_id(mut bytes: &[u8]) -> Option<ObjectId> {
    loop {
        bytes = trim_start(bytes);
        if bytes.first() != Some(&b'%') {
            break;
        }
        let end = bytes
            .iter()
            .position(|byte| matches!(byte, b'\r' | b'\n'))?;
        bytes = &bytes[end..];
    }
    let (number, rest) = digits(bytes)?;
    let (generation, _) = digits(trim_start(rest))?;
    Some((number.parse().ok()?, generation.parse().ok()?))
}

fn digits(bytes: &[u8]) -> Option<(&str, &[u8])> {
    let end = bytes.iter().position(|byte| !byte.is_ascii_digit())?;
    let (number, rest) = bytes.split_at(end);
    Some((std::str::from_utf8(number).ok()?, rest))
}

pub(super) fn trim_start(bytes: &[u8]) -> &[u8] {
    let blank = |byte: &u8| matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | 0 | 0x0C);
    let start = bytes.iter().position(|byte| !blank(byte));
    &bytes[start.unwrap_or(bytes.len())..]
}

/// The dictionary behind the classic table's `trailer` keyword.
fn trailer_after(bytes: &[u8]) -> Option<Dictionary> {
    if !trim_start(bytes).starts_with(b"xref") {
        return None;
    }
    let at = find(bytes, b"trailer")? + b"trailer".len();
    let window = &bytes[at..bytes.len().min(at + TRAILER_WINDOW)];
    // The parser only reads numbered objects.
    let object = [b"1 0 obj ".as_slice(), window].concat();
    object_at(&object, 0)?.as_dict().ok().cloned()
}

pub(super) fn find(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes
        .windows(needle.len())
        .position(|window| window == needle)
}

fn rfind(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes
        .windows(needle.len())
        .rposition(|window| window == needle)
}
