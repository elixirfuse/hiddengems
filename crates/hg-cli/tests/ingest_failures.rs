//! `hgem ingest` and `hgem search` must fail loudly: scripts read the exit code, and an index
//! embedded by another model of the same width ranks garbage without any visible error.

use std::path::Path;
use std::process::{Command, Output};

use hiddengems_core::contract::{
    Chunk, ChunkKind, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID, VectorStore,
};
use hiddengems_core::store::Store;

fn hg(data_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command
        .env_remove("RUST_LOG")
        .env("HG_EMBED_DUMMY", "1")
        .env("HG_DATA_DIR", data_dir);
    command
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// One document whose chunk, as wide as the dummy embedder's, was written by a model this build does not run.
fn seed_foreign_index(data_dir: &Path) {
    std::fs::create_dir_all(data_dir).unwrap();
    let mut store = Store::open(data_dir.join(hiddengems_core::config::DB_FILENAME)).unwrap();
    let mut embedding = vec![0.0; 8];
    embedding[0] = 1.0;
    let model = "local/retired-model@8".to_owned();
    let source = SourceRecord {
        document_id: "old".into(),
        content: "old text".into(),
        source_link: "/old.txt".into(),
        source_type: SourceType::Text,
        timestamp: 0,
        document_name: Some("old.txt".into()),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: model.clone(),
    };
    let chunk = Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: "old".into(),
        ordinal: 0,
        text: "old text".into(),
        embedding,
        kind: ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at: None,
        embedding_model_id: model,
    };
    store.upsert_chunks(&source, &[chunk]).unwrap();
}

#[test]
fn a_missing_path_is_reported_and_exits_nonzero() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("good.txt"),
        "The budget review is Tuesday.\n",
    )
    .unwrap();
    let output = hg(&dir.path().join("data"))
        .arg("ingest")
        .arg(dir.path().join("no-such-folder"))
        .arg(dir.path().join("good.txt"))
        .output()
        .unwrap();
    let shown = text(&output);
    assert_eq!(output.status.code(), Some(1), "{shown}");
    assert!(shown.contains("no-such-folder"), "{shown}");
    assert!(shown.contains("os error"), "the reason is named: {shown}");
    assert!(
        shown.contains("indexed good-"),
        "the rest still ran: {shown}"
    );
}

#[test]
fn a_document_that_fails_to_index_exits_nonzero() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    seed_foreign_index(&data);
    std::fs::write(dir.path().join("new.txt"), "Fresh text.\n").unwrap();
    let output = hg(&data)
        .arg("ingest")
        .arg(dir.path().join("new.txt"))
        .output()
        .unwrap();
    let shown = text(&output);
    assert!(shown.contains("failed new-"), "{shown}");
    assert_eq!(output.status.code(), Some(1), "{shown}");
}

/// A document that cannot be read is missing from the index: a script has to notice.
#[test]
fn a_damaged_file_fails_with_its_reason_and_an_unknown_format_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let docs = dir.path().join("docs");
    std::fs::create_dir(&docs).unwrap();
    std::fs::write(docs.join("disk.iso"), [0_u8, 1, 2]).unwrap();
    std::fs::write(docs.join("notes.txt"), "The budget review is Tuesday.\n").unwrap();
    let ingest = || hg(&data).arg("ingest").arg(&docs).output().unwrap();
    let output = ingest();
    let shown = text(&output);
    assert_eq!(output.status.code(), Some(0), "{shown}");
    assert!(shown.contains("(unsupported format)"), "{shown}");

    std::fs::write(docs.join("report.pdf"), b"%PDF-1.4\ncut short").unwrap();
    let output = ingest();
    let shown = text(&output);
    assert_eq!(output.status.code(), Some(1), "{shown}");
    assert!(shown.contains("report.pdf: unsupported input"), "{shown}");
    assert!(shown.contains("pdf extraction failed"), "{shown}");

    // A known file that breaks is still in the index, and the message says so.
    std::fs::remove_file(docs.join("report.pdf")).unwrap();
    std::fs::write(docs.join("notes.txt"), [0_u8; 64]).unwrap();
    let output = ingest();
    let shown = text(&output);
    assert_eq!(output.status.code(), Some(1), "{shown}");
    assert!(
        shown.contains("indexed earlier stays searchable"),
        "{shown}"
    );
}

#[test]
fn search_refuses_an_index_embedded_by_another_model_of_equal_width() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    seed_foreign_index(&data);
    let output = hg(&data).args(["search", "old text"]).output().unwrap();
    let shown = text(&output);
    assert!(!output.status.success(), "{shown}");
    assert!(shown.contains("local/retired-model@8"), "{shown}");
}

/// A file has one canonical URI, so reaching it by another name must update its document
/// instead of adding a second one that search then returns twice.
#[cfg(unix)]
#[test]
fn a_file_reached_through_a_symlink_keeps_its_document() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let original = dir.path().join("notes.txt");
    let link = dir.path().join("alias.txt");
    std::os::unix::fs::symlink(&original, &link).unwrap();

    std::fs::write(&original, "First version.\n").unwrap();
    assert!(
        hg(&data)
            .arg("ingest")
            .arg(&original)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(&original, "Second version.\n").unwrap();
    assert!(
        hg(&data)
            .arg("ingest")
            .arg(&link)
            .status()
            .unwrap()
            .success()
    );

    let store = Store::open(data.join(hiddengems_core::config::DB_FILENAME)).unwrap();
    let documents: u64 = store.source_counts().unwrap().iter().map(|(_, n)| n).sum();
    assert_eq!(documents, 1);
}

/// Ingest is where nearly all embedding money goes, so `hgem stats` has to show it.
#[test]
fn ingest_records_its_embedding_usage() {
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let server = runtime.block_on(async {
        let server = MockServer::start().await;
        let body = serde_json::json!({ "embeddings": [vec![1.0_f32; 768]] });
        Mock::given(path("/api/embed"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        server
    });
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::write(dir.path().join("one.txt"), "One short chunk.\n").unwrap();
    let output = hg(&data)
        .env_remove("HG_EMBED_DUMMY")
        .env("HG_EMBEDDING_PROVIDER", "ollama")
        .env("HG_TEST_OLLAMA_BASE", server.uri())
        .arg("ingest")
        .arg(dir.path().join("one.txt"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", text(&output));

    let store = Store::open(data.join(hiddengems_core::config::DB_FILENAME)).unwrap();
    assert_eq!(
        store.kv_get("ledger/embed/ollama").unwrap(),
        Some(serde_json::json!({ "tokens": 1 }))
    );
}
