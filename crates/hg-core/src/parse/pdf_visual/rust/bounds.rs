//! `hayro` reserves memory for pictures by the size that the file claims, and unpacks streams
//! without a limit. A file of one kilobyte could end the program that way, and unlike a panic
//! that cannot be caught. So the sizes are checked before anything is drawn, as `hayro` itself
//! reads them: another parser might understand a hostile file differently.

use hayro::hayro_syntax::content::TypedIter;
use hayro::hayro_syntax::content::ops::TypedInstruction;
use hayro::hayro_syntax::object::{Array, Dict, Object, Stream};
use hayro::hayro_syntax::{Filter, Pdf, page::Page};
use pdf_extract::{Dictionary, Object as Value, Stream as Packed};

use crate::parse::pdf_guard::weight::{MAX_STREAM_BYTES, decoded_within};

mod codec;

/// A sheet of A0 at 400 dots per inch still fits.
const MAX_PICTURE_PIXELS: u64 = 256_000_000;
/// Four bytes for each of them.
const MAX_PICTURE_BYTES: u64 = 4 * MAX_PICTURE_PIXELS;
const LARGE_PICTURE: &str = "a picture in it is too large";

/// Looks at the whole document, because a page can reach a picture in many ways: forms,
/// patterns, masks, letters and notes. That includes attachments, since any stream can claim to
/// be one.
pub(super) fn check(document: &Pdf) -> Result<(), &'static str> {
    for object in document.objects() {
        let Object::Stream(stream) = object else {
            continue;
        };
        if pixels(stream.dict()).is_some() {
            if is_large_picture(&stream) {
                return Err(LARGE_PICTURE);
            }
        } else if !unpacks_within(&stream, MAX_STREAM_BYTES) {
            return Err("a page in it is too large");
        } else if let Ok(content) = stream.decoded_data()
            && holds_large_picture(&content)
        {
            return Err(LARGE_PICTURE);
        }
    }
    Ok(())
}

/// Looks at a page that has its content in several parts, after [`check`] looked at each of them.
/// `hayro` joins them, however often one is listed, and a picture may go on in the next part.
pub(super) fn check_page(page: &Page<'_>) -> Result<(), &'static str> {
    let Some(parts) = page.raw().get::<Array<'_>>(b"Contents") else {
        return Ok(());
    };
    let mut left = MAX_STREAM_BYTES;
    for part in parts.filter_iter::<Stream<'_>>() {
        let size = part
            .decoded_data()
            .map_or(0, |content| content.len() as u64);
        left = left
            .checked_sub(size + 1)
            .ok_or("its content is too large")?;
    }
    if page.page_stream().is_some_and(holds_large_picture) {
        return Err(LARGE_PICTURE);
    }
    Ok(())
}

/// Whether drawing `stream`, which claims a size like a picture, would take too much memory.
fn is_large_picture(stream: &Stream<'_>) -> bool {
    pixels(stream.dict()).is_some_and(|pixels| pixels > MAX_PICTURE_PIXELS)
        || !unpacks_within(stream, MAX_PICTURE_BYTES)
        || codec::samples(stream).is_none_or(|samples| samples > MAX_PICTURE_PIXELS)
}

/// The size that `dict` claims for a picture. `None` for anything else.
fn pixels(dict: &Dict<'_>) -> Option<u64> {
    let width = largest(dict, [b"Width", b"W"])?;
    Some(u64::from(width) * u64::from(largest(dict, [b"Height", b"H"])?))
}

/// Pictures inside a page use the short names, and `hayro` reads both names in both places.
fn largest(dict: &Dict<'_>, names: [&[u8]; 2]) -> Option<u32> {
    names.iter().filter_map(|name| dict.get::<u32>(*name)).max()
}

/// Pictures can also stand in the middle of the drawing commands.
fn holds_large_picture(content: &[u8]) -> bool {
    if !content.windows(2).any(|pair| pair == b"BI") {
        return false;
    }
    let mut commands = TypedIter::new(content);
    while let Some(command) = commands.next() {
        if let TypedInstruction::InlineImage(picture) = command
            && pixels(picture.0.dict()).is_some()
            && is_large_picture(picture.0)
        {
            return true;
        }
    }
    false
}

/// Whether the filters of `stream` make at most `limit` bytes. Those for pictures are left to
/// [`codec`].
fn unpacks_within(stream: &Stream<'_>, limit: u64) -> bool {
    let raw = stream.raw_data();
    let filters = codec::filters(stream);
    // The most that each filter can make of one byte. Hardly any real stream gets past this.
    let growth = filters.iter().map(|filter| match filter {
        Filter::FlateDecode => 1032,
        Filter::LzwDecode => 2731,
        Filter::RunLengthDecode => 64,
        Filter::Ascii85Decode => 4,
        _ => 1,
    });
    let most = growth.fold(raw.len() as u64, u64::saturating_mul);
    if most <= limit {
        return true;
    }
    // The measure below does not know this one, which is fine to undo: it makes less, not more.
    let (raw, filters) = match filters.split_first() {
        Some((first @ Filter::AsciiHexDecode, rest)) => match codec::unpacked(&raw, &[*first]) {
            Some(data) => (data.into(), rest.to_vec()),
            None => return true, // nor can `hayro` read it
        },
        _ => (raw, filters),
    };
    let packed = filters
        .iter()
        .take_while(|filter| !codec::is_picture(filter));
    let names = packed.clone().map_while(|filter| match filter {
        Filter::FlateDecode => Some("FlateDecode"),
        Filter::LzwDecode => Some("LZWDecode"),
        Filter::Ascii85Decode => Some("ASCII85Decode"),
        _ => None,
    });
    let names: Vec<Value> = names.map(Value::from).collect();
    if names.len() < packed.count() {
        return false;
    }
    // LZW comes in two forms that differ in size. Which one it is does not matter here.
    [0, 1].into_iter().all(|early_change| {
        let mut params = Dictionary::new();
        params.set("EarlyChange", early_change);
        let mut dict = Dictionary::new();
        dict.set("Filter", names.clone());
        dict.set("DecodeParms", params);
        decoded_within(&Packed::new(dict, raw.to_vec()), limit).is_some()
    })
}
