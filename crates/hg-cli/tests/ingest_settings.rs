//! `hgem ingest` must not let the `file_locations` shortcut hide a settings change: the
//! hash skip is guarded per embedding model and chunk params (invariant 7), so a
//! re-ingest after changing them has to re-index an otherwise unchanged file.

use std::path::Path;
use std::process::Command;

/// Runs `hgem ingest docs` in `dir` and returns its stdout.
fn ingest(dir: &Path) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    let output = command
        .current_dir(dir)
        .env_remove("RUST_LOG")
        .env("HG_EMBED_DUMMY", "1")
        .env("HG_DATA_DIR", dir.join("data"))
        .args(["ingest", "docs"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn changing_the_chunk_settings_re_indexes_an_unchanged_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("docs")).unwrap();
    std::fs::write(
        dir.path().join("docs/notes.txt"),
        "The budget review is on Tuesday.\n",
    )
    .unwrap();

    assert!(ingest(dir.path()).contains("indexed"));
    assert!(
        ingest(dir.path()).contains("skipped"),
        "nothing changed: still a skip"
    );

    std::fs::write(
        dir.path().join("hiddengems.toml"),
        "[chunking]\nmax_tokens_per_chunk = 64\n",
    )
    .unwrap();
    let stdout = ingest(dir.path());
    assert!(
        stdout.contains("indexed"),
        "new chunk size must re-index: {stdout}"
    );
    assert!(
        ingest(dir.path()).contains("skipped"),
        "the new settings are recorded, so the next run skips again"
    );
}
