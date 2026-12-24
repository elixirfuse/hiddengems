//! Visual-PDF render path (IDX-11): turns the text-less pages [`crate::parse::pdf`]
//! routed out of the text path into pictures, which are embedded, read by OCR, or both:
//!
//! * [`PageRenderer`] / [`OcrEngine`] are the injectable seam: the real engines
//!   ([`pdfium`] / [`tesseract`]) live behind the `ocr` cargo feature and degrade to
//!   graceful runtime skips when their dylib/binary is missing, while tests inject
//!   fakes — nothing here needs a native library to compile or test.
//! * [`scan_text`], [`scan_page_text`] and [`OCR_MARKER`] are the words that stand for a scan
//!   in the index; [`visual_pdf_pages`] derives the routing plan from the PDF's bytes with
//!   the IDX-10 classifier (deterministic, same heuristic).
//!
//! Chunk production and pipeline wiring live in [`crate::index::visual_pdf`].

/// The pdfium page renderer: the real [`PageRenderer`] (feature `ocr`). pdfium-render
/// compiles from pre-generated bindings and loads `libpdfium` dynamically at runtime,
/// so this module adds no native build or link-time dependency.
#[cfg(feature = "ocr")]
pub mod pdfium;

/// Draws pages without any other library (feature `pdf-pages`).
#[cfg(feature = "pdf-pages")]
pub mod rust;

/// The tesseract CLI OCR engine: the real [`OcrEngine`] (feature `ocr`). A subprocess
/// around the `tesseract` binary, so nothing native is linked into hiddengems.
#[cfg(feature = "ocr")]
pub mod tesseract;

#[cfg(feature = "ocr")]
pub use pdfium::PdfiumPageRenderer;
#[cfg(feature = "ocr")]
pub use tesseract::TesseractCliOcr;

#[cfg(feature = "pdf-pages")]
pub use rust::RustPageRenderer;

mod budget;
pub use budget::RenderBudget;
pub(crate) use budget::{BATCH_PAGES, MAX_PAGES};

use crate::error::Result;

/// Stands for a scanned PDF in the index when nothing looks at its pages: it can be found by
/// its name.
pub fn scan_text(document_name: &str) -> String {
    format!("Scanned pages of {document_name}")
}

/// Shown for a page that was found by what it looks like.
pub fn scan_page_text(document_name: &str, page: usize) -> String {
    format!("Scanned page {page} of {document_name}")
}

/// Stands before the text that tesseract read from a page, because it can hold mistakes that
/// the scan does not.
pub const OCR_MARKER: &str = "Text read from the scan:";

/// One rendered page: PNG bytes plus pixel dimensions.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedPage {
    /// 1-based page number.
    pub page: usize,
    pub width: u32,
    pub height: u32,
    /// Encoded PNG bytes.
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

impl RenderedPage {
    /// Encodes `rgb`, three bytes per pixel from the top left.
    pub fn from_rgb(
        page: usize,
        width: u32,
        height: u32,
        rgb: Vec<u8>,
    ) -> std::result::Result<Self, String> {
        let canvas = image::RgbImage::from_raw(width, height, rgb)
            .ok_or_else(|| format!("bitmap {width}x{height}: buffer length mismatch"))?;
        let mut png = std::io::Cursor::new(Vec::new());
        canvas
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|error| format!("png encode: {error}"))?;
        Ok(Self {
            page,
            width,
            height,
            bytes: png.into_inner(),
            mime: "image/png",
        })
    }
}

/// One page's render outcome, in the order the caller requested the pages.
#[derive(Clone, Debug, PartialEq)]
pub enum PageRender {
    Rendered(RenderedPage),
    /// This page could not be rendered; the rest of the document still can.
    Failed {
        page: usize,
        message: String,
    },
}

/// Renders pages of one PDF document. Implementations load the document once per call
/// and are expected to be cheap to construct. (not in spec 20)
pub trait PageRenderer: Send + Sync {
    /// Renders the given 1-based `pages` of `pdf` at `dpi`.
    ///
    /// `Err` means the document could not be opened at all; `Ok` returns one
    /// [`PageRender`] per requested page, in request order, with per-page failures
    /// reported as [`PageRender::Failed`] so one bad page never sinks the document.
    fn render_pages(&self, pdf: &[u8], pages: &[usize], dpi: u32) -> Result<Vec<PageRender>>;

    /// Existing custom renderers are checked on return. Native implementations
    /// override this method to reserve pixels before allocation. A page over a limit is
    /// [`PageRender::Failed`], like any other page that cannot be rendered.
    fn render_bounded(
        &self,
        pdf: &[u8],
        pages: &[usize],
        dpi: u32,
        budget: &mut RenderBudget,
    ) -> Result<Vec<PageRender>> {
        let mut renders = self.render_pages(pdf, pages, dpi)?;
        for render in &mut renders {
            if let PageRender::Rendered(page) = render
                && let Err(error) = budget.reserve(page.width, page.height)
            {
                *render = PageRender::Failed {
                    page: page.page,
                    message: error.to_string(),
                };
            }
        }
        Ok(renders)
    }
}

/// Recognizes text in a rendered page image (PNG bytes). (not in spec 20)
pub trait OcrEngine: Send + Sync {
    /// The recognized text; empty when the page holds none. `Err` is a per-page
    /// failure the caller records and skips.
    fn recognize(&self, png: &[u8], language: &str) -> Result<String>;
}

/// Re-derives the visual pages of `pdf` with the IDX-10 classifier
/// ([`crate::parse::pdf::classify_pages`] over a fresh per-page extraction). The parse
/// step that classified the document is gone by index time — the routing contract is
/// the classifier itself, so re-running it over the stored bytes yields the identical
/// page list (deterministic). Extraction or classification failures yield an empty
/// list: the caller then keeps the IDX-10 skip-marker behavior (never an error).
pub fn visual_pdf_pages(pdf: &[u8]) -> Vec<usize> {
    let pages = match crate::parse::pdf_guard::extract_pages(pdf, "stored pdf") {
        Ok(pages) => pages,
        Err(error) => {
            tracing::warn!(target: "index", %error, "visual page re-classification failed; no pages render");
            return Vec::new();
        }
    };
    crate::parse::pdf::classify_pages(&pages)
        .into_iter()
        .filter(|page| page.kind == crate::parse::pdf::PdfPageKind::Visual)
        .map(|page| page.number)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_pdf_derives_no_visual_pages() {
        // A page with real prose stays on the text path; only the classifier's
        // verdict matters here (fixture-level coverage lives in the integration tests).
        assert_eq!(visual_pdf_pages(b"not a pdf at all"), Vec::<usize>::new());
    }
}
