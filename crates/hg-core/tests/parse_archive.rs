//! ZIP files: what is read inside, and what an archive cannot make the parser do.

use std::io::{Cursor, Write};

use hiddengems_core::contract::ParsedDocument;
use hiddengems_core::error::Result;
use hiddengems_core::parse::ParserRegistry;

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in entries {
        writer.start_file(*name, options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn parse(bytes: &[u8]) -> Result<ParsedDocument> {
    ParserRegistry::with_defaults().parse(bytes, "a.zip", "application/zip")
}

#[test]
fn documents_are_read_with_their_names_also_in_nested_archives() {
    let word = zip(&[(
        "word/document.xml",
        br#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Word text</w:t></w:r></w:p></w:body></w:document>"#,
    )]);
    let inner = zip(&[("deep.csv", b"a,b\n1,2\n")]);
    let parsed = parse(&zip(&[
        ("notes/one.md", b"# One\n\nfirst"),
        ("inner.zip", &inner),
        ("letter.docx", &word),
        ("photo.png", b"\x89PNG"),
        ("main.rs", b"fn main() {}"),
        ("__MACOSX/notes/._one.md", b"junk"),
        (".git/readme.md", b"junk"),
        ("node_modules/a/readme.md", b"junk"),
    ]))
    .unwrap();
    assert_eq!(
        parsed.text,
        "--- File: inner.zip/deep.csv\na\tb\n1\t2\n\n\
         --- File: letter.docx\nWord text\n\n\
         --- File: notes/one.md\n# One\n\nfirst"
    );
    assert_eq!(parsed.meta["files"], 3);
    assert_eq!(parsed.meta["lost"], 0, "a picture is not a loss");
}

#[test]
fn names_that_start_at_the_current_folder_are_read() {
    // `tar -a -cf notes.zip .` writes them, on macOS and Windows.
    let parsed = parse(&zip(&[
        ("./a.txt", b"first"),
        ("./.hidden.txt", b"junk"),
        ("./.git/b.txt", b"junk"),
        ("./node_modules/c.txt", b"junk"),
    ]))
    .unwrap();
    assert_eq!(parsed.text, "--- File: ./a.txt\nfirst");
    assert_eq!(parsed.meta["files"], 1);
}

#[test]
fn one_damaged_document_does_not_cost_the_others() {
    let parsed = parse(&zip(&[
        ("bad.docx", b"not a docx"),
        ("good.txt", b"still here"),
    ]))
    .unwrap();
    assert_eq!(parsed.text, "--- File: good.txt\nstill here");
    assert_eq!(parsed.meta["lost"], 1);
}

#[test]
fn an_archive_where_nothing_can_be_read_is_a_failure_and_an_empty_one_is_not() {
    assert!(parse(&zip(&[("bad.docx", b"not a docx")])).is_err());
    assert!(parse(b"PK\x03\x04 broken").is_err());
    assert_eq!(parse(&zip(&[("photo.png", b"x")])).unwrap().text, "");
}

#[test]
fn nesting_ends_at_five_levels() {
    let mut bytes = zip(&[("bottom.txt", b"too deep")]);
    for _ in 0..5 {
        bytes = zip(&[("next.zip", &bytes), ("here.txt", b"level")]);
    }
    let parsed = parse(&bytes).unwrap();
    assert_eq!(parsed.text.matches("level").count(), 5);
    assert!(!parsed.text.contains("too deep"));
    assert_eq!(parsed.meta["lost"], 1);
}

#[test]
fn many_files_are_cut_off_and_counted() {
    let names: Vec<String> = (0..600).map(|n| format!("{n:03}.txt")).collect();
    let entries: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
    let parsed = parse(&zip(&entries)).unwrap();
    assert_eq!(parsed.meta["files"], 500);
    assert_eq!(parsed.meta["lost"], 100);
}

#[test]
fn nested_archives_share_one_unpacking_limit() {
    // A comment gives no text, so only the limit for unpacked bytes can end this: 2 MiB, 40
    // times, is 80 MiB and the limit is 64.
    let mut seed = 1_u32;
    let mut page = b"<a><!--".to_vec();
    page.extend((0..2 * 1024 * 1024).map(|n| {
        if n % 32 == 0 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        }
        b'a' + (seed >> 27) as u8 % 26
    }));
    page.extend(b"--></a>");
    let inner = zip(&[("a.xml", &page), ("b.xml", &page)]);
    let names: Vec<String> = (0..20).map(|n| format!("{n:02}.zip")).collect();
    let entries: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &inner[..])).collect();
    let parsed = parse(&zip(&entries)).unwrap();
    let files = parsed.meta["files"].as_u64().unwrap();
    assert!((28..=32).contains(&files), "{files} files read");
    assert!(parsed.meta["lost"].as_u64() > Some(0));
}

#[test]
fn nested_entries_are_sniffed_by_content() {
    let word = zip(&[
        ("[Content_Types].xml", b"<Types/>"),
        (
            "word/document.xml",
            br#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Hidden Word</w:t></w:r></w:p></w:body></w:document>"#,
        ),
    ]);
    let inner_zip = zip(&[("inside.txt", b"From inner zip")]);
    let png = {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    };
    let parsed = parse(&zip(&[
        ("report.txt", &word),
        ("notes.txt", &png),
        ("mystery", br"{\rtf1 Extensionless RTF}"),
        ("inner.txt", &inner_zip),
        ("random_blob", b"\x00\x01\x02\x03"),
    ]))
    .unwrap();
    assert!(parsed.text.contains("Hidden Word"), "{}", parsed.text);
    assert!(parsed.text.contains("Extensionless RTF"), "{}", parsed.text);
    assert!(parsed.text.contains("From inner zip"), "{}", parsed.text);
    assert!(!parsed.text.contains("PNG"), "{}", parsed.text);
    assert_eq!(parsed.meta["files"], 3);
    assert_eq!(parsed.meta["lost"], 0);
}

#[test]
fn pictures_do_not_cost_the_documents_after_them() {
    let mut icon = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut icon, image::ImageFormat::Png)
        .unwrap();
    let icon = icon.into_inner();
    let names: Vec<String> = (0..501).map(|n| format!("{n:03}.png")).collect();
    let icons: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &icon[..])).collect();
    let mut entries = icons.clone();
    entries.push(("notes.txt", b"still here"));
    let parsed = parse(&zip(&entries)).unwrap();
    assert_eq!(parsed.text, "--- File: notes.txt\nstill here");
    assert_eq!(parsed.meta["lost"], 0);

    // Nor the ones in another archive beside them.
    let notes = zip(&[("notes.txt", b"still here")]);
    let parsed = parse(&zip(&[("a.zip", &zip(&icons)), ("b.zip", &notes)])).unwrap();
    assert_eq!(parsed.text, "--- File: b.zip/notes.txt\nstill here");
    assert_eq!(parsed.meta["lost"], 0);
}
