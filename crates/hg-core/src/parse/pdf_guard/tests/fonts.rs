//! Fonts whose own streams end the program, because `pdf-extract` reads them down the stack or
//! writes them out in full.

use super::*;

const MAP: &str = "ToUnicode";

/// A page of prose in a sound font, and one in a font whose `key` is `content`. Both pages
/// are read on a stack of 2 MB, which is what a blocking worker has.
fn read(key: &'static str, content: Vec<u8>, shown: &str) -> Vec<String> {
    let contents = plain(&[&show("F1", PROSE), &show("F2", shown)]);
    let file = bytes(document(contents, |doc, fonts| {
        let mut font = fonts.get(b"F1").unwrap().as_dict().unwrap().clone();
        let content = doc.add_object(compressed(content.clone()));
        // The extractor follows a reference to a reference, too.
        let content = doc.add_object(Object::Reference(content));
        match key {
            "FontFile" => {
                font.remove(b"Encoding");
                font.set("FontDescriptor", dict([(key, content.into())]));
            }
            "Encoding" => {
                let descendant = dict([
                    ("Type", name("Font")),
                    ("Subtype", name("CIDFontType2")),
                    ("BaseFont", name("Helvetica")),
                    ("FontDescriptor", Dictionary::new().into()),
                ]);
                font.set("Subtype", name("Type0"));
                font.set("DescendantFonts", vec![descendant.into()]);
                font.set(key, content);
            }
            _ => font.set(key, content),
        }
        fonts.set("F2", font);
    }));
    let reader = std::thread::Builder::new().stack_size(2 * 1024 * 1024);
    let reader = reader.spawn(move || extract_pages(&file, "a.pdf").unwrap());
    reader.unwrap().join().unwrap()
}

#[test]
fn brackets_without_end_in_a_font_do_not_end_the_program() {
    for (key, opening) in [
        (MAP, "["),
        (MAP, "("),
        (MAP, "[("),
        (MAP, "<</a "),
        ("Encoding", "["),
        ("FontFile", "{"),
    ] {
        let content = opening.repeat(100_000).into_bytes();
        let pages = read(key, content, PROSE);
        assert!(pages[0].contains(PROSE), "{key} {opening}");
        if key != "Encoding" {
            assert!(
                pages[1].contains(PROSE),
                "{key} {opening}: its letters are known without it"
            );
        }
    }
}

#[test]
fn as_deep_as_allowed_is_safe_to_read() {
    for (key, open, close) in [
        (MAP, "[", "]"),
        (MAP, "(", ")"),
        (MAP, "<</a ", ">>"),
        ("FontFile", "{", "}"),
    ] {
        let deep = cmap::MAX_DEPTH;
        let content = format!("{}1{} ", open.repeat(deep), close.repeat(deep));
        let pages = read(key, content.into_bytes(), PROSE);
        assert!(pages[1].contains(PROSE), "{key} {open}");
    }
}

#[test]
fn the_unreadable_part_of_a_font_program_is_not_measured() {
    // What follows `eexec` is encrypted, and looks like anything.
    let clear = b"%!PS-AdobeFont-1.0: A\n/Encoding 256 array\ndup 65 /B put\nreadonly def\n\
        currentfile eexec\n\xD9";
    let content = [&clear[..], &b"[".repeat(5_000)].concat();
    let pages = read("FontFile", content, "A");
    assert_eq!(pages[1].trim(), "B", "the letters its program names");
}

#[test]
fn a_character_map_of_every_possible_code_is_dropped() {
    for range in [
        "<00000000> <FFFFFFFF> <0000>",
        "(\\000\\000\\000\\000) (\\377\\377\\377\\377) <0000>",
        "% endbfrange\n<00000000> <FFFFFFFF> <0000>",
    ] {
        let map = format!(
            "/CIDInit /ProcSet findresource begin begincmap 1 beginbfrange {range} endbfrange \
             endcmap end"
        );
        let pages = read(MAP, map.into_bytes(), PROSE);
        assert!(pages[1].contains(PROSE), "{range}");
    }
}

#[test]
fn a_letter_that_stands_for_a_whole_book_is_not_repeated_without_end() {
    let map = format!("1 beginbfchar <41> <{}> endbfchar", "0042".repeat(100_000));
    // 200 MB of text, from a file of a few kilobytes.
    let pages = read(MAP, map.into_bytes(), &"A".repeat(2_000));
    assert!(pages[0].contains(PROSE));
    assert!(pages[1].contains("BBB"), "it keeps what fits");
    assert!(pages[1].len() as u64 <= MAX_STREAM_BYTES);
}
