//! The schema a new library gets: its tables, indexes and triggers, the cascade from a document
//! to its passages, and the full-text index that follows every change. Runs in temporary folders
//! and in memory, so it is the same on macOS, Linux and Windows.

use hiddengems_core::Error;
use hiddengems_core::contract::{Chunk, ChunkKind, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID};
use hiddengems_core::error::StoreError;
use hiddengems_core::store::{DocState, EverythingHit, Store};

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

/// A store holding two indexed documents, each with two chunks.
fn populated() -> Store {
    let store = Store::open_in_memory().unwrap();
    // `d-alpha` is inserted second on purpose, so it gets the higher rowid: full-text
    // ranking then has to disagree with rowid order to be observable.
    for (id, content) in [("d-beta", "alpha beta gamma delta"), ("d-alpha", "alpha")] {
        store.insert_source(&source(id, content), "hash").unwrap();
        store
            .insert_chunks(&[
                chunk(id, 0, &format!("{content} part one"), &[1.0, 0.0]),
                chunk(id, 1, &format!("{content} part two"), &[0.0, 1.0]),
            ])
            .unwrap();
    }
    store
}

#[test]
fn a_fresh_store_has_the_base_schema() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.schema_version().unwrap(), 1);

    let tables = store.object_names("table").unwrap();
    for table in [
        "documents",
        "chunks",
        "doc_state",
        "translations",
        "file_locations",
        "watched_folders",
        "file_stamps",
        "ignored",
        "kv",
        "fts",
        "meetings",
        "segments",
        "meeting_texts",
        "meeting_files",
        "meeting_notes",
        "meeting_answers",
        "speaker_profiles",
        "meeting_speakers",
        "map_topics",
        "map_points",
        "map_links",
        "everything_rows",
        "everything_fts",
    ] {
        assert!(
            tables.iter().any(|t| t == table),
            "missing table {table}: {tables:?}"
        );
    }
    // refinery's own bookkeeping table is hidden from the listing but drives the version.
    assert!(!tables.iter().any(|t| t == "refinery_schema_history"));

    let views = store.object_names("view").unwrap();
    assert_eq!(views, ["everything_text"]);

    let indexes = store.object_names("index").unwrap();
    for index in [
        "documents_listing",
        "chunks_expires_at",
        "chunks_embedding_model_id",
        "file_locations_document_id",
        "segments_meeting_start",
        "meeting_notes_meeting_id",
        "meeting_files_document_id",
        "meeting_speakers_profile_id",
        "map_points_topic_id",
        "map_links_b",
    ] {
        assert!(
            indexes.iter().any(|i| i == index),
            "missing index {index}: {indexes:?}"
        );
    }

    assert_eq!(
        store.object_names("trigger").unwrap(),
        [
            "documents_fts_delete",
            "documents_fts_insert",
            "documents_fts_update",
            "everything_document_delete",
            "everything_document_insert",
            "everything_document_update",
            "everything_index",
            "everything_note_delete",
            "everything_note_insert",
            "everything_note_update",
            "everything_segment_delete",
            "everything_segment_insert",
            "everything_segment_update",
            "everything_transcript_delete",
            "everything_transcript_insert",
            "everything_transcript_update",
        ]
    );

    assert_eq!(store.chunk_count(None).unwrap(), 0);
    assert_eq!(
        store.fts_search("anything", 10).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        store.search_everything("anything", 10).unwrap(),
        Vec::<EverythingHit>::new()
    );
}

#[test]
fn fts_is_an_external_content_table_so_text_is_stored_once() {
    let store = Store::open_in_memory().unwrap();
    let tables = store.object_names("table").unwrap();
    assert!(
        !tables.iter().any(|t| t == "fts_content"),
        "fts keeps its own copy of the text: {tables:?}"
    );
}

#[test]
fn pragmas_are_applied_on_every_connection() {
    let in_memory = Store::open_in_memory().unwrap().pragmas().unwrap();
    assert_eq!(in_memory.journal_mode, "memory");
    assert_eq!(in_memory.synchronous, 1);
    assert_eq!(in_memory.foreign_keys, 1);
    assert_eq!(in_memory.busy_timeout, 5_000);

    let dir = tempfile::tempdir().unwrap();
    let on_disk = Store::open(dir.path().join("hiddengems.db"))
        .unwrap()
        .pragmas()
        .unwrap();
    assert_eq!(on_disk.journal_mode, "wal");
    assert_eq!(on_disk.synchronous, 1);
    assert_eq!(on_disk.foreign_keys, 1);
    assert_eq!(on_disk.busy_timeout, 5_000);
}

#[test]
fn reopening_an_existing_index_is_a_no_op_and_keeps_its_data() {
    let dir = tempfile::tempdir().unwrap();
    // Parents do not exist yet: opening creates them.
    let path = dir.path().join("nested/a/b/hiddengems.db");

    let store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), 1);
    store
        .insert_source(&source("d1", "hello"), "hash-1")
        .unwrap();
    store
        .insert_chunks(&[chunk("d1", 0, "hello", &[1.0])])
        .unwrap();
    drop(store);

    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.schema_version().unwrap(),
        1,
        "the migration ran again"
    );
    assert_eq!(store.chunk_count(None).unwrap(), 1);
    assert_eq!(store.source("d1").unwrap().unwrap().record.content, "hello");
    assert_eq!(store.fts_search("hello", 5).unwrap(), ["d1"]);
}

#[test]
fn deleting_a_source_cascades_to_chunks_and_doc_state() {
    let store = populated();
    store
        .upsert_doc_state(&state("d-alpha", "default", "hash"))
        .unwrap();
    assert_eq!(store.chunk_count(Some("d-alpha")).unwrap(), 2);

    assert!(store.delete_source("d-alpha").unwrap());
    assert_eq!(store.chunk_count(Some("d-alpha")).unwrap(), 0);
    assert!(store.source("d-alpha").unwrap().is_none());
    assert!(store.doc_state("d-alpha", "default").unwrap().is_none());
    // Nothing else was touched.
    assert_eq!(store.chunk_count(None).unwrap(), 2);
    assert!(!store.delete_source("d-alpha").unwrap());
    assert!(!store.delete_source("never-indexed").unwrap());
}

#[test]
fn chunk_rows_cannot_reference_a_missing_document() {
    let store = Store::open_in_memory().unwrap();
    let err = store
        .insert_chunks(&[chunk("ghost", 0, "boo", &[1.0])])
        .unwrap_err();
    assert!(
        matches!(err, Error::Store(StoreError::Sqlite(_))),
        "expected a foreign-key failure, got {err:?}"
    );
    assert_eq!(store.chunk_count(None).unwrap(), 0);
}

#[test]
fn fts_triggers_fire_on_insert_update_and_delete() {
    let store = Store::open_in_memory().unwrap();

    // Insert.
    store
        .insert_source(&source("d1", "the quick brown fox jumps"), "h1")
        .unwrap();
    store
        .insert_source(&source("d2", "meeting notes on quarterly budgets"), "h2")
        .unwrap();
    assert_eq!(store.fts_search("fox", 10).unwrap(), ["d1"]);
    assert_eq!(store.fts_search("quarterly", 10).unwrap(), ["d2"]);

    // Update: the old text must stop matching and the new text must match exactly once.
    store
        .insert_source(&source("d1", "a slow green turtle rests"), "h1b")
        .unwrap();
    assert_eq!(store.fts_search("fox", 10).unwrap(), Vec::<String>::new());
    assert_eq!(store.fts_search("turtle", 10).unwrap(), ["d1"]);

    // Delete.
    store.delete_source("d1").unwrap();
    assert_eq!(
        store.fts_search("turtle", 10).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(store.fts_search("quarterly", 10).unwrap(), ["d2"]);
}

#[test]
fn fts_results_are_ranked_and_capped() {
    let store = populated();
    // Both documents match. BM25 favours the shorter one, which also has the higher
    // rowid, so this order comes from `ORDER BY rank` rather than the table scan.
    assert_eq!(
        store.fts_search("alpha", 10).unwrap(),
        ["d-alpha", "d-beta"]
    );
    assert_eq!(store.fts_search("alpha", 1).unwrap(), ["d-alpha"]);
    assert!(store.fts_search("zeta", 10).unwrap().is_empty());
    // The query is plain text, never FTS5 syntax: operators and punctuation are
    // literal, and text with no searchable word yields no hits instead of an error.
    assert!(store.fts_search("(", 10).unwrap().is_empty());
    assert!(store.fts_search("   ", 10).unwrap().is_empty());
    assert!(store.fts_search("foo:bar", 10).unwrap().is_empty());
    assert!(store.fts_search("C++ NOT -x", 10).unwrap().is_empty());
    assert_eq!(store.fts_search("alpha*", 10).unwrap().len(), 2);
    assert_eq!(store.fts_search("\"alpha\" NEAR", 10).unwrap().len(), 0);
}

const SCHEMA_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../schema");
const TARGET_MARKER: &str = "-- Proposed Track B additions (not applied by refinery).\n";

fn snapshot() -> String {
    let store = Store::open_in_memory().unwrap();
    let mut objects = store.schema_ddl().unwrap();
    // SQLite needs the tables before their indexes. Keep SQL literals and comments intact.
    objects.sort_by_key(|(kind, _, _)| kind != "table");
    let mut sql = format!(
        "-- Generated by store_schema from migrations through V{:04}. See schema/README.md.\n",
        store.schema_version().unwrap()
    );
    for (_, _, ddl) in objects {
        sql.push('\n');
        sql.push_str(ddl.trim());
        sql.push_str(";\n");
    }
    sql
}

#[test]
fn sqlite_snapshot_matches_migrations() {
    let dir = std::path::Path::new(SCHEMA_DIR);
    let current = std::fs::read_to_string(dir.join("sqlite.sql")).unwrap();
    let target = std::fs::read_to_string(dir.join("sqlite.target.sql")).unwrap();
    assert!(
        current == snapshot(),
        "schema/sqlite.sql drifted from migrations. See schema/README.md to regenerate"
    );
    assert!(
        target.starts_with(&format!("{current}\n{TARGET_MARKER}")),
        "schema/sqlite.target.sql must start with the current schema"
    );
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(&current).unwrap();
}

#[test]
#[ignore = "rewrites the checked-in SQLite snapshots"]
fn regenerate_sqlite_snapshots() {
    let dir = std::path::Path::new(SCHEMA_DIR);
    let path = dir.join("sqlite.target.sql");
    let target = std::fs::read_to_string(&path).unwrap();
    let (_, additions) = target
        .split_once(TARGET_MARKER)
        .expect("missing target marker");
    let current = snapshot();
    std::fs::write(dir.join("sqlite.sql"), &current).unwrap();
    std::fs::write(path, format!("{current}\n{TARGET_MARKER}{additions}")).unwrap();
}
