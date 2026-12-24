//! IDX-11 acceptance (pipeline half): a scanned PDF whose pages a fake renderer turns
//! into PNG bytes indexes one text chunk with its name, per-page OCR text chunks when a fake OCR engine produces text, and
//! per-page image chunks when the provider reports a vision capacity — and a
//! visual-adjacent query retrieves them with score > 0. Without a renderer the IDX-10
//! skip marker stays; without an OCR engine only the prefix chunk lands. Fully
//! offline: the engines are injectable fakes (`common::pdf_visual`).

mod common;

use std::sync::Arc;

use common::pdf_visual::{
    FakeOcr, FakeRenderer, MockEmbedder, OCR_ONE, OCR_TWO, PREFIX, is_page_of, ocr_chunk_text,
    pdf_record, pipeline, pipeline_with_window, search,
};
use hiddengems_core::contract::{ChunkKind, SourceType};
use hiddengems_core::index::{IndexStatus, VisualPdfSupport};
use hiddengems_core::parse::{OCR_MARKER, OcrEngine, PageRenderer, scan_text};
use hiddengems_core::store::Store;

fn support(renderer: Arc<dyn PageRenderer>, ocr: Option<Arc<dyn OcrEngine>>) -> VisualPdfSupport {
    VisualPdfSupport::new(renderer, ocr)
}

#[tokio::test]
async fn a_scanned_pdf_indexes_ocr_and_image_chunks() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::vision(
        1024,
        vec![
            (PREFIX.to_owned(), 0),
            (ocr_chunk_text(OCR_ONE), 1),
            (ocr_chunk_text(OCR_TWO), 2),
        ],
    );
    let pipeline = pipeline(
        Arc::clone(&store),
        Arc::clone(&embedder),
        support(
            FakeRenderer::new(),
            Some(FakeOcr::texts(&[OCR_ONE, OCR_TWO])),
        ),
    );
    let pdf = common::text_pdf(&["", ""]);
    let result = pipeline
        .index_document(&pdf_record("scan-1", &pdf, "scan.pdf"))
        .await
        .unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Indexed {
            chunks: 4,
            embed_calls: 1
        },
        "2 OCR + 2 image chunks, one batch, and no row for the name alone"
    );

    let chunks = store.chunks_of("scan-1").unwrap();
    assert_eq!(chunks.len(), 4);
    let ordinals: Vec<u32> = chunks.iter().map(|chunk| chunk.ordinal).collect();
    assert_eq!(ordinals, vec![0, 1, 2, 3], "no ordinal collisions");

    // Per-page interleaved: page 1 OCR, page 1 image, page 2 OCR,
    // page 2 image.
    for (index, page) in [OCR_ONE, OCR_TWO].iter().enumerate() {
        let ocr_chunk = &chunks[index * 2];
        let image_chunk = &chunks[1 + index * 2];
        assert!(ocr_chunk.text.starts_with(OCR_MARKER));
        assert!(ocr_chunk.text.contains(page));
        assert_eq!(ocr_chunk.metadata["page"], index + 1);
        assert_eq!(ocr_chunk.metadata["ocr"], true);
        assert_eq!(
            image_chunk.kind,
            ChunkKind::Image { vision_tokens: 768 },
            "budget 768 under capacity 1024 stays unclamped"
        );
        assert_eq!(image_chunk.metadata["page"], index + 1);
        assert_eq!(image_chunk.metadata["vision_embedded"], true);
        assert_eq!(
            image_chunk.text,
            format!("Scanned page {} of scan.pdf", index + 1)
        );
        assert_eq!(image_chunk.embedding.len(), 4);
    }
    assert_eq!(embedder.image_input_count(), 2, "the renders were embedded");
    assert_eq!(embedder.call_count(), 1, "all four inputs rode one batch");

    // Acceptance: retrieval by visual-adjacent queries scores > 0 — through the OCR
    // text (text bridge) and through the vision-embedded image chunks (prefix).
    let hits = search(&store, &embedder, &ocr_chunk_text(OCR_ONE)).await;
    assert!(
        hits.iter()
            .any(|(text, score)| *score > 0.0 && text.contains(OCR_ONE)),
        "the OCR chunk is retrievable: {hits:?}"
    );
    let hits = search(&store, &embedder, PREFIX).await;
    assert!(
        hits.iter()
            .any(|(text, score)| *score > 0.0 && is_page_of(text, PREFIX)),
        "the image context is retrievable: {hits:?}"
    );

    // Neither the PDF nor its rendered pages are stored.
    let source = store.source("scan-1").unwrap().unwrap();
    assert_eq!(source.record.image, None);
    assert_eq!(source.record.content, "", "a scanned PDF has no text layer");
}

#[tokio::test]
async fn without_ocr_only_the_image_chunks_are_indexed() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::vision(1024, vec![(PREFIX.to_owned(), 0)]);
    let pipeline = pipeline(
        Arc::clone(&store),
        Arc::clone(&embedder),
        support(FakeRenderer::new(), None),
    );
    let result = pipeline
        .index_document(&pdf_record(
            "scan-1",
            &common::text_pdf(&["", ""]),
            "scan.pdf",
        ))
        .await
        .unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Indexed {
            chunks: 2,
            embed_calls: 1
        },
        "two image chunks, no OCR rows"
    );
    let chunks = store.chunks_of("scan-1").unwrap();
    assert!(
        chunks
            .iter()
            .all(|chunk| chunk.metadata["ocr"] != serde_json::json!(true)),
        "no OCR text chunks: {chunks:?}"
    );
}

#[tokio::test]
async fn without_a_renderer_the_idx10_skip_marker_is_preserved() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::text_only();
    let pipeline = pipeline(
        Arc::clone(&store),
        Arc::clone(&embedder),
        VisualPdfSupport::default(),
    );
    let record = pdf_record("scan-1", &common::text_pdf(&["", ""]), "scan.pdf");
    let result = pipeline.index_document(&record).await.unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Skipped {
            reason: hiddengems_core::index::SkipReason::NoTextInPdf
        },
        "no renderer -> no error, the graceful skip stays"
    );
    assert_eq!(
        store.chunk_count(Some("scan-1")).unwrap(),
        0,
        "no phantom rows"
    );
    assert_eq!(embedder.call_count(), 0);
    assert!(store.doc_state("scan-1", "default").unwrap().is_some());
    // And the skip state hash-guards re-ingest (no render retry loop).
    let again = pipeline.index_document(&record).await.unwrap();
    assert_eq!(
        again.status,
        IndexStatus::Skipped {
            reason: hiddengems_core::index::SkipReason::ContentUnchanged
        }
    );
}

#[tokio::test]
async fn a_render_failure_falls_back_to_the_skip_path_and_page_failures_stay_scoped() {
    // Whole-document failure (no usable pdfium): skip marker, no rows, no error.
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::text_only();
    let broken = pipeline(
        Arc::clone(&store),
        Arc::clone(&embedder),
        support(FakeRenderer::failing_open(), None),
    );
    let result = broken
        .index_document(&pdf_record(
            "scan-1",
            &common::text_pdf(&["", ""]),
            "scan.pdf",
        ))
        .await
        .unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Skipped {
            reason: hiddengems_core::index::SkipReason::NoTextInPdf
        }
    );
    assert_eq!(store.chunk_count(Some("scan-1")).unwrap(), 0);

    // One page failing: the rest still indexes.
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::vision(1024, vec![(PREFIX.to_owned(), 0)]);
    let partial = pipeline(
        Arc::clone(&store),
        Arc::clone(&embedder),
        support(FakeRenderer::with_failed_pages(&[2]), None),
    );
    let result = partial
        .index_document(&pdf_record(
            "scan-1",
            &common::text_pdf(&["", ""]),
            "scan.pdf",
        ))
        .await
        .unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Indexed {
            chunks: 1,
            embed_calls: 1
        },
        "the surviving page's image chunk"
    );
    let chunks = store.chunks_of("scan-1").unwrap();
    assert_eq!(chunks[0].metadata["page"], 1);
}

#[tokio::test]
async fn a_mixed_pdf_indexes_text_pages_and_visual_pages_together() {
    const PAGE_ONE_TEXT: &str =
        "Alpha page carries the budget review narrative in full detail here";
    const PAGE_TWO_TEXT: &str =
        "Beta page covers the staffing plan and the contractor renewals now";
    const MIXED_PREFIX: &str = "Scanned pages of mixed.pdf";
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::vision_with_default(1024, vec![(MIXED_PREFIX.to_owned(), 0)], 1);
    // One OCR piece at the 24-char window (the split has dedicated tests).
    let ocr_text = "figure caption text";
    // Small window: the text pages must chunk mid-sentence like the IDX-10 test.
    let pipeline = pipeline_with_window(
        Arc::clone(&store),
        Arc::clone(&embedder),
        support(FakeRenderer::new(), Some(FakeOcr::texts(&[ocr_text]))),
        24,
    );
    let pdf = common::text_pdf(&[PAGE_ONE_TEXT, "", PAGE_TWO_TEXT]);
    let result = pipeline
        .index_document(&pdf_record("mixed-1", &pdf, "mixed.pdf"))
        .await
        .unwrap();
    assert!(
        matches!(&result.status, IndexStatus::Indexed { chunks, .. } if *chunks >= 5),
        "text chunks + OCR + image: {result:?}"
    );
    let chunks = store.chunks_of("mixed-1").unwrap();
    // Text pages chunk normally first (their text-path ordinals); the visual rows
    // append after them. The chunker splits mid-sentence, so order comparisons run
    // over whitespace-squashed text (the IDX-10 test's seam-safe trick).
    let concatenated: String = chunks
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .filter(|char| !char.is_whitespace())
        .collect();
    let one = concatenated
        .find(&squash(PAGE_ONE_TEXT))
        .expect("page one chunked normally");
    let two = concatenated
        .find(&squash(PAGE_TWO_TEXT))
        .expect("page two chunked normally");
    assert!(one < two, "page order preserved");
    let visual = &chunks[chunks.len() - 2..];
    assert!(visual[0].text.contains(ocr_text));
    assert!(matches!(visual[1].kind, ChunkKind::Image { .. }));
    assert_eq!(source_type_keeps_pdf(&store, "mixed-1"), SourceType::Pdf);
    let mut ordinals: Vec<u32> = chunks.iter().map(|chunk| chunk.ordinal).collect();
    ordinals.sort_unstable();
    ordinals.dedup();
    assert_eq!(
        ordinals.len(),
        chunks.len(),
        "ordinals unique across both paths"
    );
    assert_eq!(
        chunks.iter().map(|c| c.ordinal).max().unwrap(),
        (chunks.len() - 1) as u32,
        "ordinals tile 0..n with no gaps"
    );
}

/// The text with all whitespace removed (chunk-seam-safe comparisons).
fn squash(text: &str) -> String {
    text.chars().filter(|char| !char.is_whitespace()).collect()
}

/// The source row keeps its `SourceType::Pdf` (the record is stored unchanged).
fn source_type_keeps_pdf(store: &Store, document_id: &str) -> SourceType {
    store
        .source(document_id)
        .unwrap()
        .unwrap()
        .record
        .source_type
}

#[tokio::test]
async fn re_ingest_of_an_unchanged_visual_pdf_hash_skips() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::vision(1024, vec![(PREFIX.to_owned(), 0)]);
    let renderer = FakeRenderer::new();
    let pipeline = pipeline(
        Arc::clone(&store),
        Arc::clone(&embedder),
        support(renderer.clone(), None),
    );
    let record = pdf_record("scan-1", &common::text_pdf(&["", ""]), "scan.pdf");
    pipeline.index_document(&record).await.unwrap();
    let calls_after_first = embedder.call_count();
    let renders_after_first = renderer.render_call_count();

    let again = pipeline.index_document(&record).await.unwrap();
    assert_eq!(
        again.status,
        IndexStatus::Skipped {
            reason: hiddengems_core::index::SkipReason::ContentUnchanged
        },
        "the payload hash covers the PDF bytes, rendered or not"
    );
    assert_eq!(embedder.call_count(), calls_after_first);
    assert_eq!(
        renderer.render_call_count(),
        renders_after_first,
        "hash-skip never re-renders"
    );
}

#[tokio::test]
async fn the_vision_budget_clamps_for_per_page_image_chunks() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::vision(256, vec![(PREFIX.to_owned(), 0)]);
    let pipeline = pipeline(
        Arc::clone(&store),
        Arc::clone(&embedder),
        support(FakeRenderer::new(), None),
    );
    let result = pipeline
        .index_document(&pdf_record(
            "scan-1",
            &common::text_pdf(&["", ""]),
            "scan.pdf",
        ))
        .await
        .unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Indexed {
            chunks: 2,
            embed_calls: 1
        }
    );
    for chunk in &store.chunks_of("scan-1").unwrap() {
        assert_eq!(
            chunk.kind,
            ChunkKind::Image { vision_tokens: 256 },
            "requested 768 clamps to capacity 256 (the IDX-9 rule)"
        );
    }
}

#[test]
fn a_scan_is_named_as_these_tests_expect() {
    assert_eq!(scan_text("scan.pdf"), PREFIX);
}
