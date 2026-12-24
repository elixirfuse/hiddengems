//! Visual-PDF pipeline wiring (IDX-11): renders the pages the IDX-10 text path routed
//! out (`parse::pdf_visual`) and turns them into chunk rows:
//!
//! * one text chunk per document with its name ([`scan_text`]), which puts a scanned PDF
//!   into the shared embedding space with the default text-only embedder (invariant 1). Left
//!   out when the pages themselves are embedded: text scores higher than pictures, so the
//!   names of unrelated files took most of the first five results;
//! * one text chunk per page whose OCR produced text, after [`OCR_MARKER`] (page-scoped,
//!   alongside the name chunk; pages longer than the configured chunk window split into
//!   several chunks, the marker riding the first, the page number on every piece);
//! * one [`ChunkKind::Image`] chunk per rendered page when the provider reports
//!   [`vision_capacity`](crate::contract::EmbeddingProvider::vision_capacity), with
//!   [`scan_page_text`] as the `EmbedInput.text` context and the budget clamped to capacity
//!   like IDX-9;
//! * a log line and metadata when OCR is unavailable or empty.
//!
//! Rendered page bytes are derived artifacts: they live only for the duration of the
//! embed. The store keeps neither them nor the PDF, and a re-index reads the file again.
//! Without a renderer the pipeline
//! keeps the IDX-10 skip marker untouched (graceful, never an error).

use std::sync::Arc;

use crate::contract::{Chunk, EmbeddingProvider, SourceRecord};
use crate::error::{Error, Result};
use crate::index::throttler::ThrottlePolicy;
use crate::parse::pdf_visual::{
    BATCH_PAGES, MAX_PAGES, OCR_MARKER, OcrEngine, PageRender, PageRenderer, RenderBudget,
    RenderedPage, scan_page_text, scan_text, visual_pdf_pages,
};

use ocr::{OcrOutcome, run_ocr};

/// The engines one pipeline may use for visual PDFs. Both default to `None`: the
/// IDX-10 skip-marker behavior is preserved unless a caller wires real (or fake)
/// engines in via [`super::IndexPipeline::with_visual_pdf`].
#[derive(Clone, Default)]
pub struct VisualPdfSupport {
    /// Renders text-less pages; absent means visual pages never render.
    pub renderer: Option<Arc<dyn PageRenderer>>,
    /// Recognizes text in rendered pages; absent means OCR is skipped (never fatal).
    pub ocr: Option<Arc<dyn OcrEngine>>,
}

impl VisualPdfSupport {
    /// Both engines present.
    pub fn new(renderer: Arc<dyn PageRenderer>, ocr: Option<Arc<dyn OcrEngine>>) -> Self {
        Self {
            renderer: Some(renderer),
            ocr,
        }
    }

    /// `true` when no renderer is wired (nothing can render, so no visual path).
    pub fn is_empty(&self) -> bool {
        self.renderer.is_none()
    }

    /// Stable fingerprint of the visual-PDF extraction capability: renderer/OCR
    /// availability plus the render DPI and OCR language. The pipeline folds this into
    /// the payload hash it skip-checks and `hgem ingest` folds it into the
    /// `file_locations` hash (review finding 6): an unchanged scanned PDF that once
    /// indexed zero chunks (no renderer installed) must re-index once OCR is enabled,
    /// and a third unchanged run skips again. Chosen over persisting a capability
    /// column in `doc_state` because it reuses both existing skip checks with no
    /// schema or `DocState` change.
    pub fn capability_fingerprint(&self, dpi: u32, ocr_language: &str) -> String {
        format!(
            "visual-pdf/renderer={};ocr={};dpi={dpi};ocr_language={ocr_language}",
            self.renderer.is_some(),
            self.ocr.is_some(),
        )
    }
}

/// One chunk spec before its embedding exists.
struct ChunkSpec {
    text: String,
    image: Option<Vec<u8>>,
    kind: SpecKind,
    metadata: serde_json::Value,
}

enum SpecKind {
    Text,
    Image { vision_tokens: u32 },
}

/// The visual-PDF document name: the record's name, else "document".
fn document_name(record: &SourceRecord) -> &str {
    record
        .document_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("document")
}

/// Moves one blocking step (finding the pages, native render, OCR child) onto tokio's bounded blocking
/// pool. A panic inside the step surfaces as a per-document error, never as a wedged
/// executor. (not in spec 20)
async fn on_blocking_worker<T: Send + 'static>(
    step: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(step).await.map_err(|error| {
        Error::Provider(crate::error::ProviderError::new(
            "visual-pdf",
            format!("blocking worker: {error}"),
        ))
    })
}

/// `serde_json` array of the page numbers.
fn pages_json(pages: impl IntoIterator<Item = usize>) -> serde_json::Value {
    serde_json::Value::Array(pages.into_iter().map(serde_json::Value::from).collect())
}

/// Assembles the chunk specs from the render + OCR results (pure; unit-tested without
/// any engine). Order: the document prefix chunk first, unless pictures are embedded, then per rendered page the
/// OCR chunk(s) (when text came back) and the image chunk (when the provider is
/// vision-capable) — deterministic for identical inputs.
///
/// OCR text is split with the configured chunker (review finding 7): a full page used
/// to ride one embedder input regardless of the chunk settings, so the local
/// embedder truncated long OCR output and its tail became unsearchable. The
/// [`OCR_MARKER`] rides the FIRST piece of the page only
/// (one marker per page, like the single-chunk layout it replaces), later pieces keep
/// the page number in their metadata, so retrievable continuity holds.
fn assemble_specs(
    name: &str,
    rendered: &[&RenderedPage],
    ocr: &[OcrOutcome],
    vision: Option<u32>,
    chunker: &dyn crate::contract::Chunker,
    options: &super::IndexOptions,
) -> Vec<ChunkSpec> {
    let budget = options.vision_tokens_per_image;
    let max_tokens_per_chunk = options.max_tokens_per_chunk;
    let chunk_overlap = options.chunk_overlap;
    let any_text = ocr
        .iter()
        .any(|outcome| matches!(outcome, OcrOutcome::Text(_) | OcrOutcome::Empty));
    let ocr_state = if any_text {
        // OCR ran (text or a verified-empty page): the marker state stays "ok".
        "ok"
    } else if !ocr.is_empty() && ocr.iter().all(|outcome| *outcome == OcrOutcome::Skipped) {
        "skipped"
    } else {
        "failed"
    };

    let mut specs = Vec::new();
    if vision.is_none() {
        specs.push(ChunkSpec {
            text: scan_text(name),
            image: None,
            kind: SpecKind::Text,
            metadata: serde_json::json!({
                "visual_pdf": true,
                "document_name": name,
                "pages": pages_json(rendered.iter().map(|page| page.page)),
                "ocr": ocr_state,
            }),
        });
    }

    let mut vision_tokens = 0;
    if let Some(capacity) = vision {
        vision_tokens = budget.min(capacity);
        if budget > capacity {
            tracing::debug!(
                target: "index",
                "vision_tokens_per_image is {budget}, but the model takes at most {capacity}; \
                 using that"
            );
        }
    }

    for (index, page) in rendered.iter().enumerate() {
        if let OcrOutcome::Text(text) = &ocr[index] {
            let pieces = chunker.chunk(text, max_tokens_per_chunk, chunk_overlap);
            let parts = pieces.len().max(1);
            for (part, piece) in pieces.into_iter().enumerate() {
                let text = if part == 0 {
                    format!("{OCR_MARKER}\n{piece}")
                } else {
                    piece
                };
                specs.push(ChunkSpec {
                    text,
                    image: None,
                    kind: SpecKind::Text,
                    metadata: serde_json::json!({
                        "visual_pdf": true,
                        "page": page.page,
                        "ocr": true,
                        "ocr_part": part,
                        "ocr_parts": parts,
                    }),
                });
            }
        }
        if vision.is_some() {
            specs.push(ChunkSpec {
                // All there is to show for a hit: a picture has no words to quote.
                text: scan_page_text(name, page.page),
                image: Some(page.bytes.clone()),
                kind: SpecKind::Image { vision_tokens },
                metadata: serde_json::json!({
                    "visual_pdf": true,
                    "page": page.page,
                    "image": true,
                    "vision_embedded": true,
                    "vision_tokens": vision_tokens,
                    "width": page.width,
                    "height": page.height,
                }),
            });
        }
    }
    specs
}

/// What the visual path produced for one record.
#[derive(Default)]
pub(super) struct VisualChunks {
    /// Ordinals count up from the caller's `ordinal_base`.
    pub rows: Vec<Chunk>,
    pub embed_calls: usize,
    /// The OCR engine failed on some page, so text is missing that a retry may find.
    pub ocr_incomplete: bool,
}

/// The visual-PDF path for one record: renders the plan's pages, runs OCR, assembles
/// and embeds the chunk rows. An empty row list means nothing rendered (no visual pages,
/// or the document could not be opened) — the caller keeps the IDX-10 skip behavior.
pub(super) async fn build_and_embed_chunks(
    embedder: &dyn EmbeddingProvider,
    throttle: &dyn ThrottlePolicy,
    chunker: &dyn crate::contract::Chunker,
    record: &SourceRecord,
    support: &VisualPdfSupport,
    options: &super::IndexOptions,
    ordinal_base: u32,
) -> Result<VisualChunks> {
    // The callers gate on `image.is_some()`; the loud refusal stays for direct calls.
    let Some(pdf) = record.image.as_deref() else {
        return Err(Error::Store(crate::error::StoreError::InvalidWrite(
            format!(
                "document `{}` comes without PDF bytes to render",
                record.document_id
            ),
        )));
    };

    // The workers need 'static closures: the PDF bytes are shared by Arc (one copy per
    // document), the pixel budget below rides a mutex across batches.
    let pdf_bytes = Arc::new(pdf.to_vec());
    let pages = {
        // This reads the text of every page again, which takes as long as the first time.
        let pdf = Arc::clone(&pdf_bytes);
        on_blocking_worker(move || visual_pdf_pages(&pdf)).await?
    };
    if pages.is_empty() {
        return Ok(VisualChunks::default());
    }
    // Text pages and the scanned pages that fit are worth keeping, so a document over a
    // limit loses its last pages instead of failing.
    let allowed = &pages[..pages.len().min(MAX_PAGES)];
    let renderer = Arc::clone(support.renderer.as_ref().expect("caller gates on renderer"));
    let budget = Arc::new(std::sync::Mutex::new(RenderBudget::new(allowed.len())?));
    let mut rows: Vec<Chunk> = Vec::new();
    let mut calls = 0;
    let mut ocr_incomplete = false;
    let mut successful = Vec::new();
    let mut attempted = 0;
    let name = document_name(record);
    let named = embedder.vision_capacity().is_none();
    for batch in allowed.chunks(BATCH_PAGES) {
        let exhausted = budget
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .exhausted();
        if exhausted {
            break;
        }
        attempted += batch.len();
        let renders = {
            let pdf = Arc::clone(&pdf_bytes);
            let renderer = Arc::clone(&renderer);
            let budget = Arc::clone(&budget);
            let batch: Vec<usize> = batch.to_vec();
            let dpi = options.pdf_render_dpi;
            on_blocking_worker(move || {
                let mut budget = budget
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                renderer.render_bounded(&pdf, &batch, dpi, &mut budget)
            })
            .await?
        };
        let renders = match renders {
            Ok(renders) => renders,
            Err(error) if !rows.is_empty() => return Err(error),
            Err(error) => {
                tracing::warn!(target: "index", "visual pdf render unavailable: {error}");
                return Ok(VisualChunks::default());
            }
        };
        let rendered: Vec<_> = renders
            .iter()
            .filter_map(|render| match render {
                PageRender::Rendered(page) => Some(page),
                PageRender::Failed { page, message } => {
                    tracing::warn!(target: "index", "page {page} not rendered: {message}");
                    None
                }
            })
            .collect();
        if rendered.is_empty() {
            continue;
        }
        successful.extend(rendered.iter().map(|page| page.page));
        let outcomes = {
            let ocr = support.ocr.clone();
            let rendered: Vec<RenderedPage> = rendered.iter().copied().cloned().collect();
            let language = options.ocr_language.clone();
            let name = name.to_owned();
            on_blocking_worker(move || run_ocr(ocr.as_ref(), &rendered, &language, &name)).await?
        };
        ocr_incomplete |= outcomes
            .iter()
            .any(|outcome| matches!(outcome, OcrOutcome::Failed(_)));
        let mut specs = assemble_specs(
            name,
            &rendered,
            &outcomes,
            embedder.vision_capacity(),
            chunker,
            options,
        );
        // Only the first successful batch owns the document prefix.
        if named && let Some(prefix) = rows.first_mut() {
            let duplicate = specs.remove(0);
            if duplicate.metadata["ocr"] == "ok" {
                prefix.metadata["ocr"] = serde_json::json!("ok");
            }
        }
        let start = u32::try_from(rows.len())
            .ok()
            .and_then(|n| ordinal_base.checked_add(n))
            .ok_or_else(|| {
                crate::error::StoreError::InvalidWrite("visual PDF ordinal overflow".into())
            })?;
        rows.extend(embed::rows(specs, embedder, throttle, record, start, &mut calls).await?);
    }
    if let Some(first) = pages.get(attempted) {
        tracing::warn!(
            target: "index",
            "`{name}`: {} scanned pages from page {first} on were not read, because the document \
             is over the limit of {MAX_PAGES} scanned pages or 512 megapixels (a lower \
             `pdf_render_dpi` fits more pages)",
            pages.len() - attempted
        );
    }
    if named && let Some(prefix) = rows.first_mut() {
        prefix.metadata["pages"] = pages_json(successful);
    }
    Ok(VisualChunks {
        rows,
        embed_calls: calls,
        ocr_incomplete,
    })
}

mod embed;
mod ocr;

#[cfg(test)]
mod tests;
