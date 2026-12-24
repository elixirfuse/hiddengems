//! The formats of pictures that carry a size of their own. `hayro` reserves memory for that
//! one, whatever the page says about the picture.

use hayro::hayro_syntax::object::{Array, Dict, Object, Stream};
use hayro::hayro_syntax::{Filter, Pdf};

/// The numbers that the format of a picture unpacks to. `None` when that cannot be told, 0 for
/// formats that keep to the size that the page claims.
pub(super) fn samples(stream: &Stream<'_>) -> Option<u64> {
    let filters = filters(stream);
    let Some(at) = filters.iter().position(is_picture) else {
        return Some(0);
    };
    let (before, format) = (&filters[..at], &filters[at..]);
    let settings = settings(stream.dict());
    let read: fn(&[u8]) -> u64 = match format {
        [Filter::CcittFaxDecode] => return Some(fax_dots(stream.dict(), &settings)),
        [Filter::Jbig2Decode] => jbig2_dots,
        [Filter::JpxDecode] => jpx_samples,
        [_] => return Some(0),
        // Colors that are taken for packed data: nobody means that.
        _ => return None,
    };
    let raw = stream.raw_data();
    if before.is_empty() {
        return Some(read(&raw));
    }
    // Never used with these formats, and the picture below them would be another one.
    let changed = settings.iter().any(|settings| {
        settings.get::<u32>(b"Predictor").unwrap_or(1) != 1
            || settings.get::<u8>(b"EarlyChange") == Some(0)
    });
    // What cannot be unpacked is not drawn either.
    (!changed).then(|| unpacked(&raw, before).map_or(0, |data| read(&data)))
}

/// Without the one for encryption, which `raw_data` has undone.
pub(super) fn filters(stream: &Stream<'_>) -> Vec<Filter> {
    let filters = stream.filters();
    let skip = usize::from(filters.first() == Some(&Filter::Crypt));
    filters.into_iter().skip(skip).collect()
}

pub(super) fn is_picture(filter: &Filter) -> bool {
    use Filter::{CcittFaxDecode, DctDecode, Jbig2Decode, JpxDecode};
    matches!(filter, CcittFaxDecode | DctDecode | Jbig2Decode | JpxDecode)
}

/// `data` after `filters`, by way of a file with nothing else in it: `hayro` has to do this
/// itself, because another reader might understand hostile data differently.
pub(super) fn unpacked(data: &[u8], filters: &[Filter]) -> Option<Vec<u8>> {
    let mut start = b"%PDF-1.7\n".to_vec();
    let mut places = Vec::new();
    let mut add = |object: &str| {
        places.push(start.len());
        start.extend_from_slice(format!("{} 0 obj\n{object}", places.len()).as_bytes());
    };
    let names: Vec<_> = filters.iter().map(name).collect::<Option<_>>()?;
    let (length, names) = (data.len(), names.concat());
    add("<</Type/Catalog/Pages 2 0 R>>\nendobj\n");
    add("<</Type/Pages/Kids[3 0 R]/Count 1>>\nendobj\n");
    add("<</Type/Page/Parent 2 0 R/Contents 4 0 R>>\nendobj\n");
    add(&format!("<</Length {length}/Filter[{names}]>>stream\n"));
    let mut file = [&start, data, b"\nendstream\nendobj\n"].concat();
    let table = file.len();
    file.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for place in places {
        file.extend_from_slice(format!("{place:010} 00000 n \n").as_bytes());
    }
    let end = format!("trailer<</Size 5/Root 1 0 R>>\nstartxref\n{table}\n%%EOF");
    file.extend_from_slice(end.as_bytes());
    let document = Pdf::new(file).expect("a sound file");
    let page = document.pages().first().expect("its only page");
    page.page_stream().map(<[u8]>::to_vec)
}

fn name(filter: &Filter) -> Option<&'static str> {
    match filter {
        Filter::AsciiHexDecode => Some("/ASCIIHexDecode"),
        Filter::Ascii85Decode => Some("/ASCII85Decode"),
        Filter::LzwDecode => Some("/LZWDecode"),
        Filter::FlateDecode => Some("/FlateDecode"),
        Filter::RunLengthDecode => Some("/RunLengthDecode"),
        _ => None,
    }
}

/// What `dict` says about its filters, whichever of them it is for.
fn settings<'a>(dict: &Dict<'a>) -> Vec<Dict<'a>> {
    let mut settings = Vec::new();
    for name in [&b"DecodeParms"[..], b"DP"] {
        settings.extend(dict.get::<Dict<'_>>(name));
        if let Some(list) = dict.get::<Array<'_>>(name) {
            settings.extend(list.iter::<Object<'_>>().filter_map(Object::into_dict));
        }
    }
    settings
}

/// The width of a fax stands in the settings, and counts when the picture has another one.
fn fax_dots(dict: &Dict<'_>, settings: &[Dict<'_>]) -> u64 {
    const USUAL_WIDTH: u64 = 1728;
    let widths = settings.iter().filter_map(|s| s.get::<usize>(b"Columns"));
    let width = widths.map(|width| width as u64).max();
    let rows = settings.iter().filter_map(|s| s.get::<u32>(b"Rows")).max();
    let height = rows.max(super::largest(dict, [b"Height", b"H"]));
    let width = width.unwrap_or(0).max(USUAL_WIDTH);
    width.saturating_mul(height.unwrap_or(0).into())
}

fn jbig2_dots(data: &[u8]) -> u64 {
    let settings = hayro_jbig2::DecodeSettings::default();
    let page = hayro_jbig2::Page::new_embedded(data, None, &settings);
    page.map_or(0, |page| u64::from(page.width()) * u64::from(page.height()))
}

/// The largest of all headers in `data`, because the real one need not be the first. Each color
/// takes four bytes for a dot, as many as other pictures take for all of theirs.
fn jpx_samples(data: &[u8]) -> u64 {
    const START: &[u8] = b"\xFF\x4F\xFF\x51";
    let at = (0..data.len()).filter(|at| data[*at..].starts_with(START));
    let sizes = at.filter_map(|at| {
        let header = &data[at + START.len()..];
        let (dots, colors) = jpx_size(header)?;
        // A palette, which stands before the header, makes `hayro` unpack the full size.
        let has_palette = || data[..at].windows(4).any(|name| name == b"pclr");
        let scan = colors <= 4 && is_reducible(header) && !has_palette();
        Some(dots.saturating_mul(if scan { 1 } else { colors }))
    });
    sizes.max().unwrap_or(0)
}

/// Whether the picture holds smaller versions of itself. `hayro` then unpacks the one that the
/// page needs, a quarter or less of a large scan, so its colors need not be counted. A hostile
/// page can still ask for all of it, which takes what any other picture of that size may take.
fn is_reducible(header: &[u8]) -> bool {
    const STYLE: u8 = 0x52;
    const STYLE_OF_ONE_COLOR: u8 = 0x53;
    let length = |at: usize| {
        let bytes = header.get(at..)?.first_chunk::<2>()?;
        Some(usize::from(u16::from_be_bytes(*bytes)))
    };
    let mut fewest = None;
    let mut at = length(0).unwrap_or(0);
    // The segments up to the first tile, each with its kind, its length and its content.
    while let Some([0xFF, kind @ 0x50..=0x6F]) = header.get(at..at + 2) {
        let levels = match *kind {
            STYLE => header.get(at + 9),
            STYLE_OF_ONE_COLOR => header.get(at + 6),
            _ => None,
        };
        fewest = fewest.into_iter().chain(levels.copied()).min();
        let Some(length) = length(at + 2) else {
            break;
        };
        at += 2 + length;
    }
    fewest.is_some_and(|levels| levels > 0)
}

/// How many dots and colors. `None` for a header that `hayro` refuses, so that a few bytes that look like one by chance
/// are not taken for it.
fn jpx_size(header: &[u8]) -> Option<(u64, u64)> {
    // Two numbers that `hayro` skips, eight of four bytes, and how many colors follow.
    let (numbers, colors) = header.get(4..)?.split_at_checked(34)?;
    let number = |index: usize| {
        let bytes = numbers[index * 4..].first_chunk::<4>();
        bytes.map_or(0, |bytes| u64::from(u32::from_be_bytes(*bytes)))
    };
    let [right, bottom, left, top] = [0, 1, 2, 3].map(number);
    let count = usize::from(u16::from_be_bytes([numbers[32], numbers[33]]));
    let colors = colors.get(..count * 3)?.as_chunks::<3>().0;
    let [_, across, down] = *colors.first()?;
    let sound = |[depth, across, down]: &[u8; 3]| depth & 0x7F < 31 && *across > 0 && *down > 0;
    if left >= right || top >= bottom || !colors.iter().all(sound) {
        return None;
    }
    // One dot can stand for several when it does so in every color.
    let same = colors.iter().all(|color| color[1..] == [across, down]);
    let (across, down) = if same { (across, down) } else { (1, 1) };
    let length = |start: u64, end: u64, step: u8| {
        end.div_ceil(step.into())
            .saturating_sub(start.div_ceil(step.into()))
    };
    let dots = length(left, right, across).saturating_mul(length(top, bottom, down));
    Some((dots, count as u64))
}
