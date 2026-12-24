//! `hgem map` (IDX-16, feature `docmap`), offline and deterministic: a tempdir index is
//! seeded through the store API with synthetic embeddings (no embedder involved —
//! document embeddings are means of the stored chunks), then the real binary builds,
//! persists and reports the map.

use std::process::Command;

use hiddengems_core::config::DB_FILENAME;
use hiddengems_core::contract::{Chunk, ChunkKind, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID};
use hiddengems_core::store::Store;

const MODEL: &str = "local/map-cli-test@4";
const DIMS: usize = 4;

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

/// Seeds two topic groups of 4 documents each (2 chunks per document) around the two
/// canonical basis directions.
fn seed(data_dir: impl AsRef<std::path::Path>) {
    let store = Store::open(db_path(&data_dir)).unwrap();
    for topic in 0..2usize {
        for doc in 0..4usize {
            let id = format!("t{topic}-d{doc:02}");
            store
                .insert_source(
                    &SourceRecord {
                        document_id: id.clone(),
                        content: format!("topic {topic} document {doc} body"),
                        source_link: format!("/docs/{id}.txt"),
                        source_type: SourceType::Text,
                        timestamp: 1_797_773_774_000,
                        document_name: Some(format!("{id}.txt")),
                        image: None,
                        mime_type: Some("text/plain".into()),
                        user_id: String::new(),
                        embedding_model_id: MODEL.into(),
                    },
                    "h",
                )
                .unwrap();
            let term = if topic == 0 { "budget" } else { "recipe" };
            let chunks: Vec<Chunk> = (0..2usize)
                .map(|ordinal| {
                    let mut embedding = vec![0.0f32; DIMS];
                    embedding[topic * 2] = 1.0;
                    embedding[topic * 2 + 1] = if ordinal == 0 { 0.2 } else { -0.2 };
                    let norm: f32 = embedding.iter().map(|v| v * v).sum::<f32>().sqrt();
                    for value in &mut embedding {
                        *value /= norm;
                    }
                    Chunk {
                        chunk_id: UNASSIGNED_CHUNK_ID,
                        document_id: id.clone(),
                        ordinal: ordinal as u32,
                        text: format!("{term} notes chunk {ordinal} shared {term} context"),
                        kind: ChunkKind::Text,
                        metadata: serde_json::json!({}),
                        expires_at: None,
                        embedding_model_id: MODEL.into(),
                        embedding,
                    }
                })
                .collect();
            store.insert_chunks(&chunks).unwrap();
        }
    }
}

#[test]
fn map_builds_persists_and_reports_the_seeded_index() {
    let dir = tempfile::tempdir().unwrap();
    seed(&dir);

    let output = hg(&dir).args(["map", "--json"]).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let payload: serde_json::Value = serde_json::from_str(&stdout).expect("JSON stdout");
    assert_eq!(payload["embedding_model_id"], MODEL);
    assert_eq!(payload["documents"].as_array().unwrap().len(), 8);
    assert_eq!(payload["clusters"].as_array().unwrap().len(), 2);
    for cluster in payload["clusters"].as_array().unwrap() {
        assert_eq!(cluster["size"], 4);
        assert!(cluster["radius"].as_f64().unwrap() >= 0.0);
        assert!(cluster["label"].as_str().unwrap().starts_with("cluster-"));
    }
    let documents = payload["documents"].as_array().unwrap();
    assert!(documents.iter().all(|doc| doc["x"].is_f64()));
    assert!(
        documents
            .iter()
            .all(|doc| doc["cluster"].as_str().unwrap().starts_with("cluster-"))
    );

    // The rows landed in the map tables (the JSON build persists as a side effect).
    let store = Store::open(db_path(&dir)).unwrap();
    assert_eq!(store.map_points().unwrap().len(), 8);
    assert_eq!(store.map_topics().unwrap().len(), 2);
    assert_eq!(store.recorded_map_model().unwrap().as_deref(), Some(MODEL));

    // The human summary reports the same counts.
    let output = hg(&dir).arg("map").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("documents mapped: 8"), "{stdout}");
    assert!(stdout.contains("clusters:         2"), "{stdout}");
    assert!(stdout.contains("budget"), "{stdout}");
    assert!(stdout.contains("recipe"), "{stdout}");
}

#[test]
fn map_refuses_a_mixed_model_index_loudly() {
    let dir = tempfile::tempdir().unwrap();
    seed(&dir);
    // Plant a foreign-space chunk behind the store's back (the write path would
    // refuse it; a corrupt index could still look like this).
    let raw = rusqlite::Connection::open(db_path(&dir)).unwrap();
    raw.execute(
        "UPDATE chunks SET embedding_model_id = 'other/model@4'
         WHERE document_id = 't0-d00' AND ordinal = 1",
        [],
    )
    .unwrap();

    let output = hg(&dir).arg("map").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("other/model@4"), "{stderr}");
    assert!(stderr.contains("embedding"), "{stderr}");
}

#[test]
fn map_on_an_empty_index_reports_zero_documents() {
    let dir = tempfile::tempdir().unwrap();
    let output = hg(&dir).arg("map").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("documents mapped: 0"), "{stdout}");
    assert!(stdout.contains("(empty index)"), "{stdout}");

    // --json on an empty index yields the empty shape.
    let output = hg(&dir).args(["map", "--json"]).output().unwrap();
    let payload: serde_json::Value =
        serde_json::from_str(&String::from_utf8(output.stdout).unwrap()).unwrap();
    assert_eq!(payload["documents"].as_array().unwrap().len(), 0);
    assert_eq!(payload["clusters"].as_array().unwrap().len(), 0);
    assert_eq!(payload["edges"].as_array().unwrap().len(), 0);
}
