//! Review findings 6 + 7 acceptance over the visual-PDF path: a long OCR page splits
//! with the configured chunker (marker on the first piece, page number on every piece)
//! and text near the END of a page stays retrievable; and a scanned PDF that once
//! indexed zero chunks without a renderer re-indexes once OCR is wired (capability
//! fingerprint folded into the skip hashes) and skips again on the third unchanged
//! run. The IDX-11 acceptance tests live in `pdf_visual_pipeline.rs`.

mod common;

use std::sync::Arc;

use common::pdf_visual::{
    FakeOcr, FakeRenderer, MockEmbedder, OCR_ONE, OCR_TWO, PREFIX, pdf_record, pipeline,
    pipeline_with_window, search,
};
use hiddengems_core::chunk::CharChunker;
use hiddengems_core::contract::Chunker;
use hiddengems_core::index::{IndexStatus, VisualPdfSupport};
use hiddengems_core::parse::{OCR_MARKER, OcrEngine, PageRenderer};
use hiddengems_core::store::Store;

fn support(renderer: Arc<dyn PageRenderer>, ocr: Option<Arc<dyn OcrEngine>>) -> VisualPdfSupport {
    VisualPdfSupport::new(renderer, ocr)
}

#[tokio::test]
async fn a_long_ocr_page_splits_and_its_tail_stays_retrievable() {
    // Review finding 7: a full OCR page used to ride one embedder input regardless of
    // the chunk settings, so the local embedder truncated it and text near the END of
    // the page was never indexed. The configured chunker now splits the page.
    let store = Arc::new(Store::open_in_memory().unwrap());
    let long_text = format!(
        "{}{}",
        "Quarterly budget revision approved by the committee. ",
        "filler sentence ".repeat(30)
    );
    let pieces = CharChunker::new().chunk(&long_text, 32, 0);
    assert!(pieces.len() > 2, "fixture splits: {}", pieces.len());
    let tail = pieces.last().unwrap().clone();

    // One embedding direction per piece, so the tail chunk is distinguishable.
    let mut table = vec![(PREFIX.to_owned(), 0)];
    for (index, piece) in pieces.iter().enumerate() {
        let chunk_text = if index == 0 {
            format!("{OCR_MARKER}\n{piece}")
        } else {
            piece.clone()
        };
        // The mock space is 4-d; directions wrap (the tail keeps its own).
        table.push((chunk_text, (index + 1) % 4));
    }
    let embedder = MockEmbedder::vision(0, table);
    let pipeline = pipeline_with_window(
        Arc::clone(&store),
        Arc::clone(&embedder),
        support(FakeRenderer::new(), Some(FakeOcr::texts(&[&long_text]))),
        32,
    );

    let result = pipeline
        .index_document(&pdf_record("scan-1", &common::text_pdf(&[""]), "scan.pdf"))
        .await
        .unwrap();
    let expected_chunks = 1 + pieces.len(); // prefix + the split OCR pieces
    assert_eq!(
        result.status,
        IndexStatus::Indexed {
            chunks: expected_chunks,
            embed_calls: expected_chunks.div_ceil(8), // the mock batches at 8
        },
        "{result:?}"
    );

    let chunks = store.chunks_of("scan-1").unwrap();
    let tail_chunk = chunks
        .iter()
        .find(|chunk| chunk.text == tail)
        .expect("the tail of the page is its own chunk");
    assert_eq!(tail_chunk.metadata["page"], 1);
    assert_eq!(tail_chunk.metadata["ocr_part"], pieces.len() - 1);

    // And the tail is retrievable by its own text.
    let hits = search(&store, &embedder, &tail).await;
    assert!(
        hits.iter()
            .any(|(text, score)| *score > 0.0 && *text == tail),
        "text near the END of a long OCR page is retrievable: {hits:?}"
    );
}

#[tokio::test]
async fn enabling_ocr_after_a_zero_chunk_scan_reindexes_and_the_next_run_skips() {
    // Review finding 6: run 1 (no renderer) stores the skip state with zero chunks;
    // run 2 (OCR wired) must NOT hash-skip — the capability fingerprint changed — and
    // run 3 (unchanged) must skip again at the hash.
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::text_only();
    let record = pdf_record("scan-1", &common::text_pdf(&[""]), "scan.pdf");

    let without_renderer = pipeline(
        Arc::clone(&store),
        Arc::clone(&embedder),
        VisualPdfSupport::default(),
    );
    let first = without_renderer.index_document(&record).await.unwrap();
    assert!(
        matches!(first.status, IndexStatus::Skipped { .. }),
        "{first:?}"
    );
    assert_eq!(store.chunk_count(Some("scan-1")).unwrap(), 0);

    let fake_renderer = FakeRenderer::new();
    let renderer = Arc::clone(&fake_renderer) as Arc<dyn PageRenderer>;
    let with_ocr = pipeline(
        Arc::clone(&store),
        Arc::clone(&embedder),
        support(Arc::clone(&renderer), Some(FakeOcr::texts(&[OCR_ONE]))),
    );
    let second = with_ocr.index_document(&record).await.unwrap();
    assert!(
        matches!(second.status, IndexStatus::Indexed { .. }),
        "the capability change re-indexes: {second:?}"
    );
    assert!(store.chunk_count(Some("scan-1")).unwrap() > 0);
    assert_eq!(fake_renderer.render_call_count(), 1, "run 2 rendered");

    // Run 3: unchanged setup and bytes -> the hash matches again.
    let third = with_ocr.index_document(&record).await.unwrap();
    assert_eq!(
        third.status,
        IndexStatus::Skipped {
            reason: hiddengems_core::index::SkipReason::ContentUnchanged
        }
    );
    assert_eq!(
        fake_renderer.render_call_count(),
        1,
        "the third run does not re-render"
    );
}

/// A failed OCR page used to be recorded as fully indexed, so its text stayed missing for
/// good: neither the document hash nor the URI hash ever changed again.
#[tokio::test]
async fn a_page_whose_ocr_failed_is_retried_until_it_succeeds() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let ocr = FakeOcr::replies(&[Some(OCR_ONE), None, Some(OCR_ONE), Some(OCR_TWO)]);
    let pipeline = pipeline(
        Arc::clone(&store),
        MockEmbedder::text_only(),
        support(FakeRenderer::new(), Some(ocr)),
    );
    let record = pdf_record("scan-1", &common::text_pdf(&["", ""]), "scan.pdf");
    let uri = Some(("/scan.pdf", "uri-hash"));
    let has_second_page = || {
        let chunks = store.chunks_of("scan-1").unwrap();
        chunks.iter().any(|chunk| chunk.text.contains(OCR_TWO))
    };
    let uri_hash = || {
        store
            .file_location("/scan.pdf")
            .unwrap()
            .unwrap()
            .content_hash
    };

    pipeline
        .index_document_with_uri(&record, uri)
        .await
        .unwrap();
    assert!(!has_second_page());
    assert_ne!(
        uri_hash(),
        "uri-hash",
        "or `hgem ingest` would skip the file"
    );

    let retry = pipeline
        .index_document_with_uri(&record, uri)
        .await
        .unwrap();
    assert!(
        matches!(retry.status, IndexStatus::Indexed { .. }),
        "{retry:?}"
    );
    assert!(has_second_page());
    assert_eq!(uri_hash(), "uri-hash");

    let done = pipeline
        .index_document_with_uri(&record, uri)
        .await
        .unwrap();
    assert!(
        matches!(done.status, IndexStatus::Skipped { .. }),
        "complete now: {done:?}"
    );
}
