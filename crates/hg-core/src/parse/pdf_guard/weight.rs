//! What a stream costs to decode, measured before `lopdf` decodes it for real.
//!
//! `lopdf` inflates into memory without a limit, and a kilobyte can hold a megabyte. The
//! decoders here only count, so the answer costs no memory. Inflating borrows the `zip`
//! crate's reader, which saves a second direct dependency on a deflate library.

use std::io::{Read, Write};

use pdf_extract::{Dictionary, Object, Stream};
use zip::read::read_zipfile_from_stream;

/// The most one stream may decode to. The largest page descriptions in real files (maps,
/// technical drawings) stay below this.
pub(in crate::parse) const MAX_STREAM_BYTES: u64 = 64 * 1024 * 1024;

/// The most numbers, names and operators one page may hold. Each becomes an object of
/// about a hundred bytes, fifty times its size in the file.
pub(super) const MAX_TOKENS: u64 = 8_000_000;

/// Rows up to this size are not worth a refusal.
const HARMLESS_ROW: u64 = 1024 * 1024;

/// The bytes decoding `stream` produces, every filter of its chain included. `None` when
/// that is more than [`MAX_STREAM_BYTES`], or its table has longer rows than it has bytes.
pub(super) fn decoded_size(stream: &Stream) -> Option<u64> {
    decoded_within(stream, MAX_STREAM_BYTES)
}

/// [`decoded_size`] with another limit.
pub(in crate::parse) fn decoded_within(stream: &Stream, limit: u64) -> Option<u64> {
    let raw = stream.content.len() as u64;
    // No filter, or one `lopdf` cannot read: the content is used as it is.
    let Ok(filters) = stream.filters() else {
        return Some(raw);
    };
    let mut total = 0;
    let mut held: Option<Vec<u8>> = None;
    for (index, filter) in filters.iter().enumerate() {
        let input = held.as_deref().unwrap_or(&stream.content);
        let left = limit - total;
        total += match *filter {
            b"FlateDecode" => inflated(input, left),
            b"LZWDecode" => lzw_decoded(input, early_change(stream), left),
            b"ASCII85Decode" => ascii85_decoded(input),
            _ => return Some(total.max(raw)),
        };
        if total > limit || row_size(stream) > total.max(HARMLESS_ROW) {
            return None;
        }
        // Only a chain needs the bytes themselves, and this step is known to fit.
        if index + 1 < filters.len() {
            match one_step(stream, filter, input) {
                Some(output) => held = Some(output),
                None => return Some(total.max(raw)),
            }
        }
    }
    Some(total)
}

/// An upper estimate of the objects a content stream or object stream parses into.
pub(super) fn tokens(content: &[u8]) -> u64 {
    #[derive(Clone, Copy, PartialEq)]
    enum Class {
        Space,
        Digit,
        Word,
    }
    let mut last = Class::Space;
    let mut count = 0;
    for byte in content {
        let class = match byte {
            b'0'..=b'9' => Class::Digit,
            b' ' | b'\t' | b'\r' | b'\n' | 0 | 0x0C | b')' | b'>' | b']' | b'}' => Class::Space,
            // Each of these can start an object without a space before it (`1-1.5`).
            b'+' | b'-' | b'.' | b'/' | b'(' | b'<' | b'[' | b'{' => {
                count += 1;
                last = Class::Space;
                continue;
            }
            _ => Class::Word,
        };
        if class != Class::Space && class != last {
            count += 1;
        }
        last = class;
    }
    count
}

/// Runs one filter of a chain through `lopdf`, predictor included.
fn one_step(stream: &Stream, filter: &[u8], input: &[u8]) -> Option<Vec<u8>> {
    let mut dict = Dictionary::new();
    dict.set("Filter", Object::Name(filter.to_vec()));
    if let Ok(params) = stream.dict.get(b"DecodeParms") {
        dict.set("DecodeParms", params.clone());
    }
    Stream::new(dict, input.to_vec())
        .decompressed_content()
        .ok()
}

/// The table row `lopdf` allocates to undo a predictor, before it looks at the data.
fn row_size(stream: &Stream) -> u64 {
    let Ok(params) = stream.dict.get(b"DecodeParms").and_then(Object::as_dict) else {
        return 0;
    };
    let number = |key: &[u8], least: i64| {
        let value = params.get(key).and_then(Object::as_i64);
        value.unwrap_or(least).max(least).unsigned_abs()
    };
    if !(10..=15).contains(&number(b"Predictor", 1)) {
        return 0;
    }
    let bits = number(b"Colors", 1).saturating_mul(number(b"BitsPerComponent", 8));
    (bits / 8).saturating_mul(number(b"Columns", 1))
}

/// Counts bytes and stops the copy once there are more than `left`.
struct Counter {
    seen: u64,
    left: u64,
}

impl Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.seen += bytes.len() as u64;
        if self.seen > self.left {
            return Err(std::io::Error::other("over the limit"));
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The inflated size of a zlib stream, or more than `left` once it passes that. Broken
/// data counts up to the break, which is also what `lopdf` keeps of it.
fn inflated(input: &[u8], left: u64) -> u64 {
    // `lopdf` skips a damaged two-byte zlib header, so the header is never judged here.
    let Some(deflated) = input.get(2..) else {
        return 0;
    };
    let mut counter = Counter { seen: 0, left };
    let header = zip_entry_header(deflated.len());
    let mut entry = header.as_slice().chain(deflated);
    if let Ok(Some(mut file)) = read_zipfile_from_stream(&mut entry) {
        // The checksum in the made-up header is wrong, so even a full read ends in an error.
        let _ = std::io::copy(&mut file, &mut counter);
    }
    counter.seen
}

/// The header of a zip entry named `a` holding `size` deflated bytes.
fn zip_entry_header(size: usize) -> Vec<u8> {
    let size = u32::try_from(size).unwrap_or(u32::MAX);
    let mut header = b"PK\x03\x04\x14\0\0\0\x08\0\0\0\x21\0\0\0\0\0".to_vec();
    header.extend_from_slice(&size.to_le_bytes());
    header.extend_from_slice(&u32::MAX.wrapping_sub(1).to_le_bytes());
    header.extend_from_slice(b"\x01\0\0\0a");
    header
}

fn early_change(stream: &Stream) -> bool {
    let params = stream.dict.get(b"DecodeParms").and_then(Object::as_dict);
    let value = params.and_then(|params| params.get(b"EarlyChange"));
    value
        .and_then(Object::as_i64)
        .map_or(true, |value| value != 0)
}

/// The decoded size of an LZW stream. Only the length of each dictionary entry matters.
fn lzw_decoded(input: &[u8], early_change: bool, left: u64) -> u64 {
    const CLEAR: usize = 256;
    const END: usize = 257;
    const TABLE: usize = 4096;
    let mut lengths = [1_u64; TABLE];
    let (mut next, mut width) = (END + 1, 9);
    let mut previous = None;
    let (mut buffer, mut bits) = (0_u32, 0);
    let mut total = 0;
    for byte in input {
        buffer = buffer << 8 | u32::from(*byte);
        bits += 8;
        if bits < width {
            continue;
        }
        bits -= width;
        let code = (buffer >> bits) as usize & ((1 << width) - 1);
        match code {
            CLEAR => {
                (next, width, previous) = (END + 1, 9, None);
                continue;
            }
            END => break,
            _ => {}
        }
        let length = match previous {
            _ if code < next => lengths[code],
            Some(previous) if code == next => previous + 1,
            _ => break, // not a valid stream; the decoder stops here too
        };
        total += length;
        if total > left {
            break;
        }
        if let Some(previous) = previous
            && next < TABLE
        {
            lengths[next] = previous + 1;
            next += 1;
        }
        previous = Some(length);
        if width < 12 && next + usize::from(early_change) >= 1 << width {
            width += 1;
        }
    }
    total
}

/// `z` stands for four bytes, everything else packs five characters into four.
fn ascii85_decoded(input: &[u8]) -> u64 {
    let zeros = input.iter().filter(|byte| **byte == b'z').count() as u64;
    zeros * 4 + input.len() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(filter: &str, content: Vec<u8>) -> Stream {
        let mut dict = Dictionary::new();
        dict.set("Filter", Object::Name(filter.as_bytes().to_vec()));
        Stream::new(dict, content)
    }

    /// `zlib.compress(b"abc" * 100_000)`, through `lopdf`'s own encoder.
    fn flate(content: &[u8]) -> Stream {
        let mut stream = Stream::new(Dictionary::new(), content.to_vec());
        stream.compress().unwrap();
        assert!(stream.filters().is_ok(), "compressed");
        stream
    }

    /// A plain LZW encoder, `early` as in PDF's `EarlyChange 1`.
    fn lzw(content: &[u8], early: bool) -> Vec<u8> {
        let mut table: std::collections::HashMap<Vec<u8>, usize> =
            (0..=255_u8).map(|byte| (vec![byte], byte.into())).collect();
        let (mut out, mut buffer, mut bits, mut width) = (Vec::new(), 0_u64, 0, 9);
        let mut emit = |code: usize, width: u32| {
            buffer = buffer << width | code as u64;
            bits += width;
            while bits >= 8 {
                bits -= 8;
                out.push((buffer >> bits) as u8);
            }
        };
        emit(256, width);
        let (mut word, mut next) = (Vec::new(), 258);
        for byte in content {
            let mut longer = word.clone();
            longer.push(*byte);
            if table.contains_key(&longer) {
                word = longer;
                continue;
            }
            emit(table[&word], width);
            if next < 4096 {
                table.insert(longer, next);
                next += 1;
                // The decoder's table is one entry behind the encoder's.
                if width < 12 && next - 1 + usize::from(early) >= 1 << width {
                    width += 1;
                }
            }
            word = vec![*byte];
        }
        emit(table[&word], width);
        emit(257, width);
        emit(0, 7);
        out
    }

    #[test]
    fn flate_sizes_match_the_real_decoder() {
        for content in [b"abc".repeat(100_000), b" ".repeat(5_000_000)] {
            let stream = flate(&content);
            assert_eq!(decoded_size(&stream), Some(content.len() as u64));
            assert_eq!(stream.decompressed_content().unwrap(), content);
        }
    }

    #[test]
    fn lzw_sizes_match_the_real_decoder_across_every_code_width() {
        let mut noise = 7_u32;
        let varied: Vec<u8> = (0..60_000)
            .map(|_| {
                noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (noise >> 16) as u8 % 7
            })
            .collect();
        for content in [varied, vec![b' '; 300_000]] {
            for early in [true, false] {
                let mut stream = stream("LZWDecode", lzw(&content, early));
                let mut params = Dictionary::new();
                params.set("EarlyChange", i64::from(early));
                stream.dict.set("DecodeParms", params);
                assert_eq!(stream.decompressed_content().unwrap(), content, "{early}");
                assert_eq!(decoded_size(&stream), Some(content.len() as u64), "{early}");
            }
        }
    }

    #[test]
    fn a_chain_of_filters_counts_every_step() {
        let inner = flate(&vec![b' '; 40_000_000]);
        let middle = inner.content.len() as u64;
        let mut outer = flate(&inner.content);
        outer.dict.set(
            "Filter",
            vec![Object::from("FlateDecode"), Object::from("FlateDecode")],
        );
        assert_eq!(decoded_size(&outer), Some(40_000_000 + middle));
        assert_eq!(decoded_size(&flate(&vec![b' '; 70_000_000])), None);
    }

    #[test]
    fn a_row_longer_than_the_data_is_not_allocated() {
        let mut stream = flate(&[0; 4_000]);
        for (columns, size) in [(9, Some(4_000)), (3_000_000_000, None), (i64::MAX, None)] {
            let mut params = Dictionary::new();
            params.set("Predictor", 12);
            params.set("Colors", 3);
            params.set("Columns", columns);
            stream.dict.set("DecodeParms", params);
            assert_eq!(decoded_size(&stream), size, "{columns}");
        }
    }

    #[test]
    fn undecodable_streams_weigh_what_they_hold() {
        assert_eq!(decoded_size(&stream("DCTDecode", vec![1; 500])), Some(500));
        assert_eq!(
            decoded_size(&stream("FlateDecode", vec![0xFF; 50])),
            Some(0)
        );
        assert_eq!(decoded_size(&stream("FlateDecode", vec![1])), Some(0));
        assert_eq!(
            decoded_size(&Stream::new(Dictionary::new(), vec![1; 9])),
            Some(9)
        );
    }

    #[test]
    fn tokens_never_undercount_dense_content() {
        assert_eq!(tokens(b"0 0 0 0 "), 4);
        assert_eq!(tokens(b"1q1q"), 4, "numbers and operators need no space");
        assert!(tokens(b"-1-1.1.1") >= 4);
        assert_eq!(tokens(b"   \n\n "), 0);
        assert_eq!(
            tokens(b"/F1 12 Tf (text) Tj"),
            8,
            "three too many, never too few"
        );
    }
}
