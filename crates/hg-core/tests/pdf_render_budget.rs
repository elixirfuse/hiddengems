mod common;

use common::pdf_visual::{FakeRenderer, MockEmbedder, pdf_record, pipeline};
use hiddengems_core::contract::Chunk;
use hiddengems_core::error::Result;
use hiddengems_core::index::{IndexStatus, VisualPdfSupport};
use hiddengems_core::parse::{PageRender, PageRenderer, RenderedPage};
use hiddengems_core::store::Store;
use std::sync::Arc;

#[tokio::test]
async fn many_pages_stream_in_batches_with_stable_ordinals() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let renderer = FakeRenderer::with_failed_pages(&[2, 3]);
    let embedder = MockEmbedder::vision_with_default(768, vec![], 0);
    let p = pipeline(
        store.clone(),
        embedder.clone(),
        VisualPdfSupport::new(renderer.clone(), None),
    );
    let pdf = common::text_pdf(&[""; 7]);
    let result = p
        .index_document(&pdf_record("bounded", &pdf, "scan.pdf"))
        .await
        .unwrap();
    assert_eq!(
        result.status,
        IndexStatus::Indexed {
            chunks: 5,
            embed_calls: 4
        }
    );
    assert_eq!(renderer.render_call_count(), 4);
    assert_eq!(embedder.image_input_count(), 5);
    let chunks = store.chunks_of("bounded").unwrap();
    assert_eq!(page_numbers(&chunks), [1, 4, 5, 6, 7]);
    for (i, chunk) in chunks.iter().enumerate() {
        assert_eq!(chunk.ordinal, i as u32);
    }
}

#[tokio::test]
async fn a_long_scan_that_nothing_reads_gets_one_row_for_its_name() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let renderer = FakeRenderer::with_failed_pages(&[2, 3]);
    let support = VisualPdfSupport::new(renderer, None);
    let p = pipeline(store.clone(), MockEmbedder::text_only(), support);
    let pdf = common::text_pdf(&[""; 7]);
    p.index_document(&pdf_record("bounded", &pdf, "scan.pdf"))
        .await
        .unwrap();
    let chunks = store.chunks_of("bounded").unwrap();
    assert_eq!(chunks.len(), 1);
    assert_eq!(
        chunks[0].metadata["pages"],
        serde_json::json!([1, 4, 5, 6, 7])
    );
}

fn page_numbers(chunks: &[Chunk]) -> Vec<u64> {
    let page = |chunk: &Chunk| chunk.metadata["page"].as_u64().unwrap();
    chunks.iter().map(page).collect()
}

/// Page 2 is over the bitmap limit and every other page takes 30 of the 512 million pixels.
struct LargePages;

impl PageRenderer for LargePages {
    fn render_pages(&self, _: &[u8], pages: &[usize], _: u32) -> Result<Vec<PageRender>> {
        let page = |&page: &usize| {
            PageRender::Rendered(RenderedPage {
                page,
                width: if page == 2 { 20_000 } else { 5_000 },
                height: 6_000,
                bytes: common::pdf_visual::render_png(page),
                mime: "image/png",
            })
        };
        Ok(pages.iter().map(page).collect())
    }
}

async fn index(renderer: Arc<dyn PageRenderer>, pages: usize) -> (IndexStatus, Vec<Chunk>) {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let p = pipeline(
        store.clone(),
        MockEmbedder::vision_with_default(768, vec![], 0),
        VisualPdfSupport::new(renderer, None),
    );
    // One page with text, then the scanned ones.
    let mut texts = vec![TEXT_PAGE];
    texts.resize(pages + 1, "");
    let result = p
        .index_document(&pdf_record("large", &common::text_pdf(&texts), "large.pdf"))
        .await
        .unwrap();
    (result.status, store.chunks_of("large").unwrap())
}

const TEXT_PAGE: &str = "Alpha page carries the budget review narrative in full detail here";

#[tokio::test]
async fn too_many_scanned_pages_keep_the_text_and_the_first_ones() {
    let renderer = FakeRenderer::new();
    let (status, chunks) = index(renderer.clone(), 258).await;
    assert!(matches!(status, IndexStatus::Indexed { .. }), "{status:?}");
    assert_eq!(renderer.render_call_count(), 128);
    assert!(chunks[0].text.contains("budget review narrative"));
    // The text page and one row for each rendered page.
    assert_eq!(chunks.len(), 1 + 256);
    assert_eq!(chunks[256].metadata["page"], 257);
}

#[tokio::test]
async fn pages_over_the_pixel_limits_are_left_out_alone() {
    let (status, chunks) = index(Arc::new(LargePages), 40).await;
    assert!(matches!(status, IndexStatus::Indexed { .. }), "{status:?}");
    assert!(chunks[0].text.contains("budget review narrative"));
    // 17 pages of 30 million pixels fit. Page 1 has text and page 2 is too large.
    let expected: Vec<u64> = (3..20).collect();
    assert_eq!(page_numbers(&chunks[1..]), expected);
}
