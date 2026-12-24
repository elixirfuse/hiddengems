//! `hgem translate` through the real binary, offline and with a stand-in for the model.

use std::path::Path;
use std::process::{Command, Output};

fn run(dir: &Path, model: bool, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command.env_remove("RUST_LOG");
    command.env("HG_EMBED_DUMMY", "1");
    if model {
        command.env("HG_GEN_DUMMY", "1");
    }
    command.env("HG_DATA_DIR", dir.join("data"));
    command.current_dir(dir);
    command.args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_translation_is_printed_saved_and_printed_again() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("lease.txt"), "Drei Monate.").unwrap();
    let indexed = run(dir.path(), true, &["ingest", "lease.txt"]);
    assert!(indexed.status.success(), "{}", text(&indexed.stderr));

    let first = run(dir.path(), true, &["translate", "lease.txt", "--to", "en"]);
    assert!(first.status.success(), "{}", text(&first.stderr));
    assert_eq!(text(&first.stdout), "NO_ANSWER_FOUND\n");

    // Without a model, by id, and with the language by name.
    let listed = text(&indexed.stdout);
    let id = listed
        .split_whitespace()
        .find(|word| word.starts_with("lease-"))
        .unwrap();
    let saved = run(dir.path(), false, &["translate", id, "--to", "English"]);
    assert!(saved.status.success(), "{}", text(&saved.stderr));
    assert_eq!(saved.stdout, first.stdout);

    let again = ["translate", id, "--to", "en", "--again", "--offline"];
    assert_eq!(run(dir.path(), false, &again).status.code(), Some(1));
}

#[test]
fn an_unknown_document_or_language_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    for (args, message) in [
        (
            ["translate", "nothing.txt", "--to", "en"],
            "not in the index: nothing.txt",
        ),
        (
            ["translate", "nothing.txt", "--to", "ge"],
            "unknown language `ge`",
        ),
    ] {
        let output = run(dir.path(), true, &args);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(
            text(&output.stderr).contains(message),
            "{}",
            text(&output.stderr)
        );
    }
}

#[test]
fn ingest_adds_a_translation_only_to_documents_in_another_language() {
    let dir = tempfile::tempdir().unwrap();
    let english = "The notice period for the lease is three months to the end of a month.";
    for (name, content) in [
        ("english.txt", english),
        (
            "spanish.txt",
            "El plazo de preaviso del contrato de alquiler es de tres meses.",
        ),
        ("numbers.csv", "2024-01-03;149.90;12\n2024-01-04;88.10;7\n"),
    ] {
        std::fs::write(dir.path().join(name), content).unwrap();
    }
    let lines = |output: &Output| {
        let all = text(&output.stdout);
        let mut lines: Vec<_> = all
            .lines()
            .filter(|line| line.contains("translated"))
            .map(|line| line.split('-').next().unwrap().to_owned())
            .collect();
        lines.sort();
        lines
    };
    let ingest = ["ingest", ".", "--language", "en"];

    // The files are indexed even when the model for the translation is missing.
    let without_model = run(dir.path(), false, &[&ingest[..], &["--offline"]].concat());
    assert_eq!(without_model.status.code(), Some(1));
    assert!(text(&without_model.stdout).contains("indexed spanish-"));
    assert!(text(&without_model.stderr).contains("the files are indexed, but not translated"));

    let first = run(dir.path(), true, &ingest);
    assert!(first.status.success(), "{}", text(&first.stderr));
    assert_eq!(
        lines(&first),
        ["not translated numbers", "translated spanish"]
    );
    // The saved one is kept.
    let second = run(dir.path(), true, &ingest);
    assert_eq!(lines(&second), ["not translated numbers"]);

    let original = run(
        dir.path(),
        false,
        &["translate", "english.txt", "--to", "en"],
    );
    assert!(original.status.success());
    assert_eq!(text(&original.stdout), format!("{english}\n"));
    assert!(text(&original.stderr).contains("no copy was saved"));

    let unknown = run(dir.path(), true, &["ingest", ".", "--language", "xx"]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(unknown.stdout.is_empty());
}
