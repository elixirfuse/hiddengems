//! What it costs to read the streams of a font.
//!
//! `pdf-extract` writes out each range of a `ToUnicode` map entry by entry, so the forty
//! bytes of `<00000000> <FFFFFFFF> <0000>` become four billion of them. And its readers of
//! maps and font programs call themselves for each bracket, until the stack is full.

use std::collections::HashSet;

use pdf_extract::{Document, Object, ObjectId};

/// One entry for each Unicode code point, which no real map exceeds.
pub(super) const MAX_CODES: u64 = 0x11_0000;

/// Real fonts nest a handful of brackets. Ten times this many still fit on a small stack.
pub(super) const MAX_DEPTH: usize = 100;

/// Stands in for a stream that must not be read. The readers panic on an empty one, which
/// would cost the text of the page.
pub(super) const HARMLESS: &[u8] = b"0 ";

#[derive(Clone, Copy, Default)]
pub(super) struct Cost {
    /// The entries that the `beginbfrange` sections expand to.
    pub(super) codes: u64,
    /// How deep brackets and strings nest.
    pub(super) depth: usize,
}

/// Splits `content` as the readers in `pdf-extract` do, so that nothing can hide in a comment
/// or a string, and stops where they stop: at the latest at the encrypted part of a font
/// program, whose bytes look like anything.
pub(super) fn cost(content: &[u8]) -> Cost {
    let mut cost = Cost::default();
    let mut depth = 0_usize;
    let mut in_ranges = false;
    let mut codes = [0_u32; 2];
    // Within `<low> <high>` and then a string or an array of strings.
    let mut position = 0;
    let mut index = 0;
    while let Some(byte) = content.get(index) {
        let rest = &content[index..];
        index += match byte {
            b' ' | b'\t' | b'\r' | b'\n' | 0 | 0x0C | b'0'..=b'9' | b'+' | b'-' | b'.' => 1,
            b'%' => until(rest, |byte| matches!(byte, b'\r' | b'\n')),
            b'/' => 1 + until(&rest[1..], |byte| b" \t\n\r\x0C()<>[]{}/%".contains(&byte)),
            b'(' => {
                let (length, levels) = literal(rest);
                cost.depth = cost.depth.max(depth + levels);
                if in_ranges {
                    // It counts like `<...>`, but real maps never use it.
                    cost.codes = u64::MAX;
                }
                length
            }
            b'[' | b'{' | b'<' if *byte != b'<' || rest.get(1) == Some(&b'<') => {
                depth += 1;
                cost.depth = cost.depth.max(depth);
                1 + usize::from(*byte == b'<')
            }
            b'<' => {
                let end = until(rest, |byte| byte == b'>');
                if in_ranges && depth == 0 {
                    // Those in an array cost what they weigh.
                    if position < 2 {
                        codes[position] = value(&rest[..end]);
                    }
                    position = (position + 1) % 3;
                    if position == 2 {
                        let count = u64::from(codes[1].saturating_sub(codes[0])) + 1;
                        cost.codes = cost.codes.saturating_add(count);
                    }
                }
                end + 1
            }
            b']' | b'}' | b'>' if *byte != b'>' || rest.get(1) == Some(&b'>') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    position = 0;
                }
                1 + usize::from(*byte == b'>')
            }
            _ if is_operator(*byte) => {
                let length = until(rest, |byte| !is_operator(byte));
                if depth == 0 {
                    // Not equal: `true` may stand before it without a space.
                    in_ranges = rest[..length].ends_with(b"beginbfrange");
                    position = 0;
                }
                length
            }
            _ => break,
        };
    }
    cost
}

/// The streams that a font names as its character map or its program. Only these are read
/// down the stack; the bytes of others might look like deep nesting.
pub(super) fn font_streams(doc: &Document) -> HashSet<ObjectId> {
    let mut found = HashSet::new();
    for object in doc.objects.values() {
        collect(doc, object, &mut found);
    }
    found
}

/// Recursion is safe here: the parser that built the object has a nesting limit.
fn collect(doc: &Document, object: &Object, found: &mut HashSet<ObjectId>) {
    let dict = match object {
        Object::Array(items) => {
            return items.iter().for_each(|item| collect(doc, item, found));
        }
        Object::Dictionary(dict) => dict,
        Object::Stream(stream) => &stream.dict,
        _ => return,
    };
    for (key, value) in dict {
        if [&b"ToUnicode"[..], b"Encoding", b"FontFile"].contains(&key.as_slice())
            && let Ok((Some(id), Object::Stream(_))) = doc.dereference(value)
        {
            found.insert(id);
        }
        collect(doc, value, found);
    }
}

fn is_operator(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || b"*'\"".contains(&byte)
}

fn until(bytes: &[u8], end: impl Fn(u8) -> bool) -> usize {
    let found = bytes.iter().position(|byte| end(*byte));
    found.unwrap_or(bytes.len())
}

/// The length of the `(...)` string that `bytes` starts with, and how deep it nests.
fn literal(bytes: &[u8]) -> (usize, usize) {
    let (mut depth, mut deepest) = (0_usize, 0);
    let mut index = 0;
    while let Some(byte) = bytes.get(index) {
        index += 1;
        match byte {
            b'\\' if matches!(bytes.get(index), Some(b'\\' | b'(' | b')')) => index += 1,
            b'(' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    (index, deepest)
}

/// The last four bytes of a hex string, which is what the map's reader keeps.
fn value(hex: &[u8]) -> u32 {
    hex.iter()
        .filter_map(|byte| char::from(*byte).to_digit(16))
        .fold(0, |value, digit| value << 4 | digit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(content: &[u8]) -> u64 {
        cost(content).codes
    }

    #[test]
    fn ranges_count_what_they_expand_to() {
        let map = b"2 beginbfrange\n<0003> <0005> <0020>\n<10> <11> [<0041> <0042>]\n\
            <0020> <0020> <4E00> endbfrange";
        assert_eq!(codes(map), 3 + 2 + 1);
        assert_eq!(
            codes(b"1 beginbfrange <0000> <FFFF> <0000> endbfrange"),
            65_536
        );
        assert!(codes(b"1 beginbfrange <00000000> % <\n <FFFFFFFF> <0000>") > MAX_CODES);
        // Its reader takes both kinds of string, and knows comments and strings when it sees them.
        for hidden in [
            &b"1 beginbfrange (\\000\\000\\000\\000) (\\377\\377\\377\\377) <0000> endbfrange"[..],
            b"1 beginbfrange % endbfrange\n <00000000> <FFFFFFFF> <0000> endbfrange",
            b"2 beginbfrange <00> <00> [(<)] <00000000> <FFFFFFFF> <0000> endbfrange",
            b"% beginbfrange [\n 1 beginbfrange <00000000> <FFFFFFFF> <0000> endbfrange",
            b"(endbfrange \\) () % ) truebeginbfrange<00000000><FFFFFFFF><0000>",
        ] {
            let shown = String::from_utf8_lossy(hidden);
            assert!(codes(hidden) > MAX_CODES, "{shown}");
        }
        assert_eq!(codes(b"(1 beginbfrange <0000> <FFFF> <0000>)"), 0);
        assert_eq!(codes(b"1 beginbfchar <0001> <FFFF> endbfchar"), 0);
    }

    #[test]
    fn nesting_is_measured_the_way_it_is_read() {
        let depth = |content: &[u8]| cost(content).depth;
        assert_eq!(depth(b"<</a [1 (a(b\\()\\)) <41>] >> [] {}"), 4);
        assert_eq!(depth(b"/a[ % [[[\n(\\[[[) /b#5B <5B5B>]"), 2);
        assert_eq!(depth(b"dup 1 [ \x80 [[[["), 1, "nothing is read after it");
        assert_eq!(depth(b"(((("), 4, "nor closed");
        assert_eq!(depth(b""), 0);
    }
}
