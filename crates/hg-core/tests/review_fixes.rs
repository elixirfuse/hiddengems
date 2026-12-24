//! Regression tests for hg-core review fixes.

use std::sync::Arc;

use async_trait::async_trait;
use hiddengems_core::chunk::CharChunker;
use hiddengems_core::config::{self, Config};
use hiddengems_core::contract::{
    Chunk, ChunkKind, Chunker, EmbedInput, EmbeddingModelId, EmbeddingProvider, SourceRecord,
    SourceType, UNASSIGNED_CHUNK_ID,
};
use hiddengems_core::error::{Error, ProviderError, Result};
use hiddengems_core::index::{IndexOptions, IndexPipeline, NoThrottle};
use hiddengems_core::store::{DocState, EventRow, FileStamp, Passage, StampOutcome, Store};

struct FailingEmbedder {
    unreachable: &'static str,
}

#[async_trait]
impl EmbeddingProvider for FailingEmbedder {
    fn id(&self) -> EmbeddingModelId {
        "external/test@4+norm".into()
    }
    fn dimensions(&self) -> u32 {
        4
    }
    fn max_batch(&self) -> usize {
        8
    }
    async fn embed(&self, _inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        let mut err = ProviderError::new("external", "connect failed").retryable();
        err.unreachable = Some(self.unreachable.into());
        Err(Error::Provider(err))
    }
}

fn text_source(id: &str, text: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: text.into(),
        source_link: format!("/tmp/{id}.txt"),
        source_type: SourceType::Text,
        timestamp: 1,
        document_name: Some(id.into()),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: "local_user".into(),
        embedding_model_id: "m1@2".into(),
    }
}

fn chunk(doc_id: &str, ordinal: u32, text: &str, model: &str, vec: Vec<f32>) -> Chunk {
    Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: doc_id.into(),
        ordinal,
        text: text.into(),
        embedding: vec,
        kind: ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at: None,
        embedding_model_id: model.into(),
    }
}

#[tokio::test]
async fn index_pipeline_preserves_unreachable_provider_error() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = Arc::new(FailingEmbedder {
        unreachable: "127.0.0.1:1234",
    });
    let pipeline = IndexPipeline::new(
        store,
        embedder,
        Arc::new(CharChunker::new()),
        Box::new(NoThrottle),
        IndexOptions::default(),
    );
    let result = pipeline
        .try_index_document(&text_source("d1", "hello world"), None)
        .await;
    match result.unwrap_err() {
        Error::Provider(provider) => {
            assert_eq!(provider.unreachable.as_deref(), Some("127.0.0.1:1234"));
            assert!(provider.retryable);
            assert!(provider.message.starts_with("batch 0: "));
        }
        other => panic!("expected Provider error, got {other:?}"),
    }
}

#[test]
fn replace_vectors_rejects_duplicates_empty_model_and_clears_map() {
    let store = Store::open_in_memory().unwrap();
    let src = text_source("d1", "one two");
    let state = DocState {
        document_id: "d1".into(),
        rag_engine: "default".into(),
        content_hash: "h1".into(),
        embedding_model_id: "m1@2".into(),
        format_version: 1,
        max_tokens_per_chunk: 480,
        chunk_overlap: 5,
        chunker: None,
    };
    store
        .replace_document_with_uri(
            &src,
            "h1",
            &[
                chunk("d1", 0, "one", "m1@2", vec![1.0, 0.0]),
                chunk("d1", 1, "two", "m1@2", vec![0.0, 1.0]),
            ],
            &state,
            None,
        )
        .unwrap();
    let passages = store.passages_to_reembed("m2@2").unwrap();
    assert_eq!(passages.len(), 2);

    // Duplicate chunk_id must be rejected instead of leaving mixed models.
    let dup = vec![passages[0].clone(), passages[0].clone()];
    assert!(
        store
            .replace_vectors("m2@2", &dup, &[vec![0.0, 1.0], vec![1.0, 0.0]])
            .is_err()
    );
    assert!(
        store
            .replace_vectors(" ", &passages, &[vec![1.0, 0.0], vec![0.0, 1.0]])
            .is_err()
    );

    // Valid swap clears stale map metadata.
    store
        .kv_set("map/embedding_model_id", &serde_json::json!("m1@2"))
        .unwrap();
    store
        .replace_vectors("m2@2", &passages, &[vec![0.0, 1.0], vec![1.0, 0.0]])
        .unwrap();
    assert_eq!(store.kv_get("map/embedding_model_id").unwrap(), None);
    assert!(store.passages_to_reembed("m2@2").unwrap().is_empty());

    // Empty store with empty passages must not wipe doc_state / sources with empty model_id.
    let empty = Store::open_in_memory().unwrap();
    assert!(empty.replace_vectors("", &[], &[]).is_err());
    let _: Vec<Passage> = empty.passages_to_reembed("m2@2").unwrap();
}

#[test]
fn switching_the_model_keeps_pictures_and_has_only_their_files_read_again() {
    let store = Store::open_in_memory().unwrap();
    for (id, kind) in [
        ("photo", ChunkKind::Image { vision_tokens: 280 }),
        ("note", ChunkKind::Text),
    ] {
        let mut row = chunk(id, 0, id, "m1@2", vec![1.0, 0.0]);
        row.kind = kind;
        row.metadata = serde_json::json!({"vision_embedded": true, "page": 3});
        let state = DocState {
            document_id: id.into(),
            rag_engine: "default".into(),
            content_hash: "h1".into(),
            embedding_model_id: "m1@2".into(),
            format_version: 1,
            max_tokens_per_chunk: 480,
            chunk_overlap: 5,
            chunker: None,
        };
        store
            .replace_document_with_uri(&text_source(id, id), "h1", &[row], &state, Some((id, "h1")))
            .unwrap();
        let stamp = FileStamp {
            size_bytes: 1,
            modified_ns: 1,
            reader: "r".into(),
            outcome: StampOutcome::Indexed,
        };
        store.put_file_stamp(id, &stamp).unwrap();
    }

    let passages = store.passages_to_reembed("m2@2").unwrap();
    let vectors = [vec![0.0, 1.0], vec![0.0, 1.0]];
    store.replace_vectors("m2@2", &passages, &vectors).unwrap();

    let photo = &store.chunks_of("photo").unwrap()[0];
    assert_eq!(
        photo.kind,
        ChunkKind::Text,
        "its vector is that of its name"
    );
    assert_eq!(
        photo.metadata,
        serde_json::json!({"vision_embedded": false, "page": 3})
    );
    for (id, unchanged) in [("photo", false), ("note", true)] {
        let seen = store.file_location(id).unwrap().unwrap().content_hash == "h1";
        let state = store
            .doc_state(id, "default")
            .unwrap()
            .unwrap()
            .content_hash
            == "h1";
        let stamped = store.file_stamp(id).unwrap().is_some();
        assert_eq!([seen, state, stamped], [unchanged; 3], "{id}");
    }
}

#[test]
fn rename_event_is_atomic_and_updates_transcript_name() {
    let store = Store::open_in_memory().unwrap();
    let event = EventRow {
        event_id: "e1".into(),
        name: "Old".into(),
        started_at: 100,
        ended_at: Some(200),
        attendees: vec![],
    };
    store.upsert_event(&event).unwrap();
    let mut transcript = text_source("t1", "hello");
    transcript.source_type = SourceType::Transcript;
    store.insert_source(&transcript, "h").unwrap();
    store.link_event_document("e1", "t1").unwrap();

    assert!(store.rename_event("e1", "New").unwrap());
    let updated = store.event("e1").unwrap().unwrap();
    assert_eq!(updated.name, "New");
    assert_eq!(updated.ended_at, Some(200));
    assert_eq!(store.document_name("t1").unwrap().as_deref(), Some("New"));
    assert!(!store.rename_event("missing", "X").unwrap());
}

#[test]
fn char_chunker_drops_whitespace_only_chunks() {
    let chunker = CharChunker::new();
    assert!(chunker.chunk("   \n\t  ", 4, 0).is_empty());
}

#[test]
fn config_to_toml_omits_generation_provider_when_using_chain() {
    let dir = tempfile::tempdir().unwrap();
    let empty_cwd = tempfile::tempdir().unwrap();
    let path = dir.path().join("hiddengems.toml");
    std::fs::write(
        &path,
        "[providers.chain]\ngeneration = [\"openai\", \"gemini\"]\n",
    )
    .unwrap();
    let loaded = Config::load_from(&config::ConfigSources {
        cwd: empty_cwd.path(),
        project_file: None,
        user_file: Some(&path),
        env: &|_| None,
    })
    .unwrap();
    assert!(loaded.use_generation_chain);
    let dumped = loaded.to_toml().unwrap();
    assert!(!dumped.contains("generation_provider ="), "{dumped}");
    let reloaded_path = dir.path().join("reloaded.toml");
    std::fs::write(&reloaded_path, &dumped).unwrap();
    let reloaded = Config::load_from(&config::ConfigSources {
        cwd: empty_cwd.path(),
        project_file: None,
        user_file: Some(&reloaded_path),
        env: &|_| None,
    })
    .unwrap();
    assert!(reloaded.use_generation_chain);
}

#[test]
fn map_documents_rejects_mismatched_dims_with_same_model_id() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("hiddengems.db");
    let store = Store::open(&db).unwrap();
    let src = text_source("d1", "one two");
    let state = DocState {
        document_id: "d1".into(),
        rag_engine: "default".into(),
        content_hash: "h1".into(),
        embedding_model_id: "m1@2".into(),
        format_version: 1,
        max_tokens_per_chunk: 480,
        chunk_overlap: 5,
        chunker: None,
    };
    store
        .replace_document_with_uri(
            &src,
            "h1",
            &[chunk("d1", 0, "one", "m1@2", vec![1.0, 0.0])],
            &state,
            None,
        )
        .unwrap();
    let raw = rusqlite::Connection::open(&db).unwrap();
    let three_dims: Vec<u8> = [0.0f32, 1.0, 0.0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    raw.execute(
        "INSERT INTO chunks (document_id, ordinal, text, embedding, kind, metadata, embedding_model_id)
         VALUES ('d1', 1, 'two', ?1, 'text', '{}', 'm1@2')",
        [three_dims],
    )
    .unwrap();
    assert!(matches!(
        store.map_documents(1),
        Err(Error::DimMismatch {
            expected: 2,
            got: 3,
            ..
        })
    ));
}

#[test]
fn citation_resolver_ignores_blank_document_name() {
    let store = Store::open_in_memory().unwrap();
    let mut record = text_source("blank-name", "hello");
    record.document_name = Some("   ".into());
    store.insert_source(&record, "h-blank").unwrap();

    let resolver = hiddengems_core::rag::context::CitationResolver::new(&store);
    let resolved = resolver
        .resolve("See [doc: blank-name].", &["blank-name".to_owned()])
        .unwrap();
    assert_eq!(resolved.text, "See [doc: blank-name].");
    assert_eq!(
        resolved.citations,
        vec![hiddengems_core::rag::context::ResolvedCitation {
            document_id: "blank-name".into(),
            document_name: None,
        }]
    );
}
