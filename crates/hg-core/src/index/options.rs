//! Per-run indexing options (IDX-7), split out of the pipeline module so the pipeline
//! file stays focused on the run itself.

/// Options for one indexing run (480 tokens / 5 overlap, invariant 6; vision budget 768, the
/// largest one on the model card, IDX-9; render DPI and OCR language drive the visual-PDF
/// path, IDX-11).
#[derive(Clone, Debug)]
pub struct IndexOptions {
    pub rag_engine: String,
    pub max_tokens_per_chunk: usize,
    pub chunk_overlap: usize,
    /// Requested per-image vision-token budget; clamped to the provider's
    /// [`crate::contract::EmbeddingProvider::vision_capacity`] when image documents are
    /// indexed.
    pub vision_tokens_per_image: u32,
    /// DPI the visual-PDF path renders text-less pages at (IDX-11); pdfium scales the
    /// page by `dpi / 72`, so 150 ≈ 2x the PDF's native point size.
    pub pdf_render_dpi: u32,
    /// The tesseract language model the OCR fallback loads (`-l`, IDX-11).
    pub ocr_language: String,
}

impl Default for IndexOptions {
    fn default() -> Self {
        Self {
            rag_engine: crate::index::DEFAULT_RAG_ENGINE.to_owned(),
            max_tokens_per_chunk: crate::config::DEFAULT_MAX_TOKENS_PER_CHUNK,
            chunk_overlap: crate::config::DEFAULT_CHUNK_OVERLAP,
            vision_tokens_per_image: crate::config::DEFAULT_VISION_TOKENS_PER_IMAGE,
            pdf_render_dpi: crate::config::DEFAULT_PDF_RENDER_DPI,
            ocr_language: crate::config::DEFAULT_OCR_LANGUAGE.to_owned(),
        }
    }
}
