//! Pipeline tests (IDX-7): hash-skip, re-embed on edit, cascade deletes, batch/throttle
//! accounting and per-document failure isolation. Everything runs against the
//! deterministic `MockEmbedder` and the `FixedChunker` below — no network, no ONNX.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::contract::{EmbedInput, EmbeddingModelId, EmbeddingProvider, SourceRecord};
use crate::error::Result;
use crate::index::{
    CooldownPolicy, DEFAULT_RAG_ENGINE, IndexOptions, IndexPipeline, IndexStatus, NoThrottle,
};
use crate::index::{SkipReason, hex_digest};
use crate::store::Store;

/// Deterministic offline embedder: 4-d vector keyed by the text, unit-normalized,
/// counting every embed call and batching at 2.
struct MockEmbedder {
    calls: Mutex<Vec<usize>>,
}

impl MockEmbedder {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
        })
    }
    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[async_trait]
impl EmbeddingProvider for MockEmbedder {
    fn id(&self) -> EmbeddingModelId {
        "mock/hash@4".to_owned()
    }
    fn dimensions(&self) -> u32 {
        4
    }
    fn max_batch(&self) -> usize {
        2
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        let batch = inputs.len();
        self.calls.lock().unwrap().push(batch);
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

/// Splits into fixed-size character pieces so the tests control the chunk count.
struct FixedChunker;

impl crate::contract::Chunker for FixedChunker {
    fn unit(&self) -> &'static str {
        "fixed"
    }

    fn chunk(&self, text: &str, max_tokens: usize, _overlap: usize) -> Vec<String> {
        let piece = max_tokens.max(1);
        text.chars()
            .collect::<Vec<_>>()
            .chunks(piece)
            .map(|piece| piece.iter().collect())
            .collect()
    }
}

fn record(id: &str, content: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: content.into(),
        source_link: format!("/docs/{id}.txt"),
        source_type: crate::contract::SourceType::File,
        timestamp: 1_797_773_774_000,
        document_name: Some(id.to_owned()),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: String::new(), // populated on index
    }
}

fn pipeline(store: Arc<Store>, embedder: Arc<MockEmbedder>) -> IndexPipeline {
    IndexPipeline::new(
        store,
        embedder,
        Arc::new(FixedChunker),
        Box::new(NoThrottle),
        IndexOptions {
            max_tokens_per_chunk: 4,
            chunk_overlap: 0,
            ..IndexOptions::default()
        },
    )
}

#[tokio::test]
async fn re_indexing_unchanged_content_makes_zero_embed_calls() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::new();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));
    let record = record("doc-1", "alpha beta gamma delta epsilon");

    let first = pipeline.index_document(&record).await.unwrap();
    // 30 chars / 4 per chunk = 8 chunks; max_batch 2 -> 4 embed calls.
    assert_eq!(
        first.status,
        IndexStatus::Indexed {
            chunks: 8,
            embed_calls: 4
        },
        "{first:?}"
    );
    assert_eq!(embedder.call_count(), 4);

    // Second run: the hash and model match, so nothing is embedded again.
    let second = pipeline.index_document(&record).await.unwrap();
    assert_eq!(
        second.status,
        IndexStatus::Skipped {
            reason: SkipReason::ContentUnchanged
        }
    );
    assert_eq!(embedder.call_count(), 4, "zero embed calls on the skip");
    assert_eq!(store.chunk_count(Some("doc-1")).unwrap(), 8);
}

#[tokio::test]
async fn editing_content_re_embeds_and_replaces_the_chunks() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::new();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));

    pipeline
        .index_document(&record("doc-1", "first version of the text"))
        .await
        .unwrap();
    let edited = record("doc-1", "second version, edited body");
    let result = pipeline.index_document(&edited).await.unwrap();
    assert!(
        matches!(result.status, IndexStatus::Indexed { chunks: 7, .. }),
        "{result:?}"
    );
    assert_eq!(
        embedder.call_count(),
        8,
        "4 batches for the old + 4 for the new"
    );

    // The chunks tile exactly the edited content: nothing of the old body remains.
    let chunks = store.chunks_of("doc-1").unwrap();
    let concatenated: String = chunks.iter().map(|chunk| chunk.text.as_str()).collect();
    assert_eq!(concatenated, "second version, edited body");
    assert!(!chunks.iter().any(|chunk| chunk.text.contains("firs")));
    // doc_state carries the per-document params (invariant 6) and the new hash.
    let state = store
        .doc_state("doc-1", DEFAULT_RAG_ENGINE)
        .unwrap()
        .unwrap();
    assert_eq!(state.max_tokens_per_chunk, 4);
    assert_eq!(state.chunk_overlap, 0);
    assert_eq!(state.embedding_model_id, "mock/hash@4");
}

#[tokio::test]
async fn deleting_the_source_cascades_the_chunks() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::new();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));
    pipeline
        .index_document(&record("doc-1", "to be deleted"))
        .await
        .unwrap();
    assert_eq!(store.chunk_count(Some("doc-1")).unwrap(), 4);

    assert!(store.delete_source("doc-1").unwrap());
    assert_eq!(store.chunk_count(Some("doc-1")).unwrap(), 0);
    assert!(
        store
            .doc_state("doc-1", DEFAULT_RAG_ENGINE)
            .unwrap()
            .is_none()
    );

    // Re-ingesting after the delete is a full index (the stale skip state is gone).
    let result = pipeline
        .index_document(&record("doc-1", "to be deleted"))
        .await
        .unwrap();
    assert!(
        matches!(result.status, IndexStatus::Indexed { .. }),
        "{result:?}"
    );
}

#[tokio::test]
async fn batches_honor_max_batch_and_count_embed_calls() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::new(); // max_batch = 2
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));
    // 10 chars / 4 per chunk = 3 chunks -> 2 batches (2 + 1).
    let record = record("doc-batches", "0123456789");
    let result = pipeline.index_document(&record).await.unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Indexed {
            chunks: 3,
            embed_calls: 2
        },
        "{result:?}"
    );
    let batches = embedder.calls.lock().unwrap().clone();
    assert_eq!(batches, [2, 1]);
}

#[tokio::test]
async fn an_empty_document_records_a_skip_without_embed_calls() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::new();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));
    let result = pipeline
        .index_document(&record("doc-empty", ""))
        .await
        .unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Skipped {
            reason: SkipReason::NoText
        }
    );
    assert_eq!(embedder.call_count(), 0);
    assert_eq!(store.chunk_count(Some("doc-empty")).unwrap(), 0);
    // The recorded state makes re-ingest take the cheaper hash-skip path.
    let again = pipeline
        .index_document(&record("doc-empty", ""))
        .await
        .unwrap();
    assert_eq!(
        again.status,
        IndexStatus::Skipped {
            reason: SkipReason::ContentUnchanged
        }
    );
}

/// A provider that always fails: the pipeline must not corrupt the store.
struct BrokenEmbedder;

#[async_trait]
impl EmbeddingProvider for BrokenEmbedder {
    fn id(&self) -> EmbeddingModelId {
        // The index's own model: a different one is refused before the provider is asked.
        "mock/hash@4".to_owned()
    }
    fn dimensions(&self) -> u32 {
        4
    }
    fn max_batch(&self) -> usize {
        8
    }
    async fn embed(&self, _inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        Err(crate::error::Error::Provider(
            crate::error::ProviderError::new("mock", "offline").retryable(),
        ))
    }
}

#[tokio::test]
async fn failures_are_per_document_and_leave_the_store_intact() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let good = MockEmbedder::new();
    // Index doc-1 successfully first.
    pipeline(Arc::clone(&store), Arc::clone(&good))
        .index_document(&record("doc-1", "good content"))
        .await
        .unwrap();

    // A run whose provider fails: both documents fail individually, the run itself
    // continues, and the previously indexed state stays intact.
    let chunker = Arc::new(FixedChunker);
    let broken_pipeline = IndexPipeline::new(
        Arc::clone(&store),
        Arc::new(BrokenEmbedder),
        chunker,
        Box::new(NoThrottle),
        IndexOptions::default(),
    );
    let report = broken_pipeline
        .index_documents(&[
            record("doc-1", "changed content"),
            record("doc-2", "anything"),
        ])
        .await;
    let (indexed, _skipped, failed) = report.counts();
    assert_eq!(report.results.len(), 2);
    assert_eq!(indexed, 0, "{report:?}");
    assert_eq!(failed, 2);
    for result in &report.results {
        assert!(
            matches!(&result.status, IndexStatus::Failed { message } if message.contains("offline")),
            "{report:?}"
        );
    }
    // The good run's 3 chunks ("good content" / 4) survive untouched.
    assert_eq!(store.chunk_count(Some("doc-1")).unwrap(), 3);
    assert_eq!(
        store.chunk_count(Some("doc-2")).unwrap(),
        0,
        "failed doc wrote nothing"
    );
}

#[tokio::test]
async fn changing_chunk_params_or_model_re_embeds() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::new();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));
    let record = record("doc-1", "same bytes same bytes");

    pipeline.index_document(&record).await.unwrap();
    assert_eq!(embedder.call_count(), 3, "6 chunks / max_batch 2");

    // Same bytes but different chunk params: not the same index state -> re-embed.
    let other_params = IndexPipeline::new(
        Arc::clone(&store),
        Arc::clone(&embedder) as Arc<dyn EmbeddingProvider>,
        Arc::new(FixedChunker),
        Box::new(NoThrottle),
        IndexOptions {
            max_tokens_per_chunk: 5,
            chunk_overlap: 0,
            ..IndexOptions::default()
        },
    );
    let result = other_params.index_document(&record).await.unwrap();
    assert!(
        matches!(
            result.status,
            IndexStatus::Indexed {
                chunks: 5,
                embed_calls: 3
            }
        ),
        "{result:?}"
    );
    assert_eq!(embedder.call_count(), 6);
}

#[test]
fn hex_digest_is_stable_sha256_hex() {
    // Well-known vector: sha256("") .
    assert_eq!(
        hex_digest(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(hex_digest(b"abc").len(), 64);
}

mod cooldown;
mod embedding_space;
