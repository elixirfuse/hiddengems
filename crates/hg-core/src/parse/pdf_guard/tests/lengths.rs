//! Small files that make `lopdf`'s own loader read or unpack one object for each reference
//! to it. The limit is generous: these take milliseconds, and took seconds and gigabytes.

use std::time::{Duration, Instant};

use super::*;

/// A file with a cross-reference stream: `objects` at offsets, `packed` as
/// `(number, container)`. Object 1 must be the catalog.
fn file(objects: &[(u32, Vec<u8>)], packed: &[(u32, u32)]) -> Vec<u8> {
    let mut out = b"%PDF-1.5\n".to_vec();
    let mut rows: Vec<(u32, u8, u32)> = packed.iter().map(|(n, c)| (*n, 2, *c)).collect();
    for (number, object) in objects {
        rows.push((*number, 1, out.len() as u32));
        out.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let (mut index, mut table) = (String::new(), Vec::new());
    for (number, kind, place) in rows {
        index.push_str(&format!("{number} 1 "));
        table.push(kind);
        table.extend_from_slice(&place.to_be_bytes());
        table.push(0);
    }
    let at = out.len();
    let head = format!(
        "9999 0 obj\n<< /Type /XRef /Size 10000 /Root 1 0 R /W [1 4 1] /Index [{index}] \
         /Length {} >>\nstream\n",
        table.len()
    );
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(&table);
    out.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{at}\n%%EOF\n").as_bytes());
    out
}

fn stream(entries: &str, content: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {entries} >>\nstream\n").into_bytes();
    out.extend_from_slice(content);
    out.extend_from_slice(b"\nendstream");
    out
}

/// One page, whose content has `length` as its entry. Object 6 is an object stream.
fn page(container: &[u8], length: &str) -> Vec<(u32, Vec<u8>)> {
    let objects: [&[u8]; 6] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>",
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
        &stream(length, &show("F1", PROSE)),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        container,
    ];
    (1..).zip(objects.map(<[u8]>::to_vec)).collect()
}

/// An object stream. The padding keeps `lopdf` from leaving a short one uncompressed.
fn container(index: &str, objects: &[u8]) -> Vec<u8> {
    let content = [index.as_bytes(), objects, &b" ".repeat(200)].concat();
    let packed = compressed(content);
    let entries = format!(
        "/Type /ObjStm /N 1 /First {} /Filter /FlateDecode /Length {}",
        index.len(),
        packed.content.len()
    );
    stream(&entries, &packed.content)
}

fn direct_length() -> String {
    format!("/Length {}", show("F1", PROSE).len())
}

fn readable_soon(file: &[u8]) {
    let begun = Instant::now();
    let pages = extract_pages(file, "a.pdf").unwrap();
    assert!(pages[0].contains(PROSE), "{pages:?}");
    assert!(
        begun.elapsed() < Duration::from_secs(3),
        "{:?}",
        begun.elapsed()
    );
}

#[test]
fn a_length_stored_elsewhere_is_used() {
    let length = show("F1", PROSE).len().to_string();
    let container = container("7 0 ", length.as_bytes());
    readable_soon(&file(&page(&container, "/Length 7 0 R"), &[(7, 6)]));
    let mut objects = page(&container, "/Length 8 0 R");
    objects.push((8, length.into_bytes()));
    readable_soon(&file(&objects, &[]));
}

#[test]
fn an_old_copy_in_another_object_stream_is_not_used() {
    let length = show("F1", PROSE).len().to_string();
    let mut objects = page(&container("7 0 ", b"3"), "/Length 7 0 R");
    objects.push((8, container("7 0 ", length.as_bytes())));
    readable_soon(&file(&objects, &[(7, 8)]));
}

#[test]
fn many_streams_with_a_length_in_one_object_stream_unpack_it_once() {
    let length = show("F1", PROSE).len().to_string();
    let container = container(
        "7 0 ",
        &[length.as_bytes(), &b" ".repeat(30_000_000)].concat(),
    );
    let mut objects = page(&container, "/Length 7 0 R");
    objects.extend((10..100).map(|number| (number, stream("/Length 7 0 R", b"x"))));
    readable_soon(&file(&objects, &[(7, 6)]));
}

#[test]
fn a_long_object_used_as_a_length_is_read_once() {
    let mut objects = page(&container("7 0 ", b"0"), &direct_length());
    objects.push((9, [b"[", &*b"0 ".repeat(100_000), b"]"].concat()));
    objects.extend((10..400).map(|number| (number, stream("/Length 9 0 R", b"x"))));
    readable_soon(&file(&objects, &[]));
}

#[test]
fn an_object_stream_that_lists_one_object_many_times_is_read_once() {
    let index: String = (100..140).map(|number| format!("{number} 0 ")).collect();
    let numbers = [b"[", &*b"0 ".repeat(500_000), b"]"].concat();
    let objects = page(&container(&index, &numbers), &direct_length());
    readable_soon(&file(&objects, &[]));
}
