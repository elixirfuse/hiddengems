use super::*;

use std::io::{Cursor, Write};

use zip::CompressionMethod;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

/// A deflated zip with the given (name, text) entries — the fixture generator for
/// every zip-based parser test (no binary fixtures are committed, IDX-9 convention).
pub(crate) fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for (name, content) in entries {
        writer.start_file(*name, options).unwrap();
        writer.write_all(content.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn limits() -> ZipLimits {
    ZipLimits {
        max_uncompressed_bytes: 4096,
        max_entry_bytes: 2048,
        ..ZipLimits::default()
    }
}

/// Opens expecting failure (the Ok side does not carry Debug).
fn open_err(bytes: &[u8], limits: ZipLimits, input: &str) -> Error {
    match SafeZip::open(bytes, limits, input) {
        Err(error) => error,
        Ok(_) => panic!("expected {input} to be refused"),
    }
}

#[test]
fn reads_entries_under_the_caps() {
    let bytes = zip_of(&[("a.txt", "alpha"), ("dir/b.txt", "beta")]);
    let mut archive = SafeZip::open(&bytes, limits(), "a.zip").unwrap();
    assert_eq!(archive.names(), ["a.txt", "dir/b.txt"]);
    assert_eq!(archive.rejected_entries(), 0);
    assert!(archive.contains("a.txt"));
    assert!(!archive.contains("missing.txt"));
    assert_eq!(archive.read("a.txt", "a.zip").unwrap(), b"alpha");
    assert_eq!(archive.read("dir/b.txt", "a.zip").unwrap(), b"beta");
    // A refused name is an error even if a hostile archive contains it (tested below).
    assert!(archive.read("../evil.txt", "a.zip").is_err());
}

#[test]
fn entry_count_and_archive_size_caps_fail_as_too_large() {
    let bytes = zip_of(&[("a", "1"), ("b", "2"), ("c", "3")]);
    let mut tight = limits();
    tight.max_entries = 2;
    let error = open_err(&bytes, tight, "a.zip");
    assert_eq!(error_kind(&error), ParseErrorKind::TooLarge);
    assert!(error.to_string().contains("entries"), "{error}");

    let mut tiny = limits();
    tiny.max_archive_bytes = 8;
    let error = open_err(&bytes, tiny, "a.zip");
    assert_eq!(error_kind(&error), ParseErrorKind::TooLarge);
}

#[test]
fn per_entry_and_total_expansion_caps_fail_as_too_large() {
    let big = "0123456789".repeat(300); // 3000 bytes, over the 2048 entry cap
    let bytes = zip_of(&[("big", big.as_str())]);
    let mut archive = SafeZip::open(&bytes, limits(), "a.zip").unwrap();
    let error = archive.read("big", "a.zip").unwrap_err();
    assert_eq!(error_kind(&error), ParseErrorKind::TooLarge);

    // Two entries that each fit, but whose SUM busts the 4096-byte budget: the second
    // read fails (budget accounting spans reads).
    let (x, y) = ("A".repeat(2500), "B".repeat(2500));
    let bytes = zip_of(&[("x", x.as_str()), ("y", y.as_str())]);
    let mut wide = limits();
    wide.max_entry_bytes = 4096;
    let mut archive = SafeZip::open(&bytes, wide, "a.zip").unwrap();
    archive.read("x", "a.zip").unwrap();
    let error = archive.read("y", "a.zip").unwrap_err();
    assert_eq!(error_kind(&error), ParseErrorKind::TooLarge);
    assert!(error.to_string().contains("total expansion"), "{error}");
}

#[test]
fn zip_bomb_ratios_are_refused_before_decompression() {
    // 400 KB of zeros deflate to a few hundred bytes: far beyond the 200x default cap.
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("bomb", SimpleFileOptions::default())
        .unwrap();
    writer.write_all(&vec![0u8; 400_000]).unwrap();
    let bytes = writer.finish().unwrap().into_inner();

    // Raise the byte caps so the RATIO check is what refuses (defaults would hit the
    // entry-size cap first, which is also a refusal — but the wrong assertion).
    let mut roomy = ZipLimits {
        max_entry_bytes: 512 * 1024,
        max_uncompressed_bytes: 1024 * 1024,
        ..ZipLimits::default()
    };
    roomy.max_compression_ratio = 200;
    let mut archive = SafeZip::open(&bytes, roomy, "bomb.zip").unwrap();
    let error = archive.read("bomb", "bomb.zip").unwrap_err();
    assert_eq!(error_kind(&error), ParseErrorKind::TooLarge);
    assert!(error.to_string().contains("ratio"), "{error}");

    // Stored (ratio 1) entries are exempt from the ratio check; only the byte caps bind.
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.start_file("raw", stored).unwrap();
    writer.write_all(b"plain stored bytes").unwrap();
    let bytes = writer.finish().unwrap().into_inner();
    let mut archive = SafeZip::open(&bytes, limits(), "raw.zip").unwrap();
    assert_eq!(
        archive.read("raw", "raw.zip").unwrap(),
        b"plain stored bytes"
    );
}

#[test]
fn zip_slip_names_are_never_surfaced_and_never_read() {
    let entries: Vec<(&str, &str)> = vec![
        ("../evil.txt", "up"),
        ("/abs.txt", "root"),
        ("C:/drive.txt", "drive"),
        ("a\\..\\b.txt", "backslash-dotdot"),
        ("deep/../../beyond.txt", "buried"),
        ("ok.txt", "fine"),
    ];
    let bytes = zip_of(&entries);
    let mut archive = SafeZip::open(&bytes, limits(), "evil.zip").unwrap();
    assert_eq!(archive.names(), ["ok.txt"]);
    assert_eq!(archive.rejected_entries(), 5);
    assert_eq!(archive.read("ok.txt", "evil.zip").unwrap(), b"fine");
    for evil in [
        "../evil.txt",
        "/abs.txt",
        "C:/drive.txt",
        "a\\..\\b.txt",
        "deep/../../beyond.txt",
    ] {
        let error = archive.read(evil, "evil.zip").unwrap_err();
        assert_eq!(error_kind(&error), ParseErrorKind::Malformed, "{evil}");
        assert!(error.to_string().contains("zip-slip"), "{evil}: {error}");
    }
}

#[test]
fn oversize_and_overdeep_names_are_rejected_entries() {
    let long_name = format!("{}{}", "w".repeat(600), ".txt");
    let deep_name = (0..40)
        .map(|i| format!("d{i}"))
        .collect::<Vec<_>>()
        .join("/");
    let bytes = zip_of(&[(long_name.as_str(), "x"), (deep_name.as_str(), "y")]);
    let archive = SafeZip::open(&bytes, limits(), "weird.zip").unwrap();
    assert_eq!(archive.names(), Vec::<String>::new());
    assert_eq!(archive.rejected_entries(), 2);
}

#[test]
fn corrupt_and_truncated_archives_fail_as_malformed() {
    let bytes = zip_of(&[("a.txt", "alpha beta gamma")]);
    for (name, payload) in [
        ("garbage", b"not a zip archive at all, really".to_vec()),
        ("empty", Vec::new()),
        ("truncated", bytes[..bytes.len() / 2].to_vec()),
        ("bad-eocd", {
            let mut bytes = bytes;
            let end = bytes.len();
            bytes[end - 8..end].copy_from_slice(&[0xFF; 8]);
            bytes
        }),
    ] {
        let error = open_err(&payload, limits(), name);
        assert_eq!(error_kind(&error), ParseErrorKind::Malformed, "{name}");
    }
}

fn error_kind(error: &Error) -> ParseErrorKind {
    match error {
        Error::Parse(parse) => parse.kind,
        other => panic!("expected a parse error, got {other:?}"),
    }
}
