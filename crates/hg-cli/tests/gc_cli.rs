//! `hgem gc` and the `hgem stats` size section (IDX-15), offline and deterministic: the
//! index is seeded directly through `hiddengems_core::store::Store` with explicit
//! `expires_at` values (`chunks.expires_at` is unix SECONDS), then the real binary
//! reports and cleans it. `hgem gc` needs no embedder, so no model files are involved.

use std::process::Command;

use hiddengems_core::config::DB_FILENAME;
use hiddengems_core::contract::{Chunk, ChunkKind, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID};
use hiddengems_core::store::Store;

const MODEL: &str = "local/gc-cli-test@2";
/// Deep past in unix seconds: expired at any realistic `now`.
const PAST: i64 = 1_000;

/// The env the tests set; each test gets a fresh data dir.
fn hg(data_dir: impl AsRef<std::path::Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command.env_remove("RUST_LOG");
    command.env("HG_DATA_DIR", data_dir.as_ref());
    command
}

fn db_path(data_dir: impl AsRef<std::path::Path>) -> std::path::PathBuf {
    data_dir.as_ref().join(DB_FILENAME)
}

fn source(id: &str, content: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: content.into(),
        source_link: format!("/docs/{id}.txt"),
        source_type: SourceType::Text,
        timestamp: 1_797_773_774_000,
        document_name: Some(format!("{id}.txt")),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: MODEL.into(),
    }
}

fn chunk(document_id: &str, ordinal: u32, text: &str, expires_at: Option<i64>) -> Chunk {
    Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: document_id.into(),
        ordinal,
        text: text.into(),
        embedding: vec![0.6, 0.8],
        kind: ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at,
        embedding_model_id: MODEL.into(),
    }
}

/// Seeds one live document (no TTL) and one fully expired document.
fn seed_live_and_dead(data_dir: impl AsRef<std::path::Path>) {
    let store = Store::open(db_path(&data_dir)).unwrap();
    store
        .insert_source(&source("gc-live", "keeper facts persist here"), "h")
        .unwrap();
    store
        .insert_chunks(&[chunk("gc-live", 0, "keeper", None)])
        .unwrap();
    store
        .insert_source(&source("gc-dead", "stale expired notes vanish"), "h")
        .unwrap();
    store
        .insert_chunks(&[
            chunk("gc-dead", 0, "stale one", Some(PAST)),
            chunk("gc-dead", 1, "stale two", Some(PAST)),
        ])
        .unwrap();
}

#[test]
fn gc_removes_expired_rows_and_prints_the_report() {
    let dir = tempfile::tempdir().unwrap();
    seed_live_and_dead(dir.path());

    let output = hg(dir.path()).arg("gc").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("chunks deleted:      2"), "{stdout}");
    assert!(stdout.contains("documents deleted:   1"), "{stdout}");
    assert!(stdout.contains("bytes reclaimed:"), "{stdout}");

    // The expired document is gone (with its FTS entry); the live one survives.
    let store = Store::open(db_path(dir.path())).unwrap();
    assert!(store.source("gc-dead").unwrap().is_none());
    assert!(store.source("gc-live").unwrap().is_some());
    assert_eq!(store.chunk_count(None).unwrap(), 1);
    assert!(store.fts_search("stale", 10).unwrap().is_empty());
    assert_eq!(store.fts_search("keeper", 10).unwrap(), vec!["gc-live"]);
}

#[test]
fn gc_dry_run_reports_without_deleting_then_gc_applies() {
    let dir = tempfile::tempdir().unwrap();
    seed_live_and_dead(dir.path());

    let output = hg(dir.path()).arg("gc").arg("--dry-run").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("chunks deleted:      2"), "{stdout}");
    assert!(stdout.contains("documents deleted:   1"), "{stdout}");
    assert!(stdout.contains("(dry run: nothing was deleted"), "{stdout}");

    // The projection is exact: the rows are all still there.
    let store = Store::open(db_path(dir.path())).unwrap();
    assert!(store.source("gc-dead").unwrap().is_some());
    assert_eq!(store.chunk_count(None).unwrap(), 3);
    drop(store);

    let output = hg(dir.path()).arg("gc").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("chunks deleted:      2"), "{stdout}");
    assert!(stdout.contains("documents deleted:   1"), "{stdout}");
}

#[test]
fn gc_on_a_fresh_index_is_a_zero_report() {
    let dir = tempfile::tempdir().unwrap();
    let output = hg(dir.path()).arg("gc").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("chunks deleted:      0"), "{stdout}");
    assert!(stdout.contains("documents deleted:   0"), "{stdout}");
}

#[test]
fn stats_shows_the_database_size_section() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(db_path(dir.path())).unwrap();
    store
        .insert_source(&source("gc-live", "keeper facts persist here"), "h")
        .unwrap();
    store
        .insert_chunks(&[chunk("gc-live", 0, "keeper", None)])
        .unwrap();
    drop(store);

    let output = hg(dir.path()).arg("stats").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    // The pre-existing fields are unchanged.
    for expected in [
        "chunks:",
        "documents:",
        "index size:",
        "index location:",
        "ledger:",
    ] {
        assert!(
            stdout.contains(expected),
            "stats missing {expected}: {stdout}"
        );
    }
    // The new IDX-15 size section (07 K): exact payload numbers for this seed.
    for expected in [
        "database:",
        "pages:",
        "total:",
        "free pages:",
        "25 B (content + image bytes)", // len("keeper facts persist here")
        "8 B (raw LE f32)",             // one 2-d embedding
        "8 B (text + metadata)",        // len("keeper") + len("{}")
        "fts index:",
    ] {
        assert!(
            stdout.contains(expected),
            "stats missing {expected}: {stdout}"
        );
    }
}

#[test]
fn search_excludes_expired_chunks_before_a_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(db_path(dir.path())).unwrap();
    let mut record = source("ttl", "ttl");
    record.embedding_model_id = "mock/hash@8".into();
    store.insert_source(&record, "h").unwrap();
    for (ordinal, expires) in [Some(PAST), None, Some(i64::MAX)].into_iter().enumerate() {
        let mut row = chunk("ttl", ordinal as u32, &format!("text{ordinal}"), expires);
        row.embedding_model_id = record.embedding_model_id.clone();
        row.embedding = hiddengems_providers::MockEmbedder::vector_for("query");
        store.insert_chunks(&[row]).unwrap();
    }
    let output = hg(dir.path())
        .env("HG_EMBED_DUMMY", "1")
        .args(["search", "query", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        !text.contains("text0") && text.contains("text1") && text.contains("text2"),
        "{text}"
    );
}
