//! Concurrency follow-up: the `file_locations` mapping commits with the document it
//! names. Two connections replaying two versions of one URI in both commit orders must
//! leave the URI pointing at whichever version committed LAST, together with that
//! version's source row, chunks and `doc_state` — and a failed replace must roll the
//! mapping back with everything else.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;

use hiddengems_core::contract::{
    Chunk, EmbedInput, EmbeddingModelId, EmbeddingProvider, SourceRecord,
};
use hiddengems_core::error::{Error, ProviderError, Result};
use hiddengems_core::index::{
    DocumentResult, IndexOptions, IndexPipeline, IndexStatus, NoThrottle,
};
use hiddengems_core::store::{DocState, Store};

const MODEL: &str = "mock/hash@4";
const URI: &str = "file:///docs/x.txt";

fn record(content: &str) -> SourceRecord {
    SourceRecord {
        document_id: "doc-x".into(),
        content: content.into(),
        source_link: URI.into(),
        source_type: hiddengems_core::contract::SourceType::File,
        timestamp: 1_797_773_774_000,
        document_name: Some("x.txt".into()),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: String::new(),
    }
}

fn state(hash: &str) -> DocState {
    DocState {
        document_id: "doc-x".into(),
        rag_engine: "default".into(),
        content_hash: hash.into(),
        embedding_model_id: MODEL.into(),
        format_version: 1,
        max_tokens_per_chunk: 480,
        chunk_overlap: 5,
        chunker: None,
    }
}

fn chunk(embedding_model_id: &str) -> Chunk {
    chunk_for("doc-x", embedding_model_id)
}

fn chunk_for(document_id: &str, embedding_model_id: &str) -> Chunk {
    Chunk {
        chunk_id: hiddengems_core::contract::UNASSIGNED_CHUNK_ID,
        document_id: document_id.into(),
        ordinal: 0,
        text: "page text".into(),
        embedding: vec![0.1, 0.2, 0.3, 0.4],
        kind: hiddengems_core::contract::ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at: None,
        embedding_model_id: embedding_model_id.into(),
    }
}

/// Deterministic offline embedder (unit vector keyed by the text), like the pipeline
/// tests' mock.
struct OkEmbedder;

#[async_trait]
impl EmbeddingProvider for OkEmbedder {
    fn id(&self) -> EmbeddingModelId {
        MODEL.to_owned()
    }
    fn dimensions(&self) -> u32 {
        4
    }
    fn max_batch(&self) -> usize {
        8
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        Ok(inputs.iter().map(|_| vec![0.5, 0.5, -0.5, -0.5]).collect())
    }
}

/// An embedder that always fails: the pipeline reports `Failed` and — because the
/// store write is the pipeline's last step — the previous URI mapping is untouched,
/// which is exactly what the CLI's retry semantics rely on.
struct FailingEmbedder;

#[async_trait]
impl EmbeddingProvider for FailingEmbedder {
    fn id(&self) -> EmbeddingModelId {
        "mock/failing@4".to_owned()
    }
    fn dimensions(&self) -> u32 {
        4
    }
    fn max_batch(&self) -> usize {
        8
    }
    async fn embed(&self, _: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        Err(Error::Provider(ProviderError::new(
            "mock/failing",
            "offline",
        )))
    }
}

struct IdentityChunker;

impl hiddengems_core::contract::Chunker for IdentityChunker {
    fn unit(&self) -> &'static str {
        "test"
    }

    fn chunk(&self, text: &str, _: usize, _: usize) -> Vec<String> {
        vec![text.to_owned()]
    }
}

fn pipeline(store: &Arc<Store>, embedder: Arc<dyn EmbeddingProvider>) -> IndexPipeline {
    IndexPipeline::new(
        Arc::clone(store),
        embedder,
        Arc::new(IdentityChunker),
        Box::new(NoThrottle),
        IndexOptions::default(),
    )
}

/// Two connections, two versions, both commit orders (the review's reversed-completion
/// replay): the final mapping always names the last committer's version, atomically.
#[test]
fn the_uri_mapping_follows_the_last_committed_version_in_both_orders() {
    let dir = tempfile::tempdir().unwrap();
    let path: PathBuf = dir.path().join("index.db");
    let a = Store::open(&path).unwrap();
    let b = Store::open(&path).unwrap();

    // Version A commits, then B: the URI ends at B, with B's document state.
    a.replace_document_with_uri(
        &record("version one"),
        "hash-a",
        &[chunk(MODEL)],
        &state("hash-a"),
        Some((URI, "uri-hash-a")),
    )
    .unwrap();
    let seen = a
        .file_location(URI)
        .unwrap()
        .expect("the mapping is written");
    assert_eq!(
        (seen.document_id, seen.content_hash),
        ("doc-x".to_owned(), "uri-hash-a".to_owned())
    );
    b.replace_document_with_uri(
        &record("version two"),
        "hash-b",
        &[chunk(MODEL)],
        &state("hash-b"),
        Some((URI, "uri-hash-b")),
    )
    .unwrap();
    let seen = b.file_location(URI).unwrap().expect("the mapping survives");
    assert_eq!(
        (seen.document_id, seen.content_hash),
        ("doc-x".to_owned(), "uri-hash-b".to_owned())
    );
    assert_eq!(
        b.source("doc-x").unwrap().unwrap().record.content,
        "version two"
    );
    assert_eq!(
        b.doc_state("doc-x", "default")
            .unwrap()
            .unwrap()
            .content_hash,
        "hash-b"
    );

    // Fresh database, reversed completion: B first, then A — the URI ends at A and
    // never points at B's state through A's hash.
    let dir2 = tempfile::tempdir().unwrap();
    let path2 = dir2.path().join("index.db");
    let a = Store::open(&path2).unwrap();
    let b = Store::open(&path2).unwrap();
    b.replace_document_with_uri(
        &record("version two"),
        "hash-b",
        &[chunk(MODEL)],
        &state("hash-b"),
        Some((URI, "uri-hash-b")),
    )
    .unwrap();
    a.replace_document_with_uri(
        &record("version one"),
        "hash-a",
        &[chunk(MODEL)],
        &state("hash-a"),
        Some((URI, "uri-hash-a")),
    )
    .unwrap();
    let seen = a.file_location(URI).unwrap().expect("the mapping survives");
    assert_eq!(
        (seen.document_id, seen.content_hash),
        ("doc-x".to_owned(), "uri-hash-a".to_owned())
    );
    assert_eq!(
        a.source("doc-x").unwrap().unwrap().record.content,
        "version one"
    );
}

/// A replace that fails inside the transaction (invariant-1 mismatch here) rolls the
/// URI mapping back with the document: the stale pair is never half-updated.
#[test]
fn a_failed_replace_rolls_the_uri_mapping_back_with_the_document() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("index.db")).unwrap();
    store
        .replace_document_with_uri(
            &record("version one"),
            "hash-a",
            &[chunk(MODEL)],
            &state("hash-a"),
            Some((URI, "uri-hash-a")),
        )
        .unwrap();
    // A second document in the index, so the mismatch below is not vacuous
    // (delete-then-insert removes doc-x's own rows before the space check runs).
    let mut other_document = record("other body");
    other_document.document_id = "doc-y".into();
    store
        .replace_document(
            &other_document,
            "hash-y",
            &[chunk_for("doc-y", MODEL)],
            &DocState {
                document_id: "doc-y".into(),
                ..state("hash-y")
            },
        )
        .unwrap();

    // Version B carries a different embedding space (state and chunks agree with each
    // other, so the argument checks pass and the mismatch is hit inside the
    // transaction, where the URI upsert would already have run).
    let other_space = DocState {
        embedding_model_id: "other/model@4".into(),
        ..state("hash-b")
    };
    let error = store
        .replace_document_with_uri(
            &record("version two"),
            "hash-b",
            &[chunk("other/model@4")],
            &other_space,
            Some((URI, "uri-hash-b")),
        )
        .unwrap_err();
    assert!(matches!(error, Error::DimMismatch { .. }), "{error}");

    let seen = store.file_location(URI).unwrap().expect("mapping intact");
    assert_eq!(seen.content_hash, "uri-hash-a", "the mapping stays at A");
    assert_eq!(
        store.source("doc-x").unwrap().unwrap().record.content,
        "version one"
    );
    assert_eq!(
        store
            .doc_state("doc-x", "default")
            .unwrap()
            .unwrap()
            .content_hash,
        "hash-a"
    );
}

/// The pipeline-level contract the CLI leans on: a run that ends in `Failed` (the
/// embedder here) commits nothing, so the URI mapping from the previous good version
/// survives untouched — and a successful run with the token writes document AND
/// mapping in one transaction.
#[tokio::test]
async fn a_failed_pipeline_run_leaves_the_uri_mapping_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path().join("index.db")).unwrap());
    let good = pipeline(&store, Arc::new(OkEmbedder));
    let first: DocumentResult = good
        .index_document_with_uri(&record("version one"), Some((URI, "uri-hash-a")))
        .await
        .unwrap();
    assert!(
        matches!(first.status, IndexStatus::Indexed { .. }),
        "{first:?}"
    );
    drop(good);

    let failing = pipeline(&store, Arc::new(FailingEmbedder));
    let failed: DocumentResult = failing
        .index_document_with_uri(&record("version two"), Some((URI, "uri-hash-b")))
        .await
        .unwrap();
    assert!(
        matches!(&failed.status, IndexStatus::Failed { .. }),
        "{failed:?}"
    );
    let seen = store.file_location(URI).unwrap().expect("mapping intact");
    assert_eq!(seen.content_hash, "uri-hash-a");
    assert_eq!(
        store.source("doc-x").unwrap().unwrap().record.content,
        "version one"
    );

    // And a successful re-ingest of version two atomically moves both together, so a
    // later skip check on `uri-hash-b` matches what is actually indexed.
    let good = pipeline(&store, Arc::new(OkEmbedder));
    let second = good
        .index_document_with_uri(&record("version two"), Some((URI, "uri-hash-b")))
        .await
        .unwrap();
    assert!(
        matches!(second.status, IndexStatus::Indexed { .. }),
        "{second:?}"
    );
    let seen = store.file_location(URI).unwrap().unwrap();
    assert_eq!(
        (seen.document_id, seen.content_hash),
        ("doc-x".to_owned(), "uri-hash-b".to_owned())
    );
    assert_eq!(
        store.source("doc-x").unwrap().unwrap().record.content,
        "version two"
    );
}

/// RV-20: text pushed under the same id (gRPC, a program) is not the file's text any more.
/// A mapping that outlived it would make the next ingest call the file unchanged.
#[test]
fn a_replace_without_a_file_forgets_the_file() {
    let store = Store::open_in_memory().unwrap();
    store
        .replace_document_with_uri(
            &record("from the file"),
            "hash-a",
            &[chunk(MODEL)],
            &state("hash-a"),
            Some((URI, "uri-hash-a")),
        )
        .unwrap();
    store
        .replace_document(
            &record("pushed"),
            "hash-b",
            &[chunk(MODEL)],
            &state("hash-b"),
        )
        .unwrap();
    assert_eq!(store.file_location(URI).unwrap(), None);
}
