//! Unit tests for the visual-PDF chunk assembly (IDX-11): pure functions over
//! provided render/OCR results — no native engines, no store, no embedding.

use std::sync::Arc;

use super::*;
use crate::chunk::CharChunker;
use crate::contract::SourceType;
use crate::index::IndexOptions;

/// A rendered page fixture.
fn rendered(page: usize) -> RenderedPage {
    RenderedPage {
        page,
        width: 8,
        height: 6,
        bytes: vec![0x89, b'P', b'N', b'G', page as u8],
        mime: "image/png",
    }
}

fn outcomes(values: &[OcrOutcome]) -> Vec<OcrOutcome> {
    values.to_vec()
}

/// Options whose window keeps any fixture OCR page in one piece (the split behavior
/// has its own test below) and whose vision budget is `budget`.
fn one_piece_options(budget: u32) -> IndexOptions {
    IndexOptions {
        max_tokens_per_chunk: 4096,
        chunk_overlap: 0,
        vision_tokens_per_image: budget,
        ..IndexOptions::default()
    }
}

/// [`assemble_specs`] over a single-piece window (most tests' layout).
fn one_piece_specs(
    name: &str,
    rendered: &[&RenderedPage],
    ocr: &[OcrOutcome],
    vision: Option<u32>,
    budget: u32,
) -> Vec<ChunkSpec> {
    assemble_specs(
        name,
        rendered,
        ocr,
        vision,
        &CharChunker::new(),
        &one_piece_options(budget),
    )
}

#[test]
fn a_scan_that_nothing_reads_is_found_by_its_name() {
    let page = rendered(1);
    let specs = one_piece_specs(
        "scan.pdf",
        &[&page],
        &outcomes(&[OcrOutcome::Skipped]),
        None,
        768,
    );
    assert_eq!(
        specs.len(),
        1,
        "text-only provider, no OCR: prefix chunk only"
    );
    assert_eq!(specs[0].text, "Scanned pages of scan.pdf");
    assert!(specs[0].image.is_none());
    assert_eq!(specs[0].metadata["visual_pdf"], true);
    assert_eq!(specs[0].metadata["document_name"], "scan.pdf");
    assert_eq!(specs[0].metadata["pages"], serde_json::json!([1]));
    assert_eq!(
        specs[0].metadata["ocr"], "skipped",
        "skipped OCR is recorded"
    );
    assert!(matches!(specs[0].kind, SpecKind::Text));
}

#[test]
fn ocr_text_becomes_a_page_scoped_marked_chunk() {
    let one = rendered(1);
    let two = rendered(2);
    let specs = one_piece_specs(
        "scan.pdf",
        &[&one, &two],
        &outcomes(&[OcrOutcome::Text("invoice total".into()), OcrOutcome::Empty]),
        None,
        768,
    );
    assert_eq!(specs.len(), 2, "prefix + the one OCR chunk that has text");
    assert!(specs[1].text.starts_with(OCR_MARKER));
    assert!(specs[1].text.contains("invoice total"));
    assert_eq!(specs[1].metadata["page"], 1);
    assert_eq!(specs[1].metadata["ocr"], true);
    assert_eq!(
        specs[0].metadata["ocr"], "ok",
        "an empty page still ran OCR"
    );
}

#[test]
fn vision_capable_providers_get_one_image_chunk_per_rendered_page() {
    let one = rendered(1);
    let two = rendered(2);
    let specs = one_piece_specs(
        "scan.pdf",
        &[&one, &two],
        &outcomes(&[OcrOutcome::Skipped, OcrOutcome::Skipped]),
        Some(1024),
        768,
    );
    assert_eq!(
        specs.len(),
        2,
        "no row for the name alone, which would outrank pictures"
    );
    let pages = [&one, &two];
    for (index, spec) in specs.iter().enumerate() {
        assert_eq!(
            spec.image.as_deref(),
            Some(pages[index].bytes.as_slice()),
            "page bytes carried"
        );
        assert!(matches!(spec.kind, SpecKind::Image { vision_tokens } if vision_tokens == 768));
        assert_eq!(spec.metadata["page"], index + 1);
        assert_eq!(spec.metadata["vision_embedded"], true);
        assert_eq!(spec.metadata["vision_tokens"], 768);
        // Two pages of one file must not look the same in the results.
        assert_eq!(spec.text, format!("Scanned page {} of scan.pdf", index + 1));
    }
}

#[test]
fn the_vision_budget_clamps_to_capacity() {
    let page = rendered(1);
    let specs = one_piece_specs(
        "scan.pdf",
        &[&page],
        &outcomes(&[OcrOutcome::Skipped]),
        Some(256),
        768,
    );
    let image = &specs[0];
    assert!(
        matches!(image.kind, SpecKind::Image { vision_tokens } if vision_tokens == 256),
        "budget 768 clamps to capacity 256"
    );
    assert_eq!(image.metadata["vision_tokens"], 256);
}

#[test]
fn failed_pages_and_failed_ocr_never_produce_rows() {
    let page = rendered(1);
    let specs = one_piece_specs(
        "scan.pdf",
        &[&page],
        &outcomes(&[OcrOutcome::Failed("engine exploded".into())]),
        None,
        768,
    );
    assert_eq!(specs.len(), 1, "only the prefix chunk");
    assert_eq!(specs[0].metadata["ocr"], "failed");
}

#[test]
fn the_document_name_falls_back_and_the_support_struct_reports_empty() {
    let record = SourceRecord {
        document_id: "doc".into(),
        content: String::new(),
        source_link: "/docs/doc.pdf".into(),
        source_type: SourceType::Pdf,
        timestamp: 0,
        document_name: None,
        image: Some(vec![1]),
        mime_type: None,
        user_id: String::new(),
        embedding_model_id: String::new(),
    };
    assert_eq!(document_name(&record), "document");
    let named = SourceRecord {
        document_name: Some("  ".into()),
        ..record
    };
    assert_eq!(document_name(&named), "document");

    assert!(VisualPdfSupport::default().is_empty());
    struct NoRender;
    impl PageRenderer for NoRender {
        fn render_pages(
            &self,
            _pdf: &[u8],
            _pages: &[usize],
            _dpi: u32,
        ) -> crate::error::Result<Vec<PageRender>> {
            Ok(Vec::new())
        }
    }
    let support = VisualPdfSupport::new(Arc::new(NoRender), None);
    assert!(!support.is_empty());
    assert!(support.ocr.is_none());
}

#[test]
fn long_ocr_pages_split_with_the_chunker_and_keep_the_page_metadata() {
    // Review finding 7: a full OCR page used to ride one embedder input regardless of
    // the chunk settings, so the local embedder truncated it and the tail of the page
    // was never indexed. Now the configured chunker splits it.
    let page = rendered(3);
    let long_text = "word ".repeat(40); // 200 chars -> several 48-char pieces
    let options = IndexOptions {
        max_tokens_per_chunk: 48,
        chunk_overlap: 0,
        ..IndexOptions::default()
    };
    let specs = assemble_specs(
        "scan.pdf",
        &[&page],
        &outcomes(&[OcrOutcome::Text(long_text.clone())]),
        None,
        &CharChunker::new(),
        &options,
    );
    let ocr_specs = &specs[1..];
    assert!(ocr_specs.len() > 1, "the page split: {}", ocr_specs.len());
    for (index, spec) in ocr_specs.iter().enumerate() {
        assert!(matches!(spec.kind, SpecKind::Text));
        assert_eq!(spec.metadata["page"], 3, "page number preserved");
        assert_eq!(spec.metadata["ocr"], true);
        assert_eq!(spec.metadata["ocr_part"], index);
        assert_eq!(spec.metadata["ocr_parts"], ocr_specs.len());
    }
    // The marker rides the FIRST piece only; the rest are plain text.
    assert!(ocr_specs[0].text.starts_with(OCR_MARKER));
    assert!(
        ocr_specs[1..]
            .iter()
            .all(|spec| !spec.text.starts_with(OCR_MARKER)),
        "one marker per page"
    );
    // The pieces tile the OCR text (retrievable continuity across the split).
    let joined: String = ocr_specs
        .iter()
        .map(|spec| {
            spec.text
                .strip_prefix(OCR_MARKER)
                .unwrap_or(&spec.text)
                .trim_start_matches('\n')
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("");
    assert_eq!(joined, long_text, "no text lost or duplicated by the split");
}

#[test]
fn the_capability_fingerprint_tracks_engines_and_render_settings() {
    // Review finding 6: the fingerprint folds into the skip hashes, so enabling OCR
    // (or changing DPI/language) must change it, and a stable setup must not.
    let empty = VisualPdfSupport::default();
    struct NoRender;
    impl PageRenderer for NoRender {
        fn render_pages(
            &self,
            _pdf: &[u8],
            _pages: &[usize],
            _dpi: u32,
        ) -> crate::error::Result<Vec<PageRender>> {
            Ok(Vec::new())
        }
    }
    let with_renderer = VisualPdfSupport::new(Arc::new(NoRender), None);

    assert_eq!(
        empty.capability_fingerprint(150, "eng"),
        empty.capability_fingerprint(150, "eng"),
        "stable setup -> stable hash"
    );
    assert_ne!(
        empty.capability_fingerprint(150, "eng"),
        with_renderer.capability_fingerprint(150, "eng"),
        "wiring a renderer invalidates the skip"
    );
    assert_ne!(
        empty.capability_fingerprint(150, "eng"),
        empty.capability_fingerprint(300, "eng"),
        "a DPI change invalidates the skip"
    );
    assert_ne!(
        empty.capability_fingerprint(150, "eng"),
        empty.capability_fingerprint(150, "deu"),
        "an OCR-language change invalidates the skip"
    );
}

struct TextOnly;

#[async_trait::async_trait]
impl EmbeddingProvider for TextOnly {
    fn id(&self) -> crate::contract::EmbeddingModelId {
        "mock/test@1".to_owned()
    }

    fn dimensions(&self) -> u32 {
        1
    }

    fn max_batch(&self) -> usize {
        1
    }

    async fn embed(&self, _inputs: &[crate::contract::EmbedInput]) -> Result<Vec<Vec<f32>>> {
        unreachable!("there is no page to draw")
    }
}

#[test]
fn finding_the_scanned_pages_leaves_the_async_thread_alone() {
    struct NoRender;
    impl PageRenderer for NoRender {
        fn render_pages(&self, _: &[u8], _: &[usize], _: u32) -> Result<Vec<PageRender>> {
            unreachable!("there is no page to draw")
        }
    }
    let record = SourceRecord {
        document_id: "doc".into(),
        content: String::new(),
        source_link: "/docs/doc.pdf".into(),
        source_type: SourceType::Pdf,
        timestamp: 0,
        document_name: None,
        image: Some(b"not a pdf".to_vec()),
        mime_type: None,
        user_id: String::new(),
        embedding_model_id: String::new(),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        // The only thread for long work is taken, so the pages cannot be known yet.
        let (free, taken) = std::sync::mpsc::channel::<()>();
        let busy = tokio::task::spawn_blocking(move || taken.recv());
        let (support, chunker, options) = (
            VisualPdfSupport::new(Arc::new(NoRender), None),
            CharChunker::new(),
            IndexOptions::default(),
        );
        let throttle = crate::index::throttler::NoThrottle;
        let mut rows = std::pin::pin!(build_and_embed_chunks(
            &TextOnly, &throttle, &chunker, &record, &support, &options, 0,
        ));
        let waits = std::future::poll_fn(|context| {
            std::task::Poll::Ready(rows.as_mut().poll(context).is_pending())
        });
        assert!(waits.await, "the pages were read on this thread");
        drop(free);
        let _ = busy.await.unwrap();
        assert!(rows.await.unwrap().rows.is_empty());
    });
}
