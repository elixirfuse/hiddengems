//! Table entries that lead to the same object, checked before the loader follows them.
//!
//! The [`memory`](super::memory) budget only sees objects that could be read. One without an end
//! costs as much and never gets there.

use std::collections::{BTreeMap, HashMap};

use pdf_extract::{Object, Stream};

use super::too_large;
use super::xref::{object_at, trim_start};
use crate::error::Result;

/// Bytes the loader may read again. It manages some ten megabytes a second.
const BASE_BYTES: u64 = 64 * 1024 * 1024;
const BYTES_PER_FILE_BYTE: u64 = 8;
/// Skipping blanks is that much cheaper than parsing.
const BLANKS_PER_BYTE: u64 = 16;

#[derive(Clone, Copy)]
enum Place {
    /// At this offset in the file.
    File(u32),
    /// In the object stream with this number.
    Container(u32),
}

/// Where each object number is, from the newest table that has it.
#[derive(Default)]
pub(super) struct Places(BTreeMap<u32, Place>);

impl Places {
    fn add(&mut self, number: u32, place: Place) {
        self.0.entry(number).or_insert(place);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The offsets of the objects outside object streams, by object number.
    pub(super) fn in_file(&self) -> impl Iterator<Item = usize> {
        self.0.values().filter_map(|place| match place {
            Place::File(offset) => Some(*offset as usize),
            Place::Container(_) => None,
        })
    }

    /// Whether the copy of `number` in the object stream `container` may be used.
    pub(super) fn allows(&self, number: u32, container: u32) -> bool {
        !matches!(self.0.get(&number), Some(Place::Container(other)) if *other != container)
    }

    /// Reads the entries of a cross-reference stream, whose widths are known to be sane.
    pub(super) fn add_stream(&mut self, stream: &Stream) {
        let numbers = |key: &[u8]| -> Option<Vec<i64>> {
            let list = stream.dict.get(key).and_then(Object::as_array).ok()?;
            list.iter().map(|number| number.as_i64().ok()).collect()
        };
        let Some(widths) = numbers(b"W").filter(|widths| widths.len() >= 3) else {
            return;
        };
        let [kind, place, last] = [0, 1, 2].map(|field: usize| widths[field] as usize);
        let content = stream.decompressed_content();
        let mut rows = content
            .as_deref()
            .unwrap_or(&stream.content)
            .chunks_exact(kind + place + last);
        let sections = numbers(b"Index").unwrap_or_else(|| vec![0, i64::from(u32::MAX)]);
        for section in sections.as_chunks::<2>().0 {
            for (row, number) in rows
                .by_ref()
                .take(section[1].max(0) as usize)
                .zip(section[0]..)
            {
                let number_in = |bytes: &[u8]| {
                    bytes
                        .iter()
                        .fold(0u32, |sum, byte| (sum << 8) | u32::from(*byte))
                };
                let at = number_in(&row[kind..kind + place]);
                match number_in(&row[..kind]) {
                    1 => self.add(number as u32, Place::File(at)),
                    0 if kind == 0 => self.add(number as u32, Place::File(at)),
                    2 => self.add(number as u32, Place::Container(at)),
                    _ => {}
                }
            }
        }
    }

    /// Reads a classic table: a start and a count, then that many `offset generation n`.
    pub(super) fn add_table(&mut self, bytes: &[u8]) {
        let end = super::xref::find(bytes, b"trailer").unwrap_or(0);
        let mut words = bytes[..end]
            .split(|byte| byte.is_ascii_whitespace())
            .filter(|word| !word.is_empty())
            .skip(1);
        let number = |word: Option<&[u8]>| std::str::from_utf8(word?).ok()?.parse::<u32>().ok();
        while let (Some(start), Some(count)) = (number(words.next()), number(words.next())) {
            for index in 0..count {
                let (offset, _generation) = (number(words.next()), words.next());
                match (offset, words.next()) {
                    (Some(offset), Some(b"n")) => {
                        self.add(start.wrapping_add(index), Place::File(offset));
                    }
                    (Some(_), Some(_)) => {}
                    _ => return,
                }
            }
        }
    }

    pub(super) fn check(&self, bytes: &[u8], name: &str) -> Result<()> {
        let mut budget = Budget {
            left: BASE_BYTES + bytes.len() as u64 * BYTES_PER_FILE_BYTE,
            name,
        };
        // Blanks and comments ahead of an object make many offsets for one object.
        let mut times: HashMap<usize, u64> = HashMap::new();
        for offset in self.in_file() {
            if offset >= bytes.len() {
                continue;
            }
            let start = object_start(bytes, offset);
            budget.spend((start - offset) as u64 / BLANKS_PER_BYTE)?;
            *times.entry(start).or_default() += 1;
        }
        times.retain(|_, times| *times > 1);
        if times.is_empty() {
            return Ok(());
        }
        // The loader also skips what follows an object, however long that is.
        let blanks = longest_blank(bytes) as u64 / BLANKS_PER_BYTE;
        for (start, times) in times {
            let again = times - 1;
            let most = usize::try_from(budget.left / again).unwrap_or(usize::MAX);
            let length = object_length(&bytes[start..], most);
            budget.spend(again.saturating_mul(length as u64 + blanks))?;
        }
        Ok(())
    }
}

struct Budget<'a> {
    left: u64,
    name: &'a str,
}

impl Budget<'_> {
    fn spend(&mut self, bytes: u64) -> Result<()> {
        self.left = self
            .left
            .checked_sub(bytes)
            .ok_or_else(|| too_large(self.name, "pdf lists the same objects too many times"))?;
        Ok(())
    }
}

/// About how far the loader reads for the object at the start of `bytes`: up to twice its
/// length, everything if it has no end, and just past `most` when it is longer than that.
fn object_length(bytes: &[u8], most: usize) -> usize {
    if super::xref::object_id(bytes).is_none() {
        return 0; // refused at the first word
    }
    let mut length = 256;
    while length < bytes.len() {
        if length > most || object_at(&bytes[..length], 0).is_some() {
            return length;
        }
        length *= 2;
    }
    bytes.len()
}

fn object_start(bytes: &[u8], offset: usize) -> usize {
    let mut rest = &bytes[offset..];
    loop {
        rest = trim_start(rest);
        if rest.first() != Some(&b'%') {
            return bytes.len() - rest.len();
        }
        let line = rest.iter().position(|byte| matches!(byte, b'\r' | b'\n'));
        rest = &rest[line.unwrap_or(rest.len())..];
    }
}

fn longest_blank(bytes: &[u8]) -> usize {
    let (mut at, mut longest) = (0, 0);
    while at < bytes.len() {
        let end = object_start(bytes, at);
        longest = longest.max(end - at);
        at = end + 1;
    }
    longest
}
