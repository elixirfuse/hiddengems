//! IDX-10 acceptance (pipeline half): a text PDF's chunks contain the page text in
//! order through the normal chunker, re-ingest hash-skips (the PDF bytes are part of
//! the hash), a payload with identical extracted text but different bytes re-indexes,
//! and a scanned PDF routes to the IDX-11 extension point (the visual-page skip
//! marker) instead of the text path. Offline and deterministic: the counting embedder
//! below hands out one fixed direction, assertions look at chunk texts.

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use common::{mark_encrypted, text_pdf, text_pdf_with_banner};
use hiddengems_core::contract::{
    EmbedInput, EmbeddingModelId, EmbeddingProvider, Parser, SourceRecord, SourceType,
};
use hiddengems_core::error::Result;
use hiddengems_core::index::{IndexOptions, IndexPipeline, IndexStatus, NoThrottle};
use hiddengems_core::parse::{PdfParser, visual_pages};
use hiddengems_core::store::Store;

const PAGE_ONE: &str = "Alpha page carries the budget review narrative in full detail here";
const PAGE_TWO: &str = "Beta page covers the staffing plan and the contractor renewals now";
const PAGE_THREE: &str = "Gamma page closes the report with the deployment schedule for it";
const PAGES: [&str; 3] = [PAGE_ONE, PAGE_TWO, PAGE_THREE];

/// Deterministic offline embedder: one shared direction for every input; counts calls.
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
        "mock/pdf@2".to_owned()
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

/// Mirrors the CLI's `to_record` (IDX-8): parse output -> `SourceRecord` for a PDF.
fn pdf_record(document_id: &str, pdf: &[u8], name: &str) -> SourceRecord {
    let parsed = PdfParser.parse(pdf, name).unwrap();
    SourceRecord {
        document_id: document_id.to_owned(),
        content: parsed.text,
        source_link: format!("/docs/{document_id}"),
        source_type: SourceType::Pdf,
        timestamp: 1_797_773_774_000,
        document_name: Some(name.to_owned()),
        image: parsed.images.first().map(|asset| asset.bytes.clone()),
        mime_type: Some("application/pdf".to_owned()),
        user_id: String::new(),
        embedding_model_id: String::new(),
    }
}

/// The text with all whitespace removed (chunk-seam-safe comparisons).
fn squash(text: &str) -> String {
    text.chars().filter(|char| !char.is_whitespace()).collect()
}

fn pipeline(store: Arc<Store>, embedder: Arc<CountingEmbedder>) -> IndexPipeline {
    IndexPipeline::new(
        store,
        embedder,
        Arc::new(hiddengems_core::chunk::CharChunker::new()),
        Box::new(NoThrottle),
        IndexOptions {
            // A small window so the three pages produce several chunks; page seams
            // must still show up in order.
            max_tokens_per_chunk: 24,
            chunk_overlap: 0,
            ..IndexOptions::default()
        },
    )
}

#[tokio::test]
async fn a_text_pdf_chunks_its_page_text_in_order() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = CountingEmbedder::new();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));
    let pdf = text_pdf(&PAGES);
    let record = pdf_record("report-1", &pdf, "report.pdf");

    let result = pipeline.index_document(&record).await.unwrap();
    assert!(
        matches!(&result.status, IndexStatus::Indexed { chunks, .. } if *chunks >= 3),
        "small chunks across three pages: {result:?}"
    );

    // Chunks read back in ordinal order contain the page text in page order. The
    // chunker splits mid-sentence and trims chunk edges, so the order comparison runs
    // over whitespace-squashed text (chunk seams drop a few edge spaces).
    let chunks = store.chunks_of("report-1").unwrap();
    assert!(chunks.len() >= 3, "{chunks:?}");
    let concatenated = squash(
        &chunks
            .iter()
            .map(|chunk| chunk.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let one = concatenated
        .find(&squash(PAGE_ONE))
        .expect("page one in chunks");
    let two = concatenated
        .find(&squash(PAGE_TWO))
        .expect("page two in chunks");
    let three = concatenated
        .find(&squash(PAGE_THREE))
        .expect("page three in chunks");
    assert!(one < two && two < three, "{concatenated:?}");

    // The text is stored once, and the PDF itself not at all.
    let source = store.source("report-1").unwrap().unwrap();
    assert_eq!(source.record.content, record.content);
    assert_eq!(source.record.image, None);
    assert_eq!(source.record.source_type, SourceType::Pdf);
    assert_eq!(source.record.mime_type.as_deref(), Some("application/pdf"));
}

#[tokio::test]
async fn re_ingest_hash_skips_and_identical_text_with_new_bytes_reindexes() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = CountingEmbedder::new();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));
    let record = pdf_record("report-1", &text_pdf(&PAGES), "report.pdf");

    pipeline.index_document(&record).await.unwrap();
    let calls_after_first = embedder.call_count();

    // Same bytes: pure hash skip, zero embed calls (invariant 7).
    let again = pipeline.index_document(&record).await.unwrap();
    assert_eq!(
        again.status,
        IndexStatus::Skipped {
            reason: hiddengems_core::index::SkipReason::ContentUnchanged
        }
    );
    assert_eq!(embedder.call_count(), calls_after_first);

    // Same extracted text, different bytes (a stream banner): the payload hash covers
    // the PDF bytes, so this must NOT skip — two payloads that extract identically
    // are different documents.
    let bannered = pdf_record(
        "report-1",
        &text_pdf_with_banner(&PAGES, "layout v2"),
        "report.pdf",
    );
    assert_eq!(bannered.content, record.content, "same text layer");
    let reindexed = pipeline.index_document(&bannered).await.unwrap();
    assert!(
        matches!(reindexed.status, IndexStatus::Indexed { .. }),
        "changed bytes must re-index despite identical text: {reindexed:?}"
    );
    assert!(embedder.call_count() > calls_after_first);
    // Still one document: delete-then-insert, not a duplicate (invariant 7).
    assert!(
        store.chunk_count(Some("report-1")).unwrap() >= 3,
        "still one tiled document"
    );
    assert_eq!(store.source_counts().unwrap().len(), 1);
}

#[tokio::test]
async fn a_scanned_pdf_routes_to_the_idx11_extension_point() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = CountingEmbedder::new();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));
    let pdf = text_pdf(&["", ""]);
    let parsed = PdfParser.parse(&pdf, "scan.pdf").unwrap();

    // Parse-level routing contract: every page flagged visual, empty text document.
    assert_eq!(parsed.text, "");
    assert_eq!(parsed.meta["visual"], true);
    assert_eq!(visual_pages(&parsed.meta), vec![1, 2]);

    let record = pdf_record("scan-1", &pdf, "scan.pdf");
    let result = pipeline.index_document(&record).await.unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Skipped {
            reason: hiddengems_core::index::SkipReason::NoTextInPdf
        },
        "the pages route out of the text path with a marker"
    );
    assert_eq!(embedder.call_count(), 0, "nothing was embedded");

    // The skip state is recorded (so re-ingest does not retry forever).
    let source = store.source("scan-1").unwrap().unwrap();
    assert_eq!(source.record.content, "");
    assert_eq!(source.record.image, None);
    assert!(store.doc_state("scan-1", "default").unwrap().is_some());
    let again = pipeline.index_document(&record).await.unwrap();
    assert_eq!(
        again.status,
        IndexStatus::Skipped {
            reason: hiddengems_core::index::SkipReason::ContentUnchanged
        }
    );
}

#[tokio::test]
async fn a_mixed_pdf_indexes_only_its_text_pages() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = CountingEmbedder::new();
    let pipeline = pipeline(Arc::clone(&store), Arc::clone(&embedder));
    let pdf = text_pdf(&[PAGE_ONE, "", PAGE_TWO, "", PAGE_THREE]);
    let parsed = PdfParser.parse(&pdf, "mixed.pdf").unwrap();
    assert_eq!(parsed.meta["visual_pages"], 2);
    assert_eq!(visual_pages(&parsed.meta), vec![2, 4]);

    let record = pdf_record("mixed-1", &pdf, "mixed.pdf");
    let result = pipeline.index_document(&record).await.unwrap();
    assert!(
        matches!(&result.status, IndexStatus::Indexed { chunks, .. } if *chunks >= 3),
        "text pages chunk normally: {result:?}"
    );
    let chunks = store.chunks_of("mixed-1").unwrap();
    let concatenated = squash(
        &chunks
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let one = concatenated.find(&squash(PAGE_ONE)).unwrap();
    let two = concatenated.find(&squash(PAGE_TWO)).unwrap();
    let three = concatenated.find(&squash(PAGE_THREE)).unwrap();
    assert!(one < two && two < three);
    // The text document is exactly the three text pages — the visual pages contribute
    // no phantom text chunks (their content never joined the text path).
    let three_page = PdfParser.parse(&text_pdf(&PAGES), "plain.pdf").unwrap();
    assert_eq!(parsed.text, three_page.text);
}

#[test]
fn encrypted_pdf_records_fail_the_parse_before_the_pipeline() {
    // End-to-end guard: a record built from an encrypted payload fails loudly at
    // parse time; nothing reaches the pipeline as garbage content.
    let pdf = mark_encrypted(&text_pdf(&[PAGE_ONE]));
    let error = PdfParser.parse(&pdf, "locked.pdf").unwrap_err();
    assert!(
        matches!(error, hiddengems_core::Error::Parse(_)),
        "{error:?}"
    );
}
