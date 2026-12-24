//! IDX-12 CLI acceptance: `hgem ingest` picks the new formats up through the registry's
//! `with_defaults()` — a folder of docx/eml/srt/csv indexes and becomes searchable,
//! with the same offline deterministic `HG_EMBED_DUMMY=1` embedder as `cli.rs`.

use std::io::Write as _;
use std::process::Command;

use zip::ZipWriter;
use zip::write::SimpleFileOptions;

/// The env overrides the tests set; each test gets a fresh data dir.
fn hg(data_dir: impl AsRef<std::path::Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command.env_remove("RUST_LOG");
    command.env("HG_EMBED_DUMMY", "1");
    command.env("HG_DATA_DIR", data_dir.as_ref());
    command
}

/// A two-paragraph docx with a title (the same minimal shape the core tests build).
fn docx_bytes(paragraphs: &[&str]) -> Vec<u8> {
    let body = paragraphs
        .iter()
        .map(|text| format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>"))
        .collect::<Vec<_>>()
        .join("");
    let document = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
    );
    let mut writer = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    writer.start_file("word/document.xml", options).unwrap();
    writer.write_all(document.as_bytes()).unwrap();
    writer.finish().unwrap().into_inner()
}

#[test]
fn ingest_indexes_the_new_formats_and_search_finds_the_docx_text() {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(
        docs.join("budget.docx"),
        docx_bytes(&[
            "The infrastructure spend lands in January",
            "The database migration is the largest single item",
        ]),
    )
    .unwrap();
    std::fs::write(
        docs.join("thread.eml"),
        "Subject: Ingest extras review\r\nFrom: ada@example.com\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\n\
         The review covers zip safety and the new parsers.\r\n",
    )
    .unwrap();
    std::fs::write(
        docs.join("talk.srt"),
        "1\r\n00:00:01,000 --> 00:00:03,500\r\nThe kickoff meeting opened with greetings.\r\n",
    )
    .unwrap();
    std::fs::write(
        docs.join("numbers.csv"),
        "quarter,item,cost\nQ1,infra,1200\n",
    )
    .unwrap();

    let output = hg(dir.path()).arg("ingest").arg(&docs).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let indexed = stdout.matches("indexed").count();
    assert_eq!(indexed, 4, "all four formats indexed: {stdout}");

    // The dummy embedder's relevance is hash-folded (not semantic), so assert
    // presence across all rows: every format is retrievable by document name, the
    // docx snippet carries its extracted paragraph text, and the eml's Subject
    // became the document name.
    let output = hg(dir.path())
        .args([
            "search",
            "infrastructure spend lands in January",
            "--k",
            "10",
            "--min-sim",
            "-1",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    for expected in [
        // The docx row (file-named: its package carries no dc:title here) with the
        // extracted paragraph text as the snippet...
        "budget.docx",
        "The infrastructure spend lands in January",
        // ...the eml row, whose document NAME is the parsed Subject (thread.eml)...
        "Ingest extras review",
        "The review covers zip safety and the new parsers",
        // ...and the subtitle + csv rows.
        "talk.srt",
        "numbers.csv",
    ] {
        assert!(
            stdout.contains(expected),
            "results miss {expected}: {stdout}"
        );
    }
}
