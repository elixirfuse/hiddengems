//! Integration tests for `--db` / `-o` / `HG_DB_PATH`, recursive vs `--no-recursive`
//! indexing, and file deduplication across overlapping paths and symlinks.

use std::process::Command;

fn hg(data_dir: impl AsRef<std::path::Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command.env_remove("RUST_LOG");
    command.env("HG_EMBED_DUMMY", "1");
    command.env("HG_GEN_DUMMY", "1");
    command.env("HG_DATA_DIR", data_dir.as_ref());
    command
}

#[test]
fn ingest_with_output_db_and_ask_questions_from_loaded_db() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let docs = dir.path().join("docs");
    std::fs::create_dir_all(docs.join("nested")).unwrap();
    std::fs::write(
        docs.join("lease.txt"),
        "Office lease agreement. Either party may terminate with 30 days notice.\n",
    )
    .unwrap();
    std::fs::write(
        docs.join("nested/handbook.md"),
        "# Handbook\n\nEmployees receive 25 days of paid vacation each year.\n",
    )
    .unwrap();

    // Put the output database inside the ingested folder to also verify it is never
    // treated as an input file.
    let db_file = docs.join("custom-rag.db");

    let output = hg(&data)
        .arg("ingest")
        .arg(&docs)
        .arg("-o")
        .arg(&db_file)
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "ingest failed: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(db_file.is_file(), "output db file should exist");
    assert!(
        !stdout.contains("custom-rag.db"),
        "output db file must not be ingested: {stdout}"
    );
    // Default data_dir/hiddengems.db was not created because --output was given.
    assert!(!data.join("hiddengems.db").exists());

    // Bare `hgem --db <path>` reports the custom index path while keeping default models dir.
    let output = hg(&data).arg("--db").arg(&db_file).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(&format!("index:      {}", db_file.display())),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("models dir: {}", data.join("models").display())),
        "{stdout}"
    );

    // Load the database file and ask a question.
    let output = hg(&data)
        .arg("--db")
        .arg(&db_file)
        .arg("ask")
        .arg("How much vacation do employees receive?")
        .arg("--min-sim")
        .arg("-1")
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "ask failed: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("Grounded mock answer based on"), "{stdout}");
    assert!(stdout.contains("source: "), "{stdout}");

    // `HG_DB_PATH` env var works too.
    let output = hg(&data)
        .env("HG_DB_PATH", &db_file)
        .arg("status")
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("documents:       2"), "{stdout}");
}

#[test]
fn db_flag_rejects_directories_and_missing_query_databases() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let folder = dir.path().join("folder");
    std::fs::create_dir_all(&folder).unwrap();

    let output = hg(&data)
        .arg("--db")
        .arg(&folder)
        .arg("status")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("is a directory"), "{stderr}");

    let missing_db = dir.path().join("missing.db");
    let output = hg(&data)
        .arg("--db")
        .arg(&missing_db)
        .arg("ask")
        .arg("anything")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("database file not found"), "{stderr}");
    assert!(
        !missing_db.exists(),
        "ask on missing --db must not create an empty db"
    );
}

#[test]
fn recursive_is_default_and_no_recursive_limits_to_top_level() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let docs = dir.path().join("docs");
    std::fs::create_dir_all(docs.join("sub/deep")).unwrap();
    std::fs::write(docs.join("top.txt"), "Top level document.\n").unwrap();
    std::fs::write(docs.join("sub/mid.txt"), "Subfolder document.\n").unwrap();
    std::fs::write(docs.join("sub/deep/leaf.txt"), "Deeply nested document.\n").unwrap();

    // --no-recursive only indexes top.txt.
    let shallow_db = dir.path().join("shallow.db");
    let output = hg(&data)
        .arg("ingest")
        .arg(&docs)
        .arg("--no-recursive")
        .arg("-o")
        .arg(&shallow_db)
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout.lines().count(), 1, "{stdout}");

    let output = hg(&data)
        .arg("--db")
        .arg(&shallow_db)
        .arg("status")
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("documents:       1"), "{stdout}");

    // Explicit -r / --recursive indexes all three.
    let deep_db = dir.path().join("deep.db");
    let output = hg(&data)
        .arg("ingest")
        .arg("-r")
        .arg(&docs)
        .arg("-o")
        .arg(&deep_db)
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{stdout}");
    assert_eq!(stdout.lines().count(), 3, "{stdout}");
}

#[test]
fn overlapping_paths_and_symlinks_never_duplicate_files() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let docs = dir.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let note = docs.join("note.txt");
    std::fs::write(&note, "Unique note content for deduplication.\n").unwrap();

    #[cfg(unix)]
    let link = {
        let link = dir.path().join("note-link.txt");
        std::os::unix::fs::symlink(&note, &link).unwrap();
        link
    };

    let mut cmd = hg(&data);
    cmd.arg("ingest").arg(&docs).arg(&note).arg(&docs);
    #[cfg(unix)]
    cmd.arg(&link);

    let output = cmd.output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Only one line printed (indexed once, never skipped as duplicate in the same run).
    let lines: Vec<_> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "expected 1 line, got: {stdout}");
    assert!(lines[0].starts_with("indexed "), "{stdout}");

    let output = hg(&data).arg("status").output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("documents:       1"), "{stdout}");
}
