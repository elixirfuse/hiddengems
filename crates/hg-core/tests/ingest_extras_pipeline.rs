//! IDX-12 acceptance (pipeline half): a docx and an eml travel the full
//! parse -> record -> `IndexPipeline` path with a deterministic offline embedder —
//! chunks carry the extracted text, the title rides as `document_name`, and a
//! re-index of the identical payload hash-skips with zero embed calls (invariant 7).

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use common::office_fixtures;
use hiddengems_core::contract::{
    EmbedInput, EmbeddingModelId, EmbeddingProvider, SourceRecord, SourceType,
};
use hiddengems_core::error::Result;
use hiddengems_core::index::{IndexOptions, IndexPipeline, IndexStatus, NoThrottle};
use hiddengems_core::parse::ParserRegistry;
use hiddengems_core::store::Store;

const MODEL: &str = "mock/extras@2";

/// Deterministic offline embedder: one fixed direction per input; counts embed calls.
struct CountingEmbedder {
    calls: Mutex<Vec<usize>>,
}

impl CountingEmbedder {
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
impl EmbeddingProvider for CountingEmbedder {
    fn id(&self) -> EmbeddingModelId {
        MODEL.to_owned()
    }
    fn dimensions(&self) -> u32 {
        2
    }
    fn max_batch(&self) -> usize {
        8
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        self.calls.lock().unwrap().push(inputs.len());
        Ok(inputs.iter().map(|_| vec![0.6, 0.8]).collect())
    }
}

/// Mirrors the CLI's ingest flow (IDX-8): registry parse -> SourceRecord.
fn record(
    registry: &ParserRegistry,
    document_id: &str,
    bytes: &[u8],
    name: &str,
    mime: &str,
    source_type: SourceType,
) -> SourceRecord {
    let parsed = registry
        .parse(bytes, name, mime)
        .unwrap_or_else(|error| panic!("{name} failed to parse: {error}"));
    SourceRecord {
        document_id: document_id.to_owned(),
        content: parsed.text,
        source_link: format!("/docs/{document_id}"),
        source_type,
        timestamp: 1_797_773_774_000,
        document_name: parsed.title.clone().or_else(|| Some(name.to_owned())),
        image: parsed.images.first().map(|asset| asset.bytes.clone()),
        mime_type: Some(mime.to_owned()),
        user_id: String::new(),
        embedding_model_id: String::new(),
    }
}

fn pipeline(store: Arc<Store>, embedder: Arc<CountingEmbedder>) -> IndexPipeline {
    IndexPipeline::new(
        store,
        embedder,
        Arc::new(hiddengems_core::chunk::CharChunker::new()),
        Box::new(NoThrottle),
        IndexOptions {
            max_tokens_per_chunk: 32,
            chunk_overlap: 0,
            ..IndexOptions::default()
        },
    )
}

#[tokio::test]
async fn docx_and_eml_index_end_to_end_with_chunks_and_titles() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = CountingEmbedder::new();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));
    let registry = ParserRegistry::with_defaults();

    let docx = record(
        &registry,
        "budget-notes",
        &office_fixtures::docx(),
        "budget.docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        SourceType::File,
    );
    let eml = record(
        &registry,
        "thread",
        EML.as_bytes(),
        "thread.eml",
        "message/rfc822",
        SourceType::File,
    );

    for record in [&docx, &eml] {
        let result = pipeline.index_document(record).await.unwrap();
        assert!(
            matches!(&result.status, IndexStatus::Indexed { chunks, .. } if *chunks >= 1),
            "{record:?}: {result:?}"
        );
    }

    // The docx text landed in chunks; chunk seams split mid-word, so compare over
    // whitespace-squashed text (the pdf_pipeline convention).
    let chunks = store.chunks_of("budget-notes").unwrap();
    let docx_text = squash(
        &chunks
            .iter()
            .map(|chunk| chunk.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    );
    assert!(
        docx_text.contains(&squash("infrastructure spend lands in January")),
        "{docx_text}"
    );
    assert!(
        docx_text.contains(&squash("database migration is the largest single item")),
        "{docx_text}"
    );

    // The eml's headers + body landed, and the Subject became the document name.
    let mail_chunks = store.chunks_of("thread").unwrap();
    let mail_text = squash(
        &mail_chunks
            .iter()
            .map(|chunk| chunk.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    );
    assert!(
        mail_text.contains(&squash("Subject: Ingest extras review")),
        "{mail_text}"
    );
    assert!(
        mail_text.contains(&squash("zip safety and the new parsers")),
        "{mail_text}"
    );
    let source = store.source("thread").unwrap().expect("thread stored");
    assert_eq!(
        source.record.document_name.as_deref(),
        Some("Ingest extras review")
    );

    // Two documents, each embedded at least once.
    assert!(embedder.call_count() >= 2, "{}", embedder.call_count());
}

#[tokio::test]
async fn reingesting_identical_payloads_hash_skips_with_zero_embeds() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = CountingEmbedder::new();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));
    let registry = ParserRegistry::with_defaults();

    let docx_bytes = office_fixtures::docx();
    let first = record(
        &registry,
        "budget-notes",
        &docx_bytes,
        "budget.docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        SourceType::File,
    );
    pipeline.index_document(&first).await.unwrap();
    let calls_after_first = embedder.call_count();

    // Same content: the pipeline's doc_state hash-skip fires (no embed calls).
    let second = record(
        &registry,
        "budget-notes",
        &docx_bytes,
        "budget.docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        SourceType::File,
    );
    let result = pipeline.index_document(&second).await.unwrap();
    assert!(
        matches!(&result.status, IndexStatus::Skipped { .. }),
        "expected a hash skip: {result:?}"
    );
    assert_eq!(embedder.call_count(), calls_after_first);

    // Changed bytes (a new paragraph) re-index under the same document id.
    let edited = record(
        &registry,
        "budget-notes",
        &office_fixtures::docx_from(
            &[
                "The infrastructure spend lands in January",
                "The database migration is the largest single item",
                "The revised timeline lands after the freeze",
            ],
            Some("Budget Notes"),
        ),
        "budget.docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        SourceType::File,
    );
    let result = pipeline.index_document(&edited).await.unwrap();
    assert!(
        matches!(&result.status, IndexStatus::Indexed { .. }),
        "edited payload must re-index: {result:?}"
    );
    assert!(embedder.call_count() > calls_after_first);
}

/// All whitespace removed (chunk-seam-safe comparisons).
fn squash(text: &str) -> String {
    text.chars().filter(|char| !char.is_whitespace()).collect()
}

const EML: &str = "Subject: Ingest extras review\r\nFrom: ada@example.com\r\n\
     To: grace@example.com\r\nDate: Fri, 18 Dec 2026 10:00:00 +0000\r\n\
     Content-Type: text/plain; charset=utf-8\r\n\r\n\
     The review covers zip safety and the new parsers.\r\n";
