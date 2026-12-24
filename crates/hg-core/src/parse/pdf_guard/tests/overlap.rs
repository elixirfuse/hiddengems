//! Small files that make the loader read the same bytes again and again. The limits are
//! generous; without the checks these take minutes or gigabytes.

use std::time::{Duration, Instant};

use pdf_extract::xref::XrefType;

use super::*;

const ROOT: &[u8] = b"<< /Type /Catalog /Pages 2 0 R >>";
const PAGES: &[u8] = b"<< /Type /Pages /Count 0 /Kids [] >>";

/// A file with these objects, numbered from 1, and a table that has the last one `again`
/// more times. Tables are compressed, so an entry costs next to nothing.
fn repeated(last: &[u8], again: usize) -> Vec<u8> {
    let mut out = b"%PDF-1.5\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in [ROOT, PAGES, last].iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    offsets.extend(std::iter::repeat_n(offsets[2], again));
    with_table(out, &offsets)
}

fn with_table(mut out: Vec<u8>, offsets: &[usize]) -> Vec<u8> {
    let mut rows = vec![0; 6];
    for offset in offsets {
        rows.push(1);
        rows.extend_from_slice(&(*offset as u32).to_be_bytes());
        rows.push(0);
    }
    let table = compressed(rows);
    let (at, size) = (out.len(), offsets.len() + 1);
    let dict = format!(
        "{size} 0 obj\n<< /Type /XRef /Size {size} /W [1 4 1] /Root 1 0 R \
         /Filter /FlateDecode /Length {} >>\nstream\n",
        table.content.len()
    );
    out.extend_from_slice(dict.as_bytes());
    out.extend_from_slice(&table.content);
    out.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{at}\n%%EOF\n").as_bytes());
    out
}

fn too_big_soon(file: &[u8]) {
    let begun = Instant::now();
    too_big(file);
    assert!(
        begun.elapsed() < Duration::from_secs(20),
        "{:?}",
        begun.elapsed()
    );
}

#[test]
fn one_object_listed_many_times_is_not_read_every_time() {
    let numbers = b"0 ".repeat(50_000);
    too_big_soon(&repeated(&[b"[", &*numbers, b"]"].concat(), 200_000));
    // Without an end it never becomes an object, but is read just as far.
    too_big_soon(&repeated(&[b"[", &*numbers].concat(), 200_000));
}

#[test]
fn many_ways_to_one_object_count_as_the_same() {
    // Every entry points to another blank ahead of the same endless object.
    let mut out = repeated(b"null", 0);
    out.truncate(out.windows(7).position(|word| word == b"3 0 obj").unwrap());
    let blanks = out.len();
    out.extend(b" ".repeat(50_000));
    out.extend_from_slice(b"3 0 obj [");
    out.extend(b"0 ".repeat(50_000));
    let offsets: Vec<usize> = [9, 9 + 8 + ROOT.len() + 8]
        .into_iter()
        .chain(blanks..blanks + 50_000)
        .collect();
    too_big_soon(&with_table(out, &offsets));
}

#[test]
fn streams_inside_each_other_are_not_all_kept() {
    const HEAD: usize = 40;
    let count = 5_000;
    let mut out = repeated(b"null", 0);
    out.truncate(out.windows(7).position(|word| word == b"3 0 obj").unwrap());
    let mut offsets = vec![9, 9 + 8 + ROOT.len() + 8];
    let end = out.len() + count * HEAD;
    for number in 3..3 + count {
        offsets.push(out.len());
        let left = end - out.len() - HEAD;
        let head = format!("{number} 0 obj<</Length {left}");
        out.extend_from_slice(format!("{head:<31}>>stream\n").as_bytes());
    }
    out.extend_from_slice(b"\nendstream\nendobj\n");
    too_big_soon(&with_table(out, &offsets));
}

/// Some programs write offset 0 for every object number they left out, which leads to the
/// first object.
#[test]
fn unused_numbers_do_not_cost_the_document() {
    let mut doc = document(plain(&[&show("F1", PROSE)]), |_, _| {});
    doc.reference_table.cross_reference_type = XrefType::CrossReferenceTable;
    let mut out = bytes(doc);
    let table = out.windows(5).position(|word| word == b"xref\n").unwrap();
    let unused = "0000000000 00000 n \n".repeat(20_000);
    let trailer = out[table..]
        .windows(7)
        .position(|word| word == b"trailer")
        .unwrap();
    let mut more = format!("1000 20000\n{unused}").into_bytes();
    let rest = out.split_off(table + trailer);
    out.append(&mut more);
    out.extend_from_slice(&rest);
    assert!(extract_pages(&out, "a.pdf").unwrap()[0].contains(PROSE));
}
