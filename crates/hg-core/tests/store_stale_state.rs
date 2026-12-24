//! Store state that used to outlive what it describes.

use hiddengems_core::contract::{
    Chunk, ChunkKind, SearchQuery, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID, VectorStore,
};
use hiddengems_core::store::{DocState, Forgotten, SpeakerProfile, Store};

fn source(id: &str, model: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: format!("text of {id}"),
        source_link: format!("/{id}.txt"),
        source_type: SourceType::Text,
        timestamp: 0,
        document_name: None,
        image: None,
        mime_type: None,
        user_id: String::new(),
        embedding_model_id: model.into(),
    }
}

fn chunk(document_id: &str, model: &str) -> Chunk {
    Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: document_id.into(),
        ordinal: 0,
        text: format!("text of {document_id}"),
        embedding: vec![1.0, 0.0],
        kind: ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at: None,
        embedding_model_id: model.into(),
    }
}

/// `doc_state` promises which content the chunks hold. Left behind, it makes the next
/// ingest of the old content skip although the chunks are different ones.
#[test]
fn replacing_chunks_directly_forgets_the_old_index_state() {
    let mut store = Store::open_in_memory().unwrap();
    let (record, chunks) = (source("d", "m@2"), [chunk("d", "m@2")]);
    let state = DocState {
        document_id: "d".into(),
        rag_engine: "default".into(),
        content_hash: "old".into(),
        embedding_model_id: "m@2".into(),
        format_version: 1,
        max_tokens_per_chunk: 480,
        chunk_overlap: 5,
        chunker: None,
    };
    store
        .replace_document(&record, "old", &chunks, &state)
        .unwrap();
    store.upsert_chunks(&record, &chunks).unwrap();
    assert_eq!(store.doc_state("d", "default").unwrap(), None);
}

/// Documents without text keep the model they were last seen with, but only chunks decide
/// what a search accepts.
#[test]
fn the_index_model_is_the_one_of_its_chunks() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .insert_source(&source("empty", "retired@2"), "h")
        .unwrap();
    assert_eq!(
        store.index_model_id().unwrap().as_deref(),
        Some("retired@2")
    );
    store
        .upsert_chunks(&source("full", "current@2"), &[chunk("full", "current@2")])
        .unwrap();
    assert_eq!(
        store.index_model_id().unwrap().as_deref(),
        Some("current@2")
    );
}

#[test]
fn a_huge_top_k_does_not_reserve_memory_for_it() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .upsert_chunks(&source("d", "m@2"), &[chunk("d", "m@2")])
        .unwrap();
    let hits = store
        .search(&SearchQuery {
            embedding: vec![1.0, 0.0],
            top_k: u32::MAX,
            min_similarity: 0.0,
            allowed_document_ids: None,
            metadata_filter: None,
            as_of: None,
            embedding_model_id: None,
        })
        .unwrap();
    assert_eq!(hits.len(), 1);
}

/// SQLite only marks replaced bytes as free. For a voiceprint whose consent was withdrawn,
/// that would leave it readable in the file.
#[test]
fn a_revoked_voiceprint_is_gone_from_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.db");
    let store = Store::open(&path).unwrap();
    let centroid: Vec<f32> = (0..256).map(|n| 0.123 + n as f32).collect();
    let needle: Vec<u8> = centroid[..8].iter().flat_map(|v| v.to_le_bytes()).collect();
    let on_disk = || {
        ["index.db", "index.db-wal"].iter().any(|name| {
            std::fs::read(dir.path().join(name))
                .is_ok_and(|bytes| bytes.windows(needle.len()).any(|window| window == needle))
        })
    };
    store
        .upsert_speaker_profile(&SpeakerProfile {
            id: "sp".into(),
            name: "speaker".into(),
            named: false,
            consent: true,
            embedding_model_id: "local/voice@256".into(),
            centroid: Some(centroid.clone()),
        })
        .unwrap();
    assert!(on_disk(), "the probe finds a stored voiceprint");
    assert_eq!(store.forget_speaker("sp").unwrap(), Forgotten::Erased);
    assert!(!on_disk(), "with the store still open");
    drop(store);
    assert!(!on_disk(), "after the final checkpoint");
}

#[cfg(unix)]
#[test]
fn a_database_reached_through_a_symlink_is_tightened_too() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let (real, link) = (dir.path().join("real.db"), dir.path().join("link.db"));
    drop(Store::open(&real).unwrap());
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o644)).unwrap();
    symlink(&real, &link).unwrap();
    let _store = Store::open(&link).unwrap();
    let mode = std::fs::metadata(&real).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "mode is {mode:o}");
}
