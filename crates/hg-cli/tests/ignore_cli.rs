//! `hgem ignore` (IDX-22) through the real binary, offline.

use std::path::Path;
use std::process::Command;

/// The exit code, and what was printed.
fn hgem(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command.env_remove("RUST_LOG");
    command.env("HG_EMBED_DUMMY", "1");
    command.env("HG_DATA_DIR", dir.join("data"));
    let output = command.current_dir(dir).args(args).output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let code = output.status.code().unwrap();
    (code, text(&output.stdout), text(&output.stderr))
}

fn docs() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for file in [
        "docs/keep.txt",
        "docs/list.csv",
        "docs/old/a.txt",
        "docs/old/b.txt",
    ] {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("This is {file}.\n")).unwrap();
    }
    dir
}

#[test]
fn ignored_things_leave_the_index_and_ingest_passes_over_them() {
    let dir = docs();
    let run = |args: &[&str]| hgem(dir.path(), args);
    assert_eq!(run(&["ignore"]), (0, String::new(), String::new()));
    let (code, out, errors) = run(&["ingest", "docs"]);
    assert_eq!((code, out.matches("indexed ").count()), (0, 4), "{errors}");

    let (code, out, errors) = run(&["ignore", "docs/old", "--pattern", "*.csv"]);
    assert_eq!(code, 0, "{errors}");
    assert_eq!(
        out,
        "ignoring docs/old (left the index: 2)\n\
         ignoring *.csv (left the index: 1)\n"
    );
    let (_, out, _) = run(&["ingest", "docs"]);
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(dir.path().join("docs/old/a.txt").exists());

    let (_, list, _) = run(&["ignore"]);
    let lines: Vec<&str> = list.lines().collect();
    assert!(
        lines[0].starts_with("path ") && lines[0].ends_with("old"),
        "{list}"
    );
    assert_eq!(lines[1..], ["pattern  *.csv"]);

    let (code, out, _) = run(&["ignore", "--remove", "docs/old", "nothing"]);
    assert_eq!(code, 1);
    assert_eq!(
        out,
        "no longer ignoring docs/old\nnot on the list: nothing\n"
    );
    let (_, out, _) = run(&["ingest", "docs"]);
    assert_eq!(out.matches("indexed ").count(), 2, "{out}");
}

#[test]
fn what_cannot_be_ignored_says_why() {
    let dir = docs();
    let run = |args: &[&str]| hgem(dir.path(), args);
    let (code, out, _) = run(&["ignore", "--pattern", "docs/old"]);
    assert_eq!(code, 1);
    assert!(out.contains("give its path"), "{out}");
    let (code, _, errors) = run(&["ignore", "docs/odl"]);
    assert_eq!(code, 1);
    assert!(errors.contains("ignoring docs/odl"), "{errors}");
    assert_eq!(run(&["ignore", "--remove"]).0, 1);
    assert_eq!(run(&["ignore"]).1, "");
}
