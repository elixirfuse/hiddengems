//! Runs the `hgem` binary the way a user would (IDX-8 acceptance): ingest a folder of
//! txt/md files, search it with correct document attribution, and re-ingest to prove
//! the hash + URI skip. The `HG_EMBED_DUMMY=1` embedder keeps everything offline and
//! deterministic (no model files, no network).

use std::process::Command;

/// The env overrides the tests set; each test gets a fresh data dir.
fn hg(data_dir: impl AsRef<std::path::Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    // Keep the developer's shell out of the test.
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command.env_remove("RUST_LOG");
    command.env("HG_EMBED_DUMMY", "1");
    command.env("HG_DATA_DIR", data_dir.as_ref());
    command
}

fn fixture_dir(name: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(
        docs.join("budget.txt"),
        "The quarterly budget review scheduled the infrastructure spend for January, \
         with the database migration as the largest single item of the plan.\n",
    )
    .unwrap();
    std::fs::write(
        docs.join("recipes.md"),
        "# Recipes\n\nSourdough bread needs a long cold ferment and a very hot oven \
         for a crackling crust.\n",
    )
    .unwrap();
    // An unsupported binary file inside the folder: ingest must skip it gracefully.
    std::fs::write(
        docs.join(format!("{name}.skipme")),
        b"\x89PNG\r\n\x1a\nnot a png",
    )
    .unwrap();
    dir
}

/// A minimal valid 2x2 RGB png (handcrafted bytes: signature + IHDR + IDAT + IEND with
/// correct CRCs), so the IDX-9 image path is exercised without binary fixtures.
const PHOTO_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xFD, 0xD4, 0x9A,
    0x73, 0x00, 0x00, 0x00, 0x10, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x10, 0x50, 0x30, 0x00,
    0x22, 0x06, 0x08, 0x05, 0x00, 0x0A, 0x0E, 0x01, 0x81, 0x56, 0x33, 0xEE, 0xF3, 0x00, 0x00, 0x00,
    0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[test]
fn version_line_names_the_binary_and_the_crate_version() {
    let output = hg(tempfile::tempdir().unwrap().path())
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.trim(), format!("hgem {}", env!("CARGO_PKG_VERSION")));
}

#[test]
fn help_lists_the_global_flags_and_the_subcommands() {
    let output = hg(tempfile::tempdir().unwrap().path())
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    for expected in [
        "--verbose",
        "--offline",
        "ingest",
        "search",
        "stats",
        "status",
    ] {
        assert!(
            stdout.contains(expected),
            "help missing {expected}: {stdout}"
        );
    }
}

#[test]
fn bare_invocation_resolves_config_and_reports_it() {
    let dir = tempfile::tempdir().unwrap();
    let output = hg(dir.path()).output().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("data dir:"), "{stdout}");
    assert!(stdout.contains("index:"), "{stdout}");
    assert!(stdout.contains("models dir:"), "{stdout}");
    assert!(
        !stdout.contains("scaffold"),
        "the scaffold language is gone: {stdout}"
    );
}

#[test]
fn an_invalid_env_value_exits_nonzero_with_a_config_error() {
    let output = hg(tempfile::tempdir().unwrap().path())
        .env(hiddengems_core::config::ENV_TOP_K, "many")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("HG_TOP_K"), "{stderr}");
}

#[test]
fn ingest_then_search_attributes_hits_to_their_documents() {
    let dir = fixture_dir("ingest-search");
    let data = dir.path().join("data");

    let output = hg(&data)
        .arg("ingest")
        .arg(dir.path().join("docs"))
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "ingest failed: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("indexed"), "{stdout}");
    // The unsupported binary file is reported, not fatal.
    assert!(
        stdout.contains("(unsupported format)"),
        "unsupported file skipped: {stdout}"
    );

    let output = hg(&data)
        .arg("search")
        .arg("quarterly budget for the migration")
        .arg("--k")
        .arg("2")
        .arg("--min-sim")
        .arg("-1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("budget.txt"), "hit attribution: {stdout}");
    assert!(
        stdout.contains("The quarterly budget review"),
        "snippet: {stdout}"
    );

    // --json emits structured rows with the same attribution. `-vv` turns on debug
    // logging: every log line must land on stderr so stdout stays pure JSON.
    let output = hg(&data)
        .arg("-vv")
        .arg("search")
        .arg("sourdough ferment")
        .arg("--k")
        .arg("2")
        .arg("--min-sim")
        .arg("-1")
        .arg("--json")
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("recipes.md") || stdout.contains("Recipes"),
        "{stdout}"
    );
    let rows: serde_json::Value = serde_json::from_str(&stdout).unwrap_or(serde_json::Value::Null);
    assert!(rows.is_array(), "json output: {stdout}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("configuration loaded"), "{stderr}");
}

#[test]
fn re_ingesting_the_same_folder_skips_by_uri_and_hash() {
    let dir = fixture_dir("re-ingest");
    let data = dir.path().join("data");

    let output = hg(&data)
        .arg("ingest")
        .arg(dir.path().join("docs"))
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("indexed"), "{stdout}");

    // Second run: same URIs, same bytes -> pure skips, nothing re-indexed.
    let output = hg(&data)
        .arg("ingest")
        .arg(dir.path().join("docs"))
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("skipped"), "re-ingest must skip: {stdout}");
    assert!(!stdout.contains("indexed"), "nothing re-indexed: {stdout}");

    // `stats` agrees about the single copy.
    let output = hg(&data).arg("stats").output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("chunks:          2"), "{stdout}");
}

#[test]
fn changed_content_reindexes_under_the_same_uri() {
    let dir = fixture_dir("edit");
    let data = dir.path().join("data");
    let docs = dir.path().join("docs");

    hg(&data).arg("ingest").arg(&docs).output().unwrap();
    std::fs::write(
        docs.join("budget.txt"),
        "Completely new words about kayaks and harbors.\n",
    )
    .unwrap();

    let output = hg(&data).arg("ingest").arg(&docs).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("indexed"),
        "changed bytes must re-index: {stdout}"
    );
    // Still one budget document, not a duplicate.
    let output = hg(&data).arg("status").output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("documents:       2"), "{stdout}");

    let output = hg(&data)
        .arg("search")
        .arg("kayaks harbors")
        .arg("--k")
        .arg("2")
        .arg("--min-sim")
        .arg("-1")
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("kayaks"), "{stdout}");
}

#[test]
fn offline_ingest_without_a_model_fails_with_the_models_download_hint() {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("note.txt"), "plain text").unwrap();

    // No HG_EMBED_DUMMY, no model dir: local-onnx must refuse with the hint.
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    let output = command
        .env("HG_DATA_DIR", dir.path().join("data"))
        .env_remove("HG_TEST_MODEL_DIR")
        .arg("ingest")
        .arg(&docs)
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "expected the model-missing failure"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("`hgem setup`"), "{stderr}");
    assert!(stderr.contains("no local embedding model"), "{stderr}");
    assert!(stderr.contains("embeddinggemma-2-onnx"), "{stderr}");
}

#[test]
fn a_missing_index_still_answers_stats_and_status_from_an_empty_store() {
    let dir = tempfile::tempdir().unwrap();
    let output = hg(dir.path().join("data")).arg("stats").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("chunks:          0"), "{stdout}");
    assert!(stdout.contains("documents:       0"), "{stdout}");

    let output = hg(dir.path().join("data")).arg("status").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("schema version:  1"), "{stdout}");
    assert!(stdout.contains("(index is empty)"), "{stdout}");
}

#[test]
fn ingesting_a_photo_indexes_it_as_an_image_document() {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("photos");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("kayak_trip.png"), PHOTO_PNG).unwrap();
    let data = dir.path().join("data");

    // The image routes through the IDX-9 parser: indexed, not skipped as unsupported.
    let output = hg(&data).arg("ingest").arg(&docs).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "ingest failed: {stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("indexed"), "{stdout}");
    assert!(!stdout.contains("unsupported format"), "{stdout}");

    // `status` sees one image-typed document (the `{:<10}` source-type column).
    let output = hg(&data).arg("status").output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("documents:       1"), "{stdout}");
    assert!(stdout.contains("image      1"), "{stdout}");

    // The filename chunk is retrievable through the same text space.
    let output = hg(&data)
        .arg("search")
        .arg("kayak trip")
        .arg("--k")
        .arg("5")
        .arg("--min-sim")
        .arg("-1")
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("kayak_trip.png"),
        "hit attribution: {stdout}"
    );

    // Re-ingest is a pure skip (uri + payload hash, image bytes included).
    let output = hg(&data).arg("ingest").arg(&docs).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("skipped"), "re-ingest must skip: {stdout}");
    assert!(!stdout.contains("indexed"), "nothing re-indexed: {stdout}");
}
