//! `hgem remove` and `hgem ingest --prune` (RV-21) through the real binary, offline.

use std::path::Path;
use std::process::{Command, Output};

fn hg(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command.env_remove("RUST_LOG");
    command.env("HG_EMBED_DUMMY", "1");
    command.env("HG_DATA_DIR", dir.join("data"));
    // So that a relative path in a test means one in its own folder.
    command.current_dir(dir);
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `docs/one.txt` and `docs/two.txt`, indexed. Returns the folder and the first one's id.
fn indexed() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("docs")).unwrap();
    for name in ["one", "two"] {
        let file = dir.path().join("docs").join(format!("{name}.txt"));
        std::fs::write(file, format!("This is file {name}.\n")).unwrap();
    }
    let output = run(dir.path(), &["ingest", "docs"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let id = stdout
        .split_whitespace()
        .find(|word| word.starts_with("one-"))
        .expect("an id for one.txt")
        .to_owned();
    (dir, id)
}

fn run(dir: &Path, args: &[&str]) -> Output {
    hg(dir).args(args).output().unwrap()
}

#[test]
fn remove_takes_an_id_or_a_path_and_leaves_the_file() {
    let (dir, id) = indexed();
    let output = run(dir.path(), &["remove", &id, "docs/two.txt"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(stdout.contains(&format!("removed {id}\n")), "{stdout}");
    assert!(stdout.contains("removed two-"), "{stdout}");
    assert!(dir.path().join("docs/one.txt").exists());
    assert!(dir.path().join("docs/two.txt").exists());

    // A removed file is indexed again when it is asked for.
    let again = text(&run(dir.path(), &["ingest", "docs"]).stdout);
    assert_eq!(again.matches("indexed ").count(), 2, "{again}");
}

#[test]
fn remove_reports_what_it_did_not_find_and_does_the_rest() {
    let (dir, id) = indexed();
    let output = run(dir.path(), &["remove", "no-such-thing", &id]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = text(&output.stdout);
    assert!(
        stdout.contains("not in the index: no-such-thing"),
        "{stdout}"
    );
    assert!(stdout.contains(&format!("removed {id}")), "{stdout}");
}

#[test]
fn only_prune_drops_a_deleted_file() {
    let (dir, id) = indexed();
    std::fs::remove_file(dir.path().join("docs/one.txt")).unwrap();
    let plain = text(&run(dir.path(), &["ingest", "docs"]).stdout);
    assert!(!plain.contains("removed"), "{plain}");

    let output = run(dir.path(), &["ingest", "--prune", "docs"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(
        stdout.contains(&format!("removed {id} (no longer at ")),
        "{stdout}"
    );
    assert_eq!(stdout.matches("removed ").count(), 1, "{stdout}");
}

#[test]
fn prune_leaves_an_empty_folder_alone_and_says_so() {
    let (dir, _) = indexed();
    for name in ["one.txt", "two.txt"] {
        std::fs::remove_file(dir.path().join("docs").join(name)).unwrap();
    }
    let output = run(dir.path(), &["ingest", "--prune", "docs"]);
    assert!(!text(&output.stdout).contains("removed"));
    assert!(text(&output.stderr).contains("docs is empty"));
}
