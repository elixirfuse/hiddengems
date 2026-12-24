//! What `hgem` prints about files it did not write (RV-44), and what it says when it does less
//! than asked (RV-19, RV-44).

use std::path::Path;
use std::process::{Command, Output};

fn run(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command
        .env_remove("RUST_LOG")
        .env("HG_EMBED_DUMMY", "1")
        .env("HG_GEN_DUMMY", "1")
        .env("HG_DATA_DIR", dir.join("data"))
        .envs(envs.iter().copied())
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn control_characters_in_a_document_do_not_reach_the_terminal() {
    let dir = tempfile::tempdir().unwrap();
    // Sets the window title, clears the screen, and the one-character form of `ESC [`.
    let html = "<title>Plan \u{1b}]0;owned\u{7}</title><p>Budget \u{1b}[2J \u{9b}31m für 2027</p>";
    std::fs::write(dir.path().join("a.html"), html).unwrap();
    assert!(run(dir.path(), &["ingest", "a.html"], &[]).status.success());

    for args in [
        &["search", "budget", "--min-sim=-1"][..],
        &["search", "budget", "--min-sim=-1", "--json"],
        &["ask", "What is the budget?", "--min-sim=-1"],
    ] {
        let output = run(dir.path(), args, &[]);
        let shown = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{shown}");
        assert!(shown.contains("Plan"), "{args:?}: {shown}");
        let control = |c: char| c.is_control() && c != '\n' && c != '\t';
        assert!(!shown.contains(control), "{args:?}: {shown:?}");
    }
    let shown = run(dir.path(), &["search", "budget", "--min-sim=-1"], &[]).stdout;
    assert!(String::from_utf8(shown).unwrap().contains("für 2027"));
}

#[cfg(unix)]
#[test]
fn a_named_pipe_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let made = Command::new("mkfifo")
        .arg(dir.path().join("pipe.txt"))
        .status();
    assert!(made.unwrap().success());
    let output = run(dir.path(), &["ingest", "pipe.txt"], &[]);
    let shown = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(output.status.code(), Some(1), "{shown}");
    assert!(shown.contains("pipe.txt"), "{shown}");
}

#[test]
fn a_missing_tokenizer_is_not_silent() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "Some text.\n").unwrap();
    std::fs::write(dir.path().join("damaged.model"), "not a tokenizer").unwrap();
    let damaged = [("HG_TEST_TOKENIZER_MODEL", "damaged.model")];
    let output = run(dir.path(), &["ingest", "a.txt"], &damaged);
    let log = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{log}");
    assert!(log.contains("480 characters"), "{log}");
}

/// Without this, a document indexed before the tokenizer was there keeps its short passages.
#[test]
fn a_file_is_cut_again_once_the_tokenizer_is_there() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "Some longer text. ".repeat(60)).unwrap();
    std::fs::write(dir.path().join("damaged.model"), "not a tokenizer").unwrap();
    let golden = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/tokenizer.model"
    );
    let ingest = |tokenizer: &str| {
        let envs = [("HG_TEST_TOKENIZER_MODEL", tokenizer)];
        let output = run(dir.path(), &["ingest", "a.txt"], &envs);
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    assert!(ingest("damaged.model").contains("(3 chunks"));
    assert!(ingest("damaged.model").contains("skipped"));
    assert!(ingest(golden).contains("(1 chunks"));
    for tokenizer in [golden, "damaged.model"] {
        assert!(ingest(tokenizer).contains("skipped"), "{tokenizer}");
    }
}
