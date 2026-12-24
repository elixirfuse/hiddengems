//! Hardening tests for `Store`: Unix file permissions, concurrent WAL access,
//! non-finite / empty embedding guards, the schema's own checks, cross-argument and
//! Invariant-1 write-time checks, and safe FTS5 search + vacuum rebuild.

use hiddengems_core::Error;
use hiddengems_core::contract::{
    Chunk, ChunkKind, SearchQuery, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID, VectorStore,
};
use hiddengems_core::error::StoreError;
use hiddengems_core::store::{DocState, Store, encode_f32_le};

const MODEL_A: &str = "local/model-a@3";
const MODEL_B_SAME_DIMS: &str = "local/model-b@3";
const MODEL_C_DIFF_DIMS: &str = "local/model-c@2";

fn source(id: &str, content: &str, user_id: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: content.into(),
        source_link: format!("/docs/{id}.txt"),
        source_type: SourceType::Text,
        timestamp: 1_797_773_774_000,
        document_name: Some(format!("{id}.txt")),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: user_id.into(),
        embedding_model_id: MODEL_A.into(),
    }
}

fn chunk(doc_id: &str, ordinal: u32, text: &str, emb: &[f32], model: &str) -> Chunk {
    Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: doc_id.into(),
        ordinal,
        text: text.into(),
        embedding: emb.to_vec(),
        kind: ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at: None,
        embedding_model_id: model.into(),
    }
}

fn state(doc_id: &str, hash: &str, model: &str) -> DocState {
    DocState {
        document_id: doc_id.into(),
        rag_engine: "default".into(),
        content_hash: hash.into(),
        embedding_model_id: model.into(),
        format_version: 1,
        max_tokens_per_chunk: 480,
        chunk_overlap: 5,
        chunker: None,
    }
}

#[cfg(unix)]
#[test]
fn data_dir_and_db_files_are_owner_only_and_tightened_on_open() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("private_data");
    let db_path = data_dir.join("hiddengems.db");

    let store = Store::open(&db_path).unwrap();
    store
        .insert_source(&source("d1", "secret text", ""), "h1")
        .unwrap();
    drop(store);

    let dir_mode = std::fs::metadata(&data_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "data_dir mode was {dir_mode:o}");
    for path in [
        db_path.clone(),
        data_dir.join("hiddengems.db-wal"),
        data_dir.join("hiddengems.db-shm"),
    ] {
        if path.exists() {
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{} mode was {mode:o}", path.display());
        }
    }

    // Reopening a world-readable DB tightens it back to 0600.
    std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let _store = Store::open(&db_path).unwrap();
    let mode = std::fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "reopened db mode was {mode:o}");
}

#[test]
fn concurrent_open_and_writes_wait_on_busy_timeout_without_sqlite_busy() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("shared.db");
    let _init = Store::open(&db_path).unwrap();

    let threads: Vec<_> = (0..6)
        .map(|i| {
            let path = db_path.clone();
            std::thread::spawn(move || {
                let store = Store::open(&path).unwrap();
                let doc_id = format!("d-{i}");
                let rec = source(&doc_id, &format!("document {i}"), "");
                let ch = [chunk(&doc_id, 0, "text", &[1.0, 0.0, 0.0], MODEL_A)];
                let st = state(&doc_id, &format!("h-{i}"), MODEL_A);
                store.replace_document(&rec, &format!("h-{i}"), &ch, &st)
            })
        })
        .collect();

    for handle in threads {
        handle.join().unwrap().unwrap();
    }
    let store = Store::open(&db_path).unwrap();
    assert_eq!(store.chunk_count(None).unwrap(), 6);
}

#[test]
fn empty_and_non_finite_embeddings_are_rejected_everywhere() {
    let mut store = Store::open_in_memory().unwrap();
    let rec = source("d1", "body", "");
    let st = state("d1", "h1", MODEL_A);
    store.insert_source(&rec, "h1").unwrap();

    for bad in [
        vec![],
        vec![f32::NAN, 0.0, 0.0],
        vec![f32::INFINITY, 0.0, 0.0],
        vec![f32::NEG_INFINITY, 0.0, 0.0],
    ] {
        let ch = [chunk("d1", 0, "t", &bad, MODEL_A)];
        assert!(matches!(
            store.insert_chunks(&ch),
            Err(Error::Store(StoreError::InvalidEmbedding(_)))
        ));
        assert!(matches!(
            store.replace_document(&rec, "h1", &ch, &st),
            Err(Error::Store(StoreError::InvalidEmbedding(_)))
        ));
        assert!(matches!(
            store.upsert_chunks(&rec, &ch),
            Err(Error::Store(StoreError::InvalidEmbedding(_)))
        ));
        assert!(matches!(
            store.search(&SearchQuery::new(bad)),
            Err(Error::Store(StoreError::InvalidEmbedding(_)))
        ));
    }
}

#[test]
fn planted_nan_blob_is_rejected_on_decode_and_skipped_safely_in_search() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("nan.db");
    let store = Store::open(&db_path).unwrap();
    let rec1 = source("good", "good doc", "");
    let rec2 = source("bad", "bad doc", "");
    store.insert_source(&rec1, "h1").unwrap();
    store.insert_source(&rec2, "h2").unwrap();
    store
        .insert_chunks(&[chunk("good", 0, "ok", &[1.0, 0.0, 0.0], MODEL_A)])
        .unwrap();

    // Plant a NaN vector behind the store's back.
    let raw = rusqlite::Connection::open(&db_path).unwrap();
    raw.execute(
        "INSERT INTO chunks (document_id, ordinal, text, embedding, kind, metadata, embedding_model_id)
         VALUES ('bad', 0, 'poison', ?1, 'text', '{}', ?2)",
        rusqlite::params![encode_f32_le(&[f32::NAN, 0.0, 0.0]), MODEL_A],
    )
    .unwrap();
    drop(raw);

    assert!(matches!(
        store.chunks_of("bad"),
        Err(Error::Store(StoreError::Corrupt(_)))
    ));

    let hits = store
        .search(&SearchQuery::new(vec![1.0, 0.0, 0.0]))
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chunk.document_id, "good");
}

#[test]
fn v0003_triggers_enforce_nonempty_blobs_and_integer_ranges() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("triggers.db");
    let store = Store::open(&db_path).unwrap();
    store
        .insert_source(&source("d1", "body", ""), "h1")
        .unwrap();
    drop(store);

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    // Empty chunks.embedding.
    assert!(
        conn.execute(
            "INSERT INTO chunks (document_id, ordinal, text, embedding, embedding_model_id)
             VALUES ('d1', 0, 'x', X'', 'm')",
            [],
        )
        .is_err()
    );
    // Negative ordinal.
    assert!(
        conn.execute(
            "INSERT INTO chunks (document_id, ordinal, text, embedding, embedding_model_id)
             VALUES ('d1', -1, 'x', ?1, 'm')",
            [encode_f32_le(&[1.0])],
        )
        .is_err()
    );
    // Invalid doc_state chunking params.
    assert!(
        conn.execute(
            "INSERT INTO doc_state (document_id, rag_engine, content_hash, embedding_model_id,
                                    format_version, max_tokens_per_chunk, chunk_overlap)
             VALUES ('d1', 'e', 'h', 'm', 1, 0, 0)",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO doc_state (document_id, rag_engine, content_hash, embedding_model_id,
                                    format_version, max_tokens_per_chunk, chunk_overlap)
             VALUES ('d1', 'e', 'h', 'm', 1, 10, 10)",
            [],
        )
        .is_err()
    );
    // A point of the map without a usable vector.
    conn.execute_batch(
        "INSERT INTO map_topics (id, name, x, y, z, size) VALUES (1, 't', 0, 0, 0, 1)",
    )
    .unwrap();
    let point = |vector: &str| {
        conn.execute_batch(&format!(
            "INSERT INTO map_points (document_id, vector, x, y, z, topic_id)
             VALUES ('d1', {vector}, 0, 0, 0, 1)"
        ))
    };
    for bad in ["X''", "X'010203'", "'abcd'", "NULL"] {
        assert!(point(bad).is_err(), "{bad}");
    }
    point("X'0000803F'").unwrap();
}

#[test]
fn write_checks_enforce_matching_document_ids_and_single_embedding_space() {
    let mut store = Store::open_in_memory().unwrap();
    let d1 = source("d1", "first", "");
    let d1_chunks = [chunk("d1", 0, "first", &[1.0, 0.0, 0.0], MODEL_A)];
    let d1_state = state("d1", "h1", MODEL_A);
    store
        .replace_document(&d1, "h1", &d1_chunks, &d1_state)
        .unwrap();

    // Cross-argument mismatches fail and leave d1 intact.
    assert!(matches!(
        store.replace_document(
            &d1,
            "h2",
            &[chunk("other", 0, "bad", &[1.0, 0.0, 0.0], MODEL_A)],
            &d1_state
        ),
        Err(Error::Store(StoreError::InvalidWrite(_)))
    ));
    assert!(matches!(
        store.upsert_chunks(&d1, &[chunk("other", 0, "bad", &[1.0, 0.0, 0.0], MODEL_A)]),
        Err(Error::Store(StoreError::InvalidWrite(_)))
    ));
    assert!(matches!(
        store.replace_document(&d1, "h2", &d1_chunks, &state("other", "h2", MODEL_A)),
        Err(Error::Store(StoreError::InvalidWrite(_)))
    ));
    assert!(matches!(
        store.replace_document(&d1, "h2", &d1_chunks, &state("d1", "h2", MODEL_B_SAME_DIMS)),
        Err(Error::Store(StoreError::InvalidWrite(_)))
    ));

    // Invariant 1: mixing models (even at equal dims) or dims fails and rolls back.
    let d2 = source("d2", "second", "");
    store.insert_source(&d2, "h2").unwrap();
    assert!(matches!(
        store.insert_chunks(&[chunk("d2", 0, "x", &[0.0, 1.0, 0.0], MODEL_B_SAME_DIMS)]),
        Err(Error::DimMismatch { .. })
    ));
    assert!(matches!(
        store.replace_document(
            &d2,
            "h2",
            &[chunk("d2", 0, "x", &[0.0, 1.0], MODEL_C_DIFF_DIMS)],
            &state("d2", "h2", MODEL_C_DIFF_DIMS)
        ),
        Err(Error::DimMismatch { .. })
    ));
    assert_eq!(
        store.chunks_of("d1").unwrap()[0].embedding_model_id,
        MODEL_A
    );

    // Replacing the sole document with a new model succeeds (old rows deleted first).
    store.delete_source("d2").unwrap();
    store
        .replace_document(
            &d1,
            "h3",
            &[chunk(
                "d1",
                0,
                "re-embedded",
                &[0.0, 1.0],
                MODEL_C_DIFF_DIMS,
            )],
            &state("d1", "h3", MODEL_C_DIFF_DIMS),
        )
        .unwrap();
    assert_eq!(
        store.chunks_of("d1").unwrap()[0].embedding_model_id,
        MODEL_C_DIFF_DIMS
    );
}

#[test]
fn fts_quotes_wildcards_filters_user_id_and_survives_vacuum() {
    let store = Store::open_in_memory().unwrap();
    store
        .insert_source(&source("u1-a", "alpha beta", "alice"), "h1")
        .unwrap();
    store
        .insert_source(&source("u1-b", "gamma delta", "alice"), "h2")
        .unwrap();
    store
        .insert_source(&source("u2-a", "alpha omega", "bob"), "h3")
        .unwrap();

    // `alp*` is NOT treated as a prefix wildcard.
    assert!(
        store
            .fts_search_for_user("alice", "alp*", 10)
            .unwrap()
            .is_empty()
    );
    // User partitions are isolated.
    assert_eq!(
        store.fts_search_for_user("alice", "alpha", 10).unwrap(),
        ["u1-a"]
    );
    assert_eq!(
        store.fts_search_for_user("bob", "alpha", 10).unwrap(),
        ["u2-a"]
    );

    // Vacuum after deletes keeps FTS in sync.
    store.delete_source("u1-b").unwrap();
    store.vacuum().unwrap();
    assert_eq!(
        store.fts_search_for_user("alice", "alpha", 10).unwrap(),
        ["u1-a"]
    );
    assert!(
        store
            .fts_search_for_user("alice", "gamma", 10)
            .unwrap()
            .is_empty()
    );
}
