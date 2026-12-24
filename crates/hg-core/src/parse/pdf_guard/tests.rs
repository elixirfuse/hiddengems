//! Files that are small on disk and huge in memory, and pages one bad feature used to take
//! the whole document down with. Built with `lopdf` itself.

use pdf_extract::{Dictionary, Document, Object, ObjectId, Stream};

use super::*;
use crate::parse::pdf::{PdfPageKind, classify_pages};

mod fonts;
mod held;
mod lengths;
mod locked;
mod overlap;

const PROSE: &str = "This page holds a perfectly ordinary paragraph of readable text.";

fn show(font: &str, text: &str) -> Vec<u8> {
    format!("BT /{font} 12 Tf 72 700 Td ({text}) Tj ET ").into_bytes()
}

fn dict<const N: usize>(entries: [(&str, Object); N]) -> Dictionary {
    entries.into_iter().collect()
}

fn name(value: &str) -> Object {
    Object::Name(value.as_bytes().to_vec())
}

fn compressed(content: Vec<u8>) -> Stream {
    let mut stream = Stream::new(Dictionary::new(), content);
    stream.compress().unwrap();
    stream
}

/// A document with one page per content stream. `/F1` works; `extra` adds to the resources.
fn document(contents: Vec<Stream>, extra: impl Fn(&mut Document, &mut Dictionary)) -> Document {
    let mut doc = Document::with_version("1.5");
    let mut fonts = dict([(
        "F1",
        Object::Dictionary(dict([
            ("Type", name("Font")),
            ("Subtype", name("Type1")),
            ("BaseFont", name("Helvetica")),
            ("Encoding", name("WinAnsiEncoding")),
        ])),
    )]);
    extra(&mut doc, &mut fonts);
    let pages = doc.new_object_id();
    let kids: Vec<Object> = contents
        .into_iter()
        .map(|content| {
            let content = doc.add_object(content);
            let page = dict([
                ("Type", name("Page")),
                ("Parent", pages.into()),
                ("Contents", content.into()),
            ]);
            doc.add_object(page).into()
        })
        .collect();
    let root = dict([
        ("Type", name("Pages")),
        ("Count", (kids.len() as i64).into()),
        ("Kids", kids.into()),
        ("Resources", dict([("Font", fonts.into())]).into()),
        (
            "MediaBox",
            vec![0.into(), 0.into(), 612.into(), 792.into()].into(),
        ),
    ]);
    doc.objects.insert(pages, root.into());
    let catalog = doc.add_object(dict([("Type", name("Catalog")), ("Pages", pages.into())]));
    doc.trailer.set("Root", catalog);
    doc
}

/// Resources of its own for every page, with one entry that a page could draw.
fn with_xobject(mut doc: Document) -> Document {
    for page in doc.page_iter().collect::<Vec<_>>() {
        let parent = doc.get_dictionary(page).unwrap().get(b"Parent").unwrap();
        let parent = doc.get_dictionary(parent.as_reference().unwrap()).unwrap();
        let mut resources = parent.get(b"Resources").unwrap().as_dict().unwrap().clone();
        resources.set("XObject", Dictionary::new());
        let page = doc.get_dictionary_mut(page).unwrap();
        page.set("Resources", resources);
    }
    doc
}

fn bytes(mut doc: Document) -> Vec<u8> {
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

fn modern(mut doc: Document) -> Vec<u8> {
    let mut out = Vec::new();
    doc.save_modern(&mut out).unwrap();
    out
}

fn plain(contents: &[&[u8]]) -> Vec<Stream> {
    let stream = |content: &&[u8]| Stream::new(Dictionary::new(), content.to_vec());
    contents.iter().map(stream).collect()
}

fn too_big(bytes: &[u8]) {
    match extract_pages(bytes, "a.pdf") {
        Err(Error::Parse(error)) => assert_eq!(error.kind, ParseErrorKind::TooLarge, "{error}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// The middle page is unreadable; its neighbours are not.
fn only_the_middle_page_is_lost(pages: &[String]) {
    assert_eq!(pages.len(), 3);
    assert!(
        pages[0].contains(PROSE) && pages[2].contains(PROSE),
        "{pages:?}"
    );
    assert_eq!(classify_pages(pages)[1].kind, PdfPageKind::Visual);
}

#[test]
fn a_page_that_inflates_without_end_is_left_empty() {
    let prose = show("F1", PROSE);
    // 100 MB of drawing in 100 KB, and the same behind two filters.
    let bomb = compressed(b"q Q\n".repeat(25_000_000));
    let mut twice = compressed(bomb.content.clone());
    twice
        .dict
        .set("Filter", vec![name("FlateDecode"), name("FlateDecode")]);
    for heavy in [bomb, twice] {
        let mut contents = plain(&[&prose, b"", &prose]);
        contents[1] = heavy;
        let file = bytes(document(contents, |_, _| {}));
        assert!(file.len() < 200_000, "{}", file.len());
        only_the_middle_page_is_lost(&extract_pages(&file, "a.pdf").unwrap());
    }
}

#[test]
fn a_page_with_too_many_operations_is_left_empty() {
    // Well inside the size limit, but each byte pair becomes an object.
    let prose = show("F1", PROSE);
    let mut contents = plain(&[&prose, b"", &prose]);
    contents[1] = compressed(b"0 ".repeat(9_000_000));
    let doc = document(contents, |_, _| {});
    only_the_middle_page_is_lost(&extract_pages(&bytes(doc.clone()), "a.pdf").unwrap());
    let (pages, pictures) = read_pages(&bytes(with_xobject(doc)), "a.pdf").unwrap();
    only_the_middle_page_is_lost(&pages);
    assert_eq!(
        pictures,
        [false, true, false],
        "what nobody read may be a scan"
    );
}

#[test]
fn one_stream_listed_many_times_counts_every_time() {
    let mut doc = document(plain(&[b""]), |_, _| {});
    let content = doc.add_object(compressed(b" ".repeat(40_000_000)));
    let page = doc.page_iter().next().unwrap();
    let list = vec![Object::from(content); 1_000];
    doc.get_dictionary_mut(page).unwrap().set("Contents", list);
    // One page costs 40 GB, which no budget covers.
    too_big(&bytes(doc.clone()));
    too_big(&bytes(with_xobject(doc.clone())));
    // This fits the budget, but not one page.
    let list = vec![Object::from(content); 10];
    doc.get_dictionary_mut(page).unwrap().set("Contents", list);
    let (_, pictures) = read_pages(&bytes(with_xobject(doc)), "a.pdf").unwrap();
    assert_eq!(pictures, [true], "its content was not joined to look");
}

#[test]
fn object_streams_are_checked_before_they_are_unpacked() {
    let modern_file = modern(document(plain(&[&show("F1", PROSE)]), |_, _| {}));
    let pages = extract_pages(&modern_file, "a.pdf").unwrap();
    assert!(pages[0].contains(PROSE), "the format itself still works");

    // One by size, one by the number of objects it holds.
    let numbers = [b"9 0 [".to_vec(), b"0 ".repeat(9_000_000), b"]".to_vec()].concat();
    for heavy in [b" ".repeat(70_000_000), numbers] {
        let mut doc = document(plain(&[&show("F1", PROSE)]), |_, _| {});
        let mut stream = compressed(heavy);
        // `lopdf` does not write a stream it takes for a stale object stream.
        stream.dict.set("Type", name("ObjStX"));
        stream.dict.set("N", 1);
        stream.dict.set("First", 4);
        doc.add_object(stream);
        let mut file = bytes(doc);
        let at = file.windows(6).position(|word| word == b"ObjStX").unwrap();
        file[at + 5] = b'm';
        too_big(&file);
    }
}

/// A file whose only cross-reference table is `table`.
fn with_xref_stream(table: Stream) -> Vec<u8> {
    let mut out = b"%PDF-1.5\n".to_vec();
    let at = out.len();
    out.extend_from_slice(b"1 0 obj\n<< /Type /XRef /Size 9 /Root 2 0 R");
    for (key, value) in table.dict.iter() {
        let key = String::from_utf8_lossy(key).into_owned();
        out.extend_from_slice(format!(" /{key} {value:?}").as_bytes());
    }
    out.extend_from_slice(b" >>\nstream\n");
    out.extend_from_slice(&table.content);
    out.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{at}\n%%EOF\n").as_bytes());
    out
}

#[test]
fn cross_reference_streams_are_checked_before_they_are_decoded() {
    let widths = |widths: [i64; 3]| Object::from(widths.map(Object::from).to_vec());
    let mut bomb = compressed(b"\0".repeat(80_000_000));
    bomb.dict.set("W", widths([1, 2, 1]));
    too_big(&with_xref_stream(bomb));
    // Entries of zero bytes: the loader would read them forever.
    let mut endless = Stream::new(Dictionary::new(), b"x".to_vec());
    endless.dict.set("W", widths([0, 0, 0]));
    endless
        .dict
        .set("Index", vec![0.into(), Object::from(i64::MAX)]);
    too_big(&with_xref_stream(endless));
    // Behind a classic table, through both links.
    for key in ["Prev", "XRefStm"] {
        let mut endless = Stream::new(Dictionary::new(), b"x".to_vec());
        endless.dict.set("W", widths([0, 0, 0]));
        endless
            .dict
            .set("Index", vec![0.into(), Object::from(i64::MAX)]);
        let mut file = with_xref_stream(endless);
        let at = file.len();
        let rest = format!(
            "xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 1 /Root 2 0 R /{key} 9 >>\n\
             startxref\n{at}\n%%EOF\n"
        );
        file.extend_from_slice(rest.as_bytes());
        too_big(&file);
    }
}

#[test]
fn a_feature_the_extractor_does_not_know_costs_one_page() {
    let prose = show("F1", PROSE);
    // A font the page never defines, and the usual encoding of Chinese PDFs.
    for font in ["F9", "CJK"] {
        let contents = plain(&[&prose, &show(font, "hello"), &prose]);
        let file = bytes(document(contents, |_, fonts| {
            let descendant = dict([
                ("Type", name("Font")),
                ("Subtype", name("CIDFontType0")),
                ("BaseFont", name("STSong-Light")),
            ]);
            let font = dict([
                ("Type", name("Font")),
                ("Subtype", name("Type0")),
                ("BaseFont", name("STSong-Light")),
                ("Encoding", name("UniGB-UCS2-H")),
                ("DescendantFonts", vec![descendant.into()].into()),
            ]);
            fonts.set("CJK", font);
        }));
        only_the_middle_page_is_lost(&extract_pages(&file, "a.pdf").unwrap());
    }
}

#[test]
fn a_partly_readable_page_keeps_what_came_first() {
    let content = [show("F1", PROSE), show("F9", "lost")].concat();
    let file = bytes(document(plain(&[&content]), |_, _| {}));
    let pages = extract_pages(&file, "a.pdf").unwrap();
    assert!(pages[0].contains(PROSE) && !pages[0].contains("lost"));
}

#[test]
fn pixels_are_not_read_as_drawing_commands() {
    let content = [b"/Pic Do ".to_vec(), show("F1", PROSE)].concat();
    let mut doc = document(plain(&[&content]), |_, _| {});
    let mut image = compressed(b"BT (pixels) Tj ".repeat(10_000_000));
    image.dict.set("Subtype", name("Image"));
    let image: ObjectId = doc.add_object(image);
    let page = doc.page_iter().next().unwrap();
    let fonts = doc.get_dictionary(page).unwrap().get(b"Parent").unwrap();
    let parent = doc.get_dictionary(fonts.as_reference().unwrap()).unwrap();
    let mut resources = parent.get(b"Resources").unwrap().as_dict().unwrap().clone();
    resources.set("XObject", dict([("Pic", image.into())]));
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("Resources", resources);
    let pages = extract_pages(&bytes(doc), "a.pdf").unwrap();
    assert!(pages[0].contains(PROSE), "{pages:?}");
}

#[test]
fn long_documents_do_not_cost_the_square_of_their_length() {
    let prose = show("F1", PROSE);
    let time = |count: usize| {
        let file = bytes(document(plain(&vec![prose.as_slice(); count]), |_, _| {}));
        let started = std::time::Instant::now();
        assert_eq!(extract_pages(&file, "a.pdf").unwrap().len(), count);
        started.elapsed()
    };
    // Listing all pages for each page made this 16 times slower, not 4.
    let (short, long) = (time(1_000), time(4_000));
    assert!(long < short * 10, "{short:?} then {long:?}");
}

#[test]
fn a_scan_is_told_from_a_blank_page() {
    let contents: [&[u8]; 4] = [b"/Pic Do ", b"/Outer Do ", b"/Empty Do ", b" "];
    let mut doc = document(plain(&contents), |_, _| {});
    let form = |doc: &mut Document, content: &[u8], drawn: Option<ObjectId>| {
        let mut form = Stream::new(dict([("Subtype", name("Form"))]), content.to_vec());
        if let Some(id) = drawn {
            let resources = dict([("XObject", dict([("Pic", id.into())]).into())]);
            form.dict.set("Resources", resources);
        }
        doc.add_object(form)
    };
    let image = Stream::new(dict([("Subtype", name("Image"))]), vec![0; 9]);
    let image = doc.add_object(image);
    let outer = form(&mut doc, b"/Pic Do ", Some(image));
    let empty = form(&mut doc, b"0 0 m ", None);
    // Listed for every page, as producers do: only drawing it counts.
    let listed = dict([
        ("Pic", image.into()),
        ("Outer", outer.into()),
        ("Empty", empty.into()),
    ]);
    for page in doc.page_iter().collect::<Vec<_>>() {
        let resources = dict([("XObject", listed.clone().into())]);
        let page = doc.get_dictionary_mut(page).unwrap();
        page.set("Resources", resources);
    }
    let (_, pictures) = read_pages(&bytes(doc), "a.pdf").unwrap();
    assert_eq!(pictures, [true, true, false, false]);
}
