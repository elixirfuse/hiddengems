//! IDX-1 acceptance (row CRUD): sources, chunks, kv and doc_state round-trip through
//! the store API, constraint failures leave nothing behind, and file stores work from
//! two connections. Schema/migration/FTS coverage lives in `store_schema.rs`; the shared
//! row builders are duplicated on purpose so each file stays under 400 lines.

use hiddengems_core::contract::{Chunk, ChunkKind, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID};
use hiddengems_core::error::StoreError;
use hiddengems_core::store::{DocState, Store};
use hiddengems_core::{Error, Result};

const MODEL: &str = "local/embeddinggemma-2-onnx@768";

fn source(id: &str, content: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: content.into(),
        source_link: format!("/docs/{id}.md"),
        source_type: SourceType::File,
        timestamp: 1_797_773_774_000,
        document_name: Some(format!("{id}.md")),
        image: None,
        mime_type: Some("text/markdown".into()),
        user_id: String::new(), // empty means the default partition
        embedding_model_id: MODEL.into(),
    }
}

fn chunk(document_id: &str, ordinal: u32, text: &str, embedding: &[f32]) -> Chunk {
    Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: document_id.into(),
        ordinal,
        text: text.into(),
        embedding: embedding.to_vec(),
        kind: ChunkKind::Text,
        metadata: serde_json::json!({ "ordinal": ordinal }),
        expires_at: None,
        embedding_model_id: MODEL.into(),
    }
}

fn state(document_id: &str, rag_engine: &str, content_hash: &str) -> DocState {
    DocState {
        document_id: document_id.into(),
        rag_engine: rag_engine.into(),
        content_hash: content_hash.into(),
        embedding_model_id: MODEL.into(),
        format_version: 1,
        max_tokens_per_chunk: 480,
        chunk_overlap: 5,
        chunker: None,
    }
}

#[test]
fn sources_round_trip_every_column() {
    let store = Store::open_in_memory().unwrap();
    let mut record = source("d-image", "");
    record.source_type = SourceType::Other(9);
    record.document_name = None;
    record.mime_type = None;
    record.image = Some(vec![0x89, 0x50, 0x4e, 0x47]);
    store.insert_source(&record, "cafebabe").unwrap();

    let row = store.source("d-image").unwrap().unwrap();
    // An empty user_id is stored as the default partition.
    assert_eq!(
        row.record,
        SourceRecord {
            user_id: "local_user".into(),
            ..record
        }
    );
    assert_eq!(row.content_hash, "cafebabe");
    assert!(row.indexed_at > 0);
    assert!(store.source("missing").unwrap().is_none());
}

#[test]
fn reinserting_a_source_replaces_its_row() {
    let store = Store::open_in_memory().unwrap();
    store
        .insert_source(&source("d1", "first draft"), "h1")
        .unwrap();
    store
        .insert_source(&source("d1", "second draft"), "h2")
        .unwrap();

    let row = store.source("d1").unwrap().unwrap();
    assert_eq!(row.record.content, "second draft");
    assert_eq!(row.content_hash, "h2");
    assert_eq!(store.fts_search("first", 10).unwrap(), Vec::<String>::new());
}

#[test]
fn chunks_round_trip_with_little_endian_embeddings_and_json_metadata() {
    let store = Store::open_in_memory().unwrap();
    store.insert_source(&source("d1", "body"), "h1").unwrap();

    let mut image = chunk("d1", 1, "figure 1", &[0.5, -0.25, 0.75]);
    image.kind = ChunkKind::Image { vision_tokens: 256 };
    image.metadata = serde_json::json!({ "page": 1, "tags": ["fig"] });
    image.expires_at = Some(1_800_000_000);
    let mut input = vec![chunk("d1", 0, "body text", &[1.0, 0.0, -2.0]), image];
    assert!(input.iter().all(|c| c.chunk_id == UNASSIGNED_CHUNK_ID));

    let ids = store.insert_chunks(&input).unwrap();
    assert_eq!(ids.len(), 2);
    assert!(
        ids.iter().all(|id| *id > 0),
        "ids assigned by SQLite: {ids:?}"
    );
    assert_ne!(ids[0], ids[1]);

    for (chunk, id) in input.iter_mut().zip(&ids) {
        chunk.chunk_id = *id;
    }
    let stored = store.chunks_of("d1").unwrap();
    assert_eq!(stored, input);
    assert_eq!(store.chunks_of("missing").unwrap(), Vec::<Chunk>::new());
}

#[test]
fn a_failed_chunk_batch_leaves_nothing_behind() {
    let store = Store::open_in_memory().unwrap();
    store.insert_source(&source("d1", "body"), "h1").unwrap();
    store
        .insert_chunks(&[chunk("d1", 0, "first", &[1.0])])
        .unwrap();

    // Ordinal 0 already exists for d1: the UNIQUE constraint rejects the batch.
    let err = store
        .insert_chunks(&[
            chunk("d1", 1, "would be new", &[1.0]),
            chunk("d1", 0, "duplicate ordinal", &[1.0]),
        ])
        .unwrap_err();
    assert!(
        matches!(err, Error::Store(StoreError::Sqlite(_))),
        "expected a constraint failure, got {err:?}"
    );
    assert_eq!(
        store.chunk_count(Some("d1")).unwrap(),
        1,
        "no partial insert"
    );
    assert_eq!(store.chunks_of("d1").unwrap()[0].text, "first");

    assert_eq!(store.delete_chunks("d1").unwrap(), 1);
    assert_eq!(store.delete_chunks("d1").unwrap(), 0);
    assert!(
        store.source("d1").unwrap().is_some(),
        "the source itself stays"
    );
}

#[test]
fn kv_holds_json_values() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.kv_get("ledger").unwrap(), None);

    store
        .kv_set(
            "ledger",
            &serde_json::json!({ "openai": { "tokens": 120, "usd": 0.0002 } }),
        )
        .unwrap();
    assert_eq!(
        store.kv_get("ledger").unwrap(),
        Some(serde_json::json!({ "openai": { "tokens": 120, "usd": 0.0002 } }))
    );

    store.kv_set("ledger", &serde_json::json!(7)).unwrap();
    assert_eq!(store.kv_get("ledger").unwrap(), Some(serde_json::json!(7)));
    assert_eq!(store.kv_get("other").unwrap(), None);
}

#[test]
fn doc_state_is_keyed_by_document_and_engine() {
    let store = Store::open_in_memory().unwrap();
    store.insert_source(&source("d1", "body"), "h1").unwrap();
    assert_eq!(store.doc_state("d1", "engine-a").unwrap(), None);

    store
        .upsert_doc_state(&state("d1", "engine-a", "hash-1"))
        .unwrap();
    store
        .upsert_doc_state(&state("d1", "engine-b", "hash-1"))
        .unwrap();
    assert_eq!(
        store.doc_state("d1", "engine-a").unwrap(),
        Some(state("d1", "engine-a", "hash-1"))
    );
    assert_eq!(
        store.doc_state("d1", "engine-b").unwrap(),
        Some(state("d1", "engine-b", "hash-1"))
    );

    // Same key again: the row is replaced, not duplicated.
    store
        .upsert_doc_state(&state("d1", "engine-a", "hash-2"))
        .unwrap();
    assert_eq!(
        store.doc_state("d1", "engine-a").unwrap(),
        Some(state("d1", "engine-a", "hash-2"))
    );
    assert_eq!(
        store.doc_state("d1", "engine-b").unwrap(),
        Some(state("d1", "engine-b", "hash-1"))
    );
}

#[test]
fn the_schema_refuses_a_malformed_embedding_blob() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hiddengems.db");
    let store = Store::open(&path).unwrap();
    store.insert_source(&source("d1", "body"), "h1").unwrap();
    store
        .insert_chunks(&[chunk("d1", 0, "body text", &[1.0])])
        .unwrap();

    // A second connection to the same file bypasses the store API entirely, so this is
    // the schema alone rejecting an embedding whose length is not a multiple of 4.
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        let err = conn
            .execute(
                "UPDATE chunks SET embedding = x'0000803F00' WHERE document_id = 'd1'",
                [],
            )
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("CHECK constraint failed: typeof(embedding)"),
            "{err}"
        );
    }
    assert_eq!(store.chunks_of("d1").unwrap()[0].embedding, [1.0]);
}

#[test]
fn a_file_store_is_usable_from_two_connections_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hiddengems.db");
    let writer = Store::open(&path).unwrap();
    writer
        .insert_source(&source("d1", "visible to others"), "h1")
        .unwrap();

    // WAL mode lets a second connection read while the first one stays open.
    let reader = Store::open(&path).unwrap();
    assert_eq!(
        reader.source("d1").unwrap().unwrap().record.content,
        "visible to others"
    );
    assert_eq!(reader.fts_search("others", 5).unwrap(), ["d1"]);
}

#[test]
fn store_errors_convert_from_every_storage_layer() -> Result<()> {
    let store = Store::open_in_memory().unwrap();
    store.insert_source(&source("d1", "body"), "h1").unwrap();
    let row = store.source("d1")?.expect("the source was just inserted");
    assert_eq!(row.content_hash, "h1");

    // The `?` path for raw rusqlite failures resolves to `Error::Store`.
    let conn = rusqlite::Connection::open_in_memory().map_err(Error::from)?;
    let err = conn
        .execute("SELECT * FROM no_such_table", [])
        .map_err(Error::from);
    assert!(matches!(err, Err(Error::Store(StoreError::Sqlite(_)))));
    Ok(())
}

#[test]
fn replace_document_updates_atomically_and_rolls_back_on_failure() {
    let store = Store::open_in_memory().unwrap();
    let initial = source("d1", "first version");
    let initial_chunks = [chunk("d1", 0, "v1 chunk 0", &[1.0, 0.0])];
    let initial_state = state("d1", "default", "h1");
    let ids = store
        .replace_document(&initial, "h1", &initial_chunks, &initial_state)
        .unwrap();
    assert_eq!(ids.len(), 1);
    assert_eq!(store.chunks_of("d1").unwrap()[0].text, "v1 chunk 0");
    assert_eq!(store.fts_search("first", 5).unwrap(), ["d1"]);

    // Failing chunk batch (duplicate ordinal) must roll back source, chunks, and doc_state.
    let bad_chunks = [
        chunk("d1", 0, "v2 chunk 0", &[0.0, 1.0]),
        chunk("d1", 0, "duplicate ordinal", &[0.0, 1.0]),
    ];
    let err = store
        .replace_document(
            &source("d1", "second version"),
            "h2",
            &bad_chunks,
            &state("d1", "default", "h2"),
        )
        .unwrap_err();
    assert!(matches!(err, Error::Store(StoreError::Sqlite(_))));
    assert_eq!(
        store.source("d1").unwrap().unwrap().record.content,
        "first version"
    );
    assert_eq!(store.chunks_of("d1").unwrap()[0].text, "v1 chunk 0");
    assert_eq!(
        store
            .doc_state("d1", "default")
            .unwrap()
            .unwrap()
            .content_hash,
        "h1"
    );
    assert_eq!(store.fts_search("second", 5).unwrap(), Vec::<String>::new());

    // Valid replacement updates source, chunks, doc_state, and FTS together.
    let v2_chunks = [
        chunk("d1", 0, "v2 chunk 0", &[0.0, 1.0]),
        chunk("d1", 1, "v2 chunk 1", &[1.0, 0.0]),
    ];
    store
        .replace_document(
            &source("d1", "second version"),
            "h2",
            &v2_chunks,
            &state("d1", "default", "h2"),
        )
        .unwrap();
    assert_eq!(
        store.source("d1").unwrap().unwrap().record.content,
        "second version"
    );
    assert_eq!(store.chunks_of("d1").unwrap().len(), 2);
    assert_eq!(
        store
            .doc_state("d1", "default")
            .unwrap()
            .unwrap()
            .content_hash,
        "h2"
    );
    assert_eq!(store.fts_search("first", 5).unwrap(), Vec::<String>::new());
    assert_eq!(store.fts_search("second", 5).unwrap(), ["d1"]);
}
