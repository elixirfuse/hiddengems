//! Shared doubles and helpers for the visual-PDF pipeline tests (IDX-11): a fake
//! [`PageRenderer`] producing per-page PNGs, a fake [`OcrEngine`] with scripted
//! replies, and a table-driven embedder with a configurable vision capacity. Fully
//! offline — the real engines live behind the `ocr` feature and are exercised by the
//! `#[ignore]`-gated live test.

use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use super::unit;
use hiddengems_core::contract::Parser;
use hiddengems_core::contract::{
    EmbedInput, EmbeddingModelId, EmbeddingProvider, SearchQuery, SourceRecord, SourceType,
    TaskHint, VectorStore,
};
use hiddengems_core::error::{Error, ParseError, ParseErrorKind, ProviderError, Result};
use hiddengems_core::index::{IndexOptions, IndexPipeline, NoThrottle, VisualPdfSupport};
use hiddengems_core::parse::{
    OCR_MARKER, OcrEngine, PageRender, PageRenderer, PdfParser, RenderedPage,
};
use hiddengems_core::store::Store;

pub const PREFIX: &str = "Scanned pages of scan.pdf";
pub const OCR_ONE: &str = "Quarterly budget revision approved by the committee";
pub const OCR_TWO: &str = "Signature page for the facilities upgrade project";

/// The exact chunk text a scripted OCR page produces (marker line + recognized text).
pub fn ocr_chunk_text(text: &str) -> String {
    format!("{OCR_MARKER}\n{text}")
}

/// An 8x6 PNG whose pixels encode the page number, so fakes and assertions can tell
/// pages apart (fixtures generated in-process; no binary fixtures committed, IDX-9).
pub fn render_png(page: usize) -> Vec<u8> {
    let mut canvas = image::RgbaImage::new(8, 6);
    let shade = (page as u8).wrapping_mul(31);
    for y in 0..6u32 {
        for x in 0..8u32 {
            canvas.put_pixel(x, y, image::Rgba([shade, x as u8, y as u8, 255]));
        }
    }
    let mut out = Cursor::new(Vec::new());
    canvas.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// The fake renderer: records its calls, fails document-open or selected pages on cue.
pub struct FakeRenderer {
    fail_open: bool,
    fail_pages: Vec<usize>,
    calls: Mutex<Vec<Vec<usize>>>,
}

impl FakeRenderer {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            fail_open: false,
            fail_pages: Vec::new(),
            calls: Mutex::new(Vec::new()),
        })
    }
    pub fn failing_open() -> Arc<Self> {
        Arc::new(Self {
            fail_open: true,
            fail_pages: Vec::new(),
            calls: Mutex::new(Vec::new()),
        })
    }
    pub fn with_failed_pages(pages: &[usize]) -> Arc<Self> {
        Arc::new(Self {
            fail_open: false,
            fail_pages: pages.to_vec(),
            calls: Mutex::new(Vec::new()),
        })
    }
    /// How many times the pipeline asked for renders (hash-skip must not).
    pub fn render_call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl PageRenderer for FakeRenderer {
    fn render_pages(&self, _pdf: &[u8], pages: &[usize], dpi: u32) -> Result<Vec<PageRender>> {
        assert!(dpi > 0, "the pipeline passes the configured DPI through");
        self.calls.lock().unwrap().push(pages.to_vec());
        if self.fail_open {
            return Err(Error::Parse(ParseError::new(
                ParseErrorKind::Unsupported,
                "fake renderer",
                "no libpdfium",
            )));
        }
        Ok(pages
            .iter()
            .map(|&page| {
                if self.fail_pages.contains(&page) {
                    PageRender::Failed {
                        page,
                        message: "this page exploded".into(),
                    }
                } else {
                    PageRender::Rendered(RenderedPage {
                        page,
                        width: 8,
                        height: 6,
                        bytes: render_png(page),
                        mime: "image/png",
                    })
                }
            })
            .collect())
    }
}

/// The fake OCR engine: pops one scripted reply per call (FIFO, in page order).
pub struct FakeOcr {
    replies: Mutex<VecDeque<Result<String>>>,
}

impl FakeOcr {
    /// Scripted replies including engine failures (`None`).
    pub fn replies(replies: &[Option<&str>]) -> Arc<Self> {
        let reply = |text: &Option<&str>| match text {
            Some(text) => Ok((*text).to_owned()),
            None => Err(Error::Provider(ProviderError::new(
                "ocr",
                "engine timed out",
            ))),
        };
        Arc::new(Self {
            replies: Mutex::new(replies.iter().map(reply).collect()),
        })
    }
    pub fn texts(texts: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(
                texts
                    .iter()
                    .map(|text| Ok((*text).to_owned()))
                    .collect::<VecDeque<_>>(),
            ),
        })
    }
}

impl OcrEngine for FakeOcr {
    fn recognize(&self, png: &[u8], _language: &str) -> Result<String> {
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']), "PNG bytes in");
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("no scripted OCR reply left (got {} bytes)", png.len()))
    }
}

/// Table-driven embedder: every input maps its TEXT to a fixed direction (image
/// inputs reuse the text context as the key), so vision-capable providers and queries
/// share one deterministic space. Unknown texts fall back to `default_hot` (or fail
/// loudly when it is `None`). Counts calls and image inputs.
pub struct MockEmbedder {
    table: Vec<(String, usize)>,
    default_hot: Option<usize>,
    capacity: Option<u32>,
    calls: Mutex<Vec<usize>>,
    image_inputs: Mutex<usize>,
}

impl MockEmbedder {
    pub fn vision(capacity: u32, table: Vec<(String, usize)>) -> Arc<Self> {
        Self::configured(capacity, table, None)
    }
    pub fn vision_with_default(
        capacity: u32,
        table: Vec<(String, usize)>,
        default_hot: usize,
    ) -> Arc<Self> {
        Self::configured(capacity, table, Some(default_hot))
    }
    pub fn text_only() -> Arc<Self> {
        Self::configured(0, Vec::new(), Some(0))
    }
    fn configured(
        capacity: u32,
        table: Vec<(String, usize)>,
        default_hot: Option<usize>,
    ) -> Arc<Self> {
        Arc::new(Self {
            table,
            default_hot,
            capacity: (capacity > 0).then_some(capacity),
            calls: Mutex::new(Vec::new()),
            image_inputs: Mutex::new(0),
        })
    }
    pub fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
    pub fn image_input_count(&self) -> usize {
        *self.image_inputs.lock().unwrap()
    }
}

#[async_trait]
impl EmbeddingProvider for MockEmbedder {
    fn id(&self) -> EmbeddingModelId {
        "mock/visual@4".to_owned()
    }
    fn dimensions(&self) -> u32 {
        4
    }
    fn max_batch(&self) -> usize {
        8
    }
    fn vision_capacity(&self) -> Option<u32> {
        self.capacity
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        self.calls.lock().unwrap().push(inputs.len());
        inputs
            .iter()
            .map(|input| {
                if input.image.is_some() {
                    *self.image_inputs.lock().unwrap() += 1;
                }
                let text = input.text.as_deref().ok_or_else(|| {
                    Error::Provider(ProviderError::new(self.id(), "no text context"))
                })?;
                let hot = self
                    .table
                    .iter()
                    .find(|(known, _)| {
                        // A picture's text also names its page.
                        known == text || (input.image.is_some() && is_page_of(text, known))
                    })
                    .map(|(_, hot)| *hot)
                    .or(self.default_hot)
                    .ok_or_else(|| {
                        Error::Provider(ProviderError::new(
                            self.id(),
                            format!("no vector for `{text}`"),
                        ))
                    })?;
                Ok(unit(hot))
            })
            .collect()
    }
}

/// Whether `text` is [`scan_page_text`](hiddengems_core::parse::scan_page_text) of the document
/// that `known` stands for.
pub fn is_page_of(text: &str, known: &str) -> bool {
    let of = known.strip_prefix("Scanned pages");
    of.is_some_and(|of| text.starts_with("Scanned page ") && text.ends_with(of))
}

/// The record that the ingest makes for a PDF.
pub fn pdf_record(document_id: &str, pdf: &[u8], name: &str) -> SourceRecord {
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

/// A pipeline with a char-chunking window large enough that fixture OCR pages stay
/// single chunks (the OCR split has dedicated tests), wired to `support`.
pub fn pipeline(
    store: Arc<Store>,
    embedder: Arc<MockEmbedder>,
    support: VisualPdfSupport,
) -> IndexPipeline {
    pipeline_with_window(store, embedder, support, 4096)
}

/// A pipeline with an explicit char-chunking window (the OCR-split tests use a small
/// one to force multi-chunk pages).
pub fn pipeline_with_window(
    store: Arc<Store>,
    embedder: Arc<MockEmbedder>,
    support: VisualPdfSupport,
    max_tokens_per_chunk: usize,
) -> IndexPipeline {
    IndexPipeline::new(
        store,
        embedder,
        Arc::new(hiddengems_core::chunk::CharChunker::new()),
        Box::new(NoThrottle),
        IndexOptions {
            max_tokens_per_chunk,
            chunk_overlap: 0,
            ..IndexOptions::default()
        },
    )
    .with_visual_pdf(support)
}

/// Embeds `query` and runs a vector search; returns (chunk text, score) pairs.
pub async fn search(store: &Store, embedder: &MockEmbedder, query: &str) -> Vec<(String, f32)> {
    let embedding = embedder
        .embed(&[EmbedInput {
            text: Some(query.to_owned()),
            image: None,
            audio: None,
            hint: TaskHint::Query,
            is_query: true,
        }])
        .await
        .unwrap()
        .remove(0);
    let mut query = SearchQuery::new(embedding);
    query.embedding_model_id = Some(embedder.id());
    store
        .search(&query)
        .unwrap()
        .into_iter()
        .map(|hit| (hit.chunk.text.clone(), hit.score))
        .collect()
}
