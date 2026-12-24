//! The indexing pipeline (IDX-7): hash-skip, chunk, batch-embed (throttled), and the
//! delete-then-insert store write, all per document with per-document errors.
//!
//! Steps for `index_document` (invariant 7):
//! 1. sha256 of the canonical content bytes; a matching `doc_state` row (same hash AND
//!    same embedding model, cut the same way) skips everything — zero embed calls.
//! 2. otherwise: `Store::replace_document` swaps the chunks under one transaction
//!    (invariant 7); FTS follows via the IDX-1 triggers.
//! 3. per-document chunk params ride on `doc_state` (invariant 6).
//! 4. batches honor the provider's `max_batch`, with the [`ThrottlePolicy`] between
//!    them ([`crate::index::throttler`]).
//!
//! Parsing happens before the pipeline: callers hand over a [`SourceRecord`] whose
//! `content` is the extracted text (the CLI's ingest step, IDX-8).

mod freshness;
pub(crate) use freshness::blocking;
pub mod image;
pub mod options;
pub mod report;
pub mod throttler;
pub mod visual_pdf;

pub use freshness::{hex_digest, hex_digest_of, hex_digest_of_file, vision_fingerprint};
pub use options::IndexOptions;
pub use report::{DocumentResult, IndexReport, IndexStatus, SkipReason};
pub use throttler::{CooldownPolicy, NoThrottle, ThrottlePolicy};
pub use visual_pdf::VisualPdfSupport;

use std::sync::Arc;

use crate::contract::{
    Chunk, ChunkKind, EmbedInput, EmbeddingProvider, SourceRecord, SourceType, TaskHint,
    UNASSIGNED_CHUNK_ID,
};
use crate::error::Result;
use crate::store::Store;

/// The rag-engine half of the `doc_state` key when no explicit engine is configured.
pub const DEFAULT_RAG_ENGINE: &str = "default";
/// The `doc_state.format_version` recorded for the P1 pipeline.
pub const FORMAT_VERSION: i64 = 1;

/// The pipeline: chunker + embedder + store + throttle policy (+ the optional
/// visual-PDF engines, IDX-11).
pub struct IndexPipeline {
    store: Arc<Store>,
    embedder: Arc<dyn EmbeddingProvider>,
    chunker: Arc<dyn crate::contract::Chunker>,
    throttle: Box<dyn ThrottlePolicy>,
    options: IndexOptions,
    visual_pdf: VisualPdfSupport,
}

impl IndexPipeline {
    /// A pipeline with the given policy and options. Visual PDFs take the IDX-10 skip
    /// path until [`Self::with_visual_pdf`] wires renderer/OCR engines in.
    pub fn new(
        store: Arc<Store>,
        embedder: Arc<dyn EmbeddingProvider>,
        chunker: Arc<dyn crate::contract::Chunker>,
        throttle: Box<dyn ThrottlePolicy>,
        options: IndexOptions,
    ) -> Self {
        Self {
            store,
            embedder,
            chunker,
            throttle,
            options,
            visual_pdf: VisualPdfSupport::default(),
        }
    }

    /// Wires the visual-PDF engines (IDX-11): a [`PageRenderer`] and optionally an
    /// [`crate::parse::OcrEngine`] (real pdfium/tesseract under the `ocr` feature,
    /// fakes in tests). Without this call the pipeline never renders.
    pub fn with_visual_pdf(mut self, support: VisualPdfSupport) -> Self {
        self.visual_pdf = support;
        self
    }

    /// The embedding space this pipeline writes (invariant 1); shown by `hgem status`.
    pub fn embedding_model_id(&self) -> String {
        self.embedder.id()
    }

    /// Indexes one document. The document's own failure does not propagate past this
    /// method's `Result` — it becomes [`IndexStatus::Failed`] — so multi-document runs
    /// continue.
    pub async fn index_document(&self, record: &SourceRecord) -> Result<DocumentResult> {
        self.index_document_with_uri(record, None).await
    }

    /// [`Self::index_document`] with the ingest dedup token (concurrency follow-up;
    /// not in spec 20): `Some((canonical_uri, uri_content_hash))` records the
    /// `file_locations` mapping in the SAME transaction as every document write this
    /// run performs, so the URI can never name a source/chunk state it does not
    /// describe. A run that ends in [`IndexStatus::Failed`] commits nothing (the
    /// store write is the last step), so the mapping is untouched exactly when the
    /// document is.
    pub async fn index_document_with_uri(
        &self,
        record: &SourceRecord,
        file_location: Option<(&str, &str)>,
    ) -> Result<DocumentResult> {
        let document_id = record.document_id.clone();
        match self.try_index_document(record, file_location).await {
            Ok(status) => Ok(DocumentResult {
                document_id,
                status,
            }),
            Err(error) => Ok(DocumentResult {
                document_id,
                status: IndexStatus::Failed {
                    message: error.to_string(),
                },
            }),
        }
    }

    /// Indexes many documents, continuing past individual failures (spec 21 IDX-7 step 5).
    pub async fn index_documents(&self, records: &[SourceRecord]) -> IndexReport {
        let mut results = Vec::with_capacity(records.len());
        for record in records {
            results.push(
                self.index_document(record)
                    .await
                    .expect("per-document errors are captured"),
            );
        }
        IndexReport { results }
    }

    /// What the chunk limit counts, see [`Chunker::unit`]. (not in spec 20)
    pub fn chunk_unit(&self) -> &'static str {
        self.chunker.unit()
    }

    /// [`Self::index_document_with_uri`] for callers that need the error itself, not its
    /// text. (not in spec 20)
    pub async fn try_index_document(
        &self,
        record: &SourceRecord,
        file_location: Option<(&str, &str)>,
    ) -> Result<IndexStatus> {
        self.try_index_document_with_images(record, &[], file_location)
            .await
    }

    /// Like [`Self::try_index_document`], also embedding raster images extracted from a
    /// container document (DOCX/PPTX/XLSX/ODF/EPUB/EML/ZIP) when the embedder has a vision
    /// encoder. (not in spec 20)
    pub async fn try_index_document_with_images(
        &self,
        record: &SourceRecord,
        embedded_images: &[crate::contract::ImageAsset],
        file_location: Option<(&str, &str)>,
    ) -> Result<IndexStatus> {
        let mut content_hash = self.payload_hash(record, embedded_images);
        let mut file_location = file_location;
        let model_id = self.embedder.id();

        // Hash skip (invariant 7): same bytes, same model, same chunk params -> no-op.
        let existing_state = {
            let (store, doc_id, rag_engine) = (
                Arc::clone(&self.store),
                record.document_id.clone(),
                self.options.rag_engine.clone(),
            );
            blocking(move || store.doc_state(&doc_id, &rag_engine)).await?
        };
        if let Some(state) = existing_state
            && state.content_hash == content_hash
            && self.settings_match(&state)
        {
            tracing::debug!(
                target: "index",
                document_id = %record.document_id,
                "[IndexPipeline] content unchanged for {model_id}; skipping re-embed"
            );
            if let Some(name) = record.document_name.clone() {
                let (store, id) = (Arc::clone(&self.store), record.document_id.clone());
                blocking(move || store.rename_source(&id, &name)).await?;
            }
            return Ok(IndexStatus::Skipped {
                reason: SkipReason::ContentUnchanged,
            });
        }

        let mut state = self.new_state(record, &content_hash)?;

        // Image documents (IDX-9): exactly one chunk — the cleaned filename as text
        // (default, text-only provider) or the whole image embedded by a
        // vision-capable provider with the budget clamped to its capacity.
        // The generic text chunker does not run, so the filename text is never
        // duplicated. Keyed on `SourceType::Image`, so PDF documents (which also come
        // with their bytes, IDX-10) stay on the text path.
        if record.image.is_some() && record.source_type == SourceType::Image {
            self.check_space_async(&record.document_id).await?;
            let chunk_rows = image::index_image_document(
                self.embedder.as_ref(),
                record,
                self.options.vision_tokens_per_image,
            )
            .await?;
            throttler::pause(self.throttle.after_batch(0, 1)).await;
            state.chunker = Some(freshness::WHOLE.to_owned());
            let chunks = chunk_rows.len();
            self.commit_doc(record, &content_hash, chunk_rows, state, file_location)
                .await?;
            return Ok(IndexStatus::Indexed {
                chunks,
                embed_calls: 1,
            });
        }

        // Chunk with the per-document params (invariant 6).
        let pieces = {
            let (chunker, text) = (Arc::clone(&self.chunker), record.content.clone());
            let (max_t, overlap) = (
                self.options.max_tokens_per_chunk,
                self.options.chunk_overlap,
            );
            blocking(move || Ok(chunker.chunk(&text, max_t, overlap))).await?
        };
        let ordinal_base = u32::try_from(pieces.len()).map_err(|_| {
            crate::error::StoreError::InvalidWrite("chunk ordinal exceeds u32::MAX".into())
        })?;

        // Visual PDF path (IDX-11): render the text-less pages the text path excluded
        // (parse/pdf.rs) into prefix/OCR/image chunks. Nothing runs here until a
        // renderer is wired (`with_visual_pdf`); then visual rows take the ordinals
        // after the text pages, deterministically.
        let mut visual_rows = Vec::new();
        let mut embed_calls = 0usize;
        let uri_retry_hash;
        if record.source_type == SourceType::Pdf
            && record.image.is_some()
            && !self.visual_pdf.is_empty()
        {
            self.check_space_async(&record.document_id).await?;
            let visual = visual_pdf::build_and_embed_chunks(
                self.embedder.as_ref(),
                self.throttle.as_ref(),
                self.chunker.as_ref(),
                record,
                &self.visual_pdf,
                &self.options,
                ordinal_base,
            )
            .await?;
            visual_rows = visual.rows;
            embed_calls += visual.embed_calls;
            if visual.ocr_incomplete {
                // Neither skip check may match next time, or the page stays lost.
                content_hash = freshness::retry_hash(&content_hash);
                state.content_hash.clone_from(&content_hash);
                if let Some((uri, hash)) = file_location {
                    uri_retry_hash = freshness::retry_hash(hash);
                    file_location = Some((uri, uri_retry_hash.as_str()));
                }
            }
        }

        let mut embedded_rows = Vec::new();
        if record.source_type != SourceType::Image
            && record.source_type != SourceType::Pdf
            && !embedded_images.is_empty()
            && self.embedder.vision_capacity().is_some()
        {
            self.check_space_async(&record.document_id).await?;
            let (rows, calls) = image::index_embedded_images(
                self.embedder.as_ref(),
                self.throttle.as_ref(),
                record,
                embedded_images,
                self.options.vision_tokens_per_image,
                ordinal_base,
            )
            .await?;
            embedded_rows = rows;
            embed_calls += calls;
        }
        let total_chunks = pieces.len();
        if total_chunks == 0 && visual_rows.is_empty() && embedded_rows.is_empty() {
            // A document without text is not an error, and its state is recorded so that
            // re-ingest does not retry forever. A PDF with no text pages is exactly that case
            // when nothing drew them: `parse/pdf.rs` routed every page to the render path, and
            // there is no renderer (or it failed).
            let reason = if record.source_type == SourceType::Pdf {
                SkipReason::NoTextInPdf
            } else {
                SkipReason::NoText
            };
            self.commit_doc(record, &content_hash, Vec::new(), state, file_location)
                .await?;
            return Ok(IndexStatus::Skipped { reason });
        }

        // Embed the text chunks in batches, throttling between them (the visual rows
        // above were already embedded by the visual path).
        let mut chunk_rows: Vec<Chunk> = Vec::with_capacity(total_chunks + visual_rows.len());
        if total_chunks > 0 {
            self.check_space_async(&record.document_id).await?;
            let mut embeddings = Vec::with_capacity(total_chunks);
            let max_batch = self.embedder.max_batch().max(1);
            for (batch_index, batch) in pieces.chunks(max_batch).enumerate() {
                let inputs: Vec<EmbedInput> = batch
                    .iter()
                    .map(|text| EmbedInput {
                        text: Some(text.clone()),
                        image: None,
                        audio: None,
                        hint: TaskHint::Document,
                        is_query: false,
                    })
                    .collect();
                let vectors = self.embedder.embed(&inputs).await.map_err(|error| {
                    report::wrap_embed_error(error, self.embedder.id(), batch_index)
                })?;
                if vectors.len() != batch.len() {
                    return Err(crate::error::Error::Provider(
                        crate::error::ProviderError::new(
                            self.embedder.id(),
                            format!(
                                "batch {batch_index}: {} vectors for {} inputs",
                                vectors.len(),
                                batch.len()
                            ),
                        ),
                    ));
                }
                embeddings.extend(vectors);
                embed_calls += 1;
                throttler::pause(self.throttle.after_batch(batch_index, batch.len())).await;
            }

            chunk_rows.extend(
                pieces
                    .into_iter()
                    .zip(embeddings)
                    .enumerate()
                    .map(|(ordinal, (text, embedding))| {
                        let ordinal_u32 = u32::try_from(ordinal).map_err(|_| {
                            crate::error::StoreError::InvalidWrite(
                                "chunk ordinal exceeds u32::MAX".into(),
                            )
                        })?;
                        Ok(Chunk {
                            chunk_id: UNASSIGNED_CHUNK_ID,
                            document_id: record.document_id.clone(),
                            ordinal: ordinal_u32,
                            text,
                            embedding,
                            kind: ChunkKind::Text,
                            metadata: serde_json::json!({ "ordinal": ordinal }),
                            expires_at: None,
                            embedding_model_id: model_id.clone(),
                        })
                    })
                    .collect::<Result<Vec<_>>>()?,
            );
        }
        chunk_rows.extend(visual_rows);
        chunk_rows.extend(embedded_rows);
        let chunks_written = chunk_rows.len();

        // Delete-then-insert under one transaction (invariant 7); FTS follows via
        // triggers, and the ingest URI mapping (when given) commits with it.
        self.commit_doc(record, &content_hash, chunk_rows, state, file_location)
            .await?;
        Ok(IndexStatus::Indexed {
            chunks: chunks_written,
            embed_calls,
        })
    }
}

#[cfg(test)]
mod tests;
