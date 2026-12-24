//! The OCR step of the visual-PDF path, one outcome per rendered page.

use std::sync::Arc;

use crate::parse::pdf_visual::{OcrEngine, RenderedPage};

/// What OCR produced for one rendered page.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum OcrOutcome {
    Text(String),
    /// The page recognized no text (or the engine found nothing to read).
    Empty,
    /// No engine is wired.
    Skipped,
    /// The engine failed for this page; recorded and skipped.
    Failed(String),
}

/// Recognizes text on every rendered page, in page order. Runs on a blocking worker
/// (`tokio::task::spawn_blocking` at the call site): tesseract is a child process and
/// pdfium a native call, and neither may occupy an async executor (concurrency
/// follow-up).
pub(super) fn run_ocr(
    ocr: Option<&Arc<dyn OcrEngine>>,
    rendered: &[RenderedPage],
    language: &str,
    name: &str,
) -> Vec<OcrOutcome> {
    let Some(engine) = ocr else {
        tracing::info!(
            target: "index",
            "Did not read text from {name}: tesseract is not available"
        );
        return vec![OcrOutcome::Skipped; rendered.len()];
    };
    rendered
        .iter()
        .map(|page| match engine.recognize(&page.bytes, language) {
            Ok(text) if text.trim().is_empty() => {
                tracing::debug!(
                    target: "index",
                    "Did not read text from {name}, page {}: there is none",
                    page.page
                );
                OcrOutcome::Empty
            }
            Ok(text) => OcrOutcome::Text(text),
            Err(error) => {
                tracing::warn!(
                    target: "index",
                    "Did not read text from {name}, page {}: {error}",
                    page.page
                );
                OcrOutcome::Failed(error.to_string())
            }
        })
        .collect()
}
