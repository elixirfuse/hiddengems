//! When a document is embedded again, for the suite in `parity/main.rs`:
//!
//! - **(f) hash-skip** (invariant 7): integration level over the real about-doc. The
//!   unit-level batch/throttle accounting lives in `src/index/tests.rs`; here the skip
//!   semantics are proven end to end — unchanged content makes zero embed calls, a
//!   different `embedding_model_id` re-embeds the same bytes (the skip is keyed per
//!   `(rag_engine, embedding_model_id)`), and edited content re-embeds.
//! - **(g) cross-platform temp-dir handling**: `Config` path derivation and
//!   `Store::open` must survive spaces, unicode and deep nesting through `PathBuf`
//!   joins (no string concatenation), on all three CI OSes.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use hiddengems_core::chunk::CharChunker;
use hiddengems_core::config::{Config, DB_FILENAME};
use hiddengems_core::contract::{
    Chunk, ChunkKind, EmbedInput, EmbeddingModelId, EmbeddingProvider, SearchQuery, SourceRecord,
    SourceType, UNASSIGNED_CHUNK_ID, VectorStore,
};
use hiddengems_core::error::Result;
use hiddengems_core::index::{IndexOptions, IndexPipeline, IndexStatus, NoThrottle};
use hiddengems_core::store::Store;

use crate::common::golden;

// ---------------------------------------------------------------------------
// (f) hash-skip over the real about-doc.
// ---------------------------------------------------------------------------

/// Counts embed calls and folds each text into a deterministic 4-d unit vector.
struct CountingEmbedder {
    id: &'static str,
    calls: Mutex<Vec<usize>>,
}

impl CountingEmbedder {
    fn new(id: &'static str) -> Arc<Self> {
        Arc::new(Self {
            id,
            calls: Mutex::new(Vec::new()),
        })
    }
    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[async_trait]
impl EmbeddingProvider for CountingEmbedder {
    fn id(&self) -> EmbeddingModelId {
        self.id.to_owned()
    }
    fn dimensions(&self) -> u32 {
        4
    }
    fn max_batch(&self) -> usize {
        4
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        self.calls.lock().unwrap().push(inputs.len());
        Ok(inputs
            .iter()
            .map(|input| {
                let seed = input.text.as_deref().unwrap_or("").len().max(1) as f32;
                let mut vector = vec![seed, 1.0, -1.0, 0.5];
                let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
                for value in &mut vector {
                    *value /= norm;
                }
                vector
            })
            .collect())
    }
}

fn record(id: &str, content: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: content.into(),
        source_link: format!("/docs/{id}.txt"),
        source_type: SourceType::File,
        timestamp: 1_797_773_774_000,
        document_name: Some(id.to_owned()),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: String::new(), // populated on index
    }
}

fn parity_pipeline(store: Arc<Store>, embedder: Arc<CountingEmbedder>) -> IndexPipeline {
    IndexPipeline::new(
        store,
        embedder,
        Arc::new(CharChunker::new()),
        Box::new(NoThrottle),
        IndexOptions {
            max_tokens_per_chunk: 480,
            chunk_overlap: 5,
            ..IndexOptions::default()
        },
    )
}

#[tokio::test]
async fn the_about_doc_hash_skips_and_re_embeds_only_on_change() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = CountingEmbedder::new("mock/parity@4");
    let pipeline = parity_pipeline(Arc::clone(&store), Arc::clone(&embedder));
    let original = record("about_doc", &golden::about_doc());

    let first = pipeline.index_document(&original).await.unwrap();
    let IndexStatus::Indexed {
        chunks: first_chunks,
        embed_calls,
    } = first.status
    else {
        panic!("the first index must land, got {:?}", first.status);
    };
    assert!(first_chunks > 0);
    // Batching at max_batch=4: one embed call per batch.
    assert_eq!(embed_calls, first_chunks.div_ceil(4), "{first:?}");

    // Unchanged content: the doc_state hash matches for (engine, model) -> pure
    // skip, zero embed calls.
    let again = pipeline.index_document(&original).await.unwrap();
    assert_eq!(
        again.status,
        IndexStatus::Skipped {
            reason: hiddengems_core::index::SkipReason::ContentUnchanged
        }
    );
    assert_eq!(
        embedder.call_count(),
        embed_calls,
        "zero embed calls on the skip"
    );

    // The SAME bytes under a different embedding model id: a different embedding
    // space (invariant 1), so the hash skip does not apply and it re-embeds —
    // without the first embedder being touched again.
    let other = CountingEmbedder::new("mock/other@4");
    let other_calls = other.call_count();
    let re_embedded = parity_pipeline(Arc::clone(&store), Arc::clone(&other))
        .index_document(&original)
        .await
        .unwrap();
    assert!(
        matches!(re_embedded.status, IndexStatus::Indexed { chunks, .. } if chunks == first_chunks),
        "{re_embedded:?}"
    );
    assert!(other.call_count() > other_calls, "the other model embedded");
    assert_eq!(
        embedder.call_count(),
        embed_calls,
        "the first model stays idle"
    );

    // Edited content under the original (engine, model) re-embeds as well.
    let edited = record("about_doc", "edited body for the parity suite");
    let third = pipeline.index_document(&edited).await.unwrap();
    assert!(
        matches!(third.status, IndexStatus::Indexed { .. }),
        "{third:?}"
    );
    assert!(
        embedder.call_count() > embed_calls,
        "changed content re-embeds"
    );
}

// ---------------------------------------------------------------------------
// (g) exotic paths: config derivation + store persistence.
// ---------------------------------------------------------------------------

const MODEL: &str = "local/embeddinggemma-2-onnx@768";
const DIMS: usize = 8;

fn unit(dim: usize, hot: usize) -> Vec<f32> {
    let mut vector = vec![0.0; dim];
    vector[hot] = 1.0;
    vector
}

fn exotic_source(id: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: format!("content of {id}"),
        source_link: format!("/docs/{id}.txt"),
        source_type: SourceType::File,
        timestamp: 1_797_773_774_000,
        document_name: Some(id.to_owned()),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: MODEL.into(),
    }
}

fn exotic_chunk(document_id: &str, ordinal: u32, embedding: &[f32]) -> Chunk {
    Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: document_id.into(),
        ordinal,
        text: format!("chunk {ordinal} of {document_id}"),
        embedding: embedding.to_vec(),
        kind: ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at: None,
        embedding_model_id: MODEL.into(),
    }
}

#[test]
fn config_and_store_resolve_under_exotic_paths() {
    let base = tempfile::tempdir().unwrap();
    let exotic = base
        .path()
        .join("dir with spaces")
        .join("üñíçödé-À--rabbit")
        .join("deep")
        .join("nested")
        .join("leaf");

    let config = Config {
        data_dir: exotic.clone(),
        ..Config::default()
    };
    config.validate().unwrap();
    assert_eq!(config.db_path(), exotic.join(DB_FILENAME));
    assert_eq!(config.models_dir(), exotic.join("models"));

    // `Store::open` creates the whole private-directory chain through the exotic
    // path and persists across a close/reopen cycle.
    let db = config.db_path();
    {
        let store = Store::open(&db).unwrap();
        store
            .insert_source(&exotic_source("doc-exotic"), "hash")
            .unwrap();
        store
            .insert_chunks(&[exotic_chunk("doc-exotic", 0, &unit(DIMS, 0))])
            .unwrap();
        let hits = store.search(&SearchQuery::new(unit(DIMS, 0))).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].chunk.document_id, "doc-exotic");
    }
    let reopened = Store::open(&db).unwrap();
    assert_eq!(reopened.chunk_count(Some("doc-exotic")).unwrap(), 1);
}
