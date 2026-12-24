//! IDX-11 live-render check (`#[ignore]`-gated, like IDX-4's real-ONNX tests): runs
//! only when a real `libpdfium` is available (env `HG_TEST_PDFIUM`, the full library
//! filename or its containing directory) and, optionally, a real `tesseract` binary
//! (env `HG_TEST_TESSERACT`). Everything is skipped loudly when the env vars are
//! absent, so `cargo test` never requires native artifacts. Requires the `ocr`
//! feature (declared via `required-features` in `Cargo.toml`).

mod common;

use std::sync::{Arc, OnceLock};

use common::text_pdf;
use hiddengems_core::parse::pdf_visual::{PdfiumPageRenderer, TesseractCliOcr};
use hiddengems_core::parse::{OcrEngine, PageRender, PageRenderer};

const PAGE_TEXT: &str = "hiddengems visual pdf render probe page for idx 11";

// PDFium permits one binding per process, even when tests run sequentially.
fn renderer() -> &'static PdfiumPageRenderer {
    static RENDERER: OnceLock<PdfiumPageRenderer> = OnceLock::new();
    RENDERER.get_or_init(|| {
        let dylib = std::env::var("HG_TEST_PDFIUM").expect("set HG_TEST_PDFIUM");
        let env = |key: &str| (key == "HG_PDFIUM_PATH").then(|| dylib.clone());
        PdfiumPageRenderer::discover_with(&env, None, None).expect("the env candidate binds")
    })
}

#[test]
#[ignore = "needs HG_TEST_PDFIUM (a real libpdfium)"]
fn rejects_oversized_bitmaps_before_native_allocation() {
    let pdf = text_pdf(&[PAGE_TEXT]);
    let renders = renderer().render_pages(&pdf, &[1], 2400).unwrap();
    assert!(
        matches!(&renders[..], [PageRender::Failed { page: 1, message }]
            if message.contains("bitmap limits")),
        "{renders:?}"
    );
}

#[test]
#[ignore = "needs HG_TEST_PDFIUM (a real libpdfium) and optionally HG_TEST_TESSERACT"]
fn a_real_pdfium_renders_the_page_and_tesseract_reads_it() {
    let pdf = text_pdf(&[PAGE_TEXT]);
    let renders = renderer()
        .render_pages(&pdf, &[1], 150)
        .expect("the document opens and page 1 renders");
    let [render] = renders.as_slice() else {
        panic!("exactly one page requested");
    };
    let PageRender::Rendered(page) = render else {
        panic!("page 1 renders: {render:?}");
    };
    assert_eq!(page.page, 1);
    assert!(
        page.width > 0 && page.height > 0,
        "{}x{}",
        page.width,
        page.height
    );
    assert_eq!(page.mime, "image/png");
    assert!(
        page.bytes.starts_with(&[0x89, b'P', b'N', b'G']),
        "PNG magic: {} bytes",
        page.bytes.len()
    );
    let decoded = image::load_from_memory(&page.bytes).expect("the PNG decodes");
    assert_eq!(
        (decoded.width(), decoded.height()),
        (page.width, page.height)
    );

    // The OCR leg is optional: without a tesseract binary it is skipped, as it is at run
    // time, and the render assertions above still hold.
    let Some(tesseract) = std::env::var_os("HG_TEST_TESSERACT") else {
        eprintln!("HG_TEST_TESSERACT not set; skipping the OCR leg");
        return;
    };
    let ocr = TesseractCliOcr::new(std::path::PathBuf::from(tesseract));
    let text = ocr.recognize(&page.bytes, "eng").expect("tesseract runs");
    assert!(
        !text.trim().is_empty(),
        "clean 150-DPI Helvetica text is readable: {text:?}"
    );
}

/// Discovery honors an explicit path before anything else (unit-level, still needs a
/// real dylib to actually bind, hence the same gate).
#[test]
#[ignore = "needs HG_TEST_PDFIUM (a real libpdfium)"]
fn discovery_binds_the_env_path_first() {
    let pdf = text_pdf(&[PAGE_TEXT]);
    let renders = renderer().render_pages(&pdf, &[1], 72).unwrap();
    assert!(matches!(renders.first(), Some(PageRender::Rendered(_))));
}

/// Production discovery shares one process-wide renderer (concurrency follow-up): with
/// a real library installed, repeated `discover` calls return the SAME instance and it
/// renders, instead of re-binding (and possibly mis-reading) the library again.
#[test]
#[ignore = "needs HG_TEST_PDFIUM (a real libpdfium)"]
fn repeated_production_discovery_shares_one_renderer() {
    // Safety: the sibling tests in this binary read only HG_TEST_PDFIUM / HG_TEST_TESSERACT,
    // never the production env var being set here.
    let dylib = std::env::var("HG_TEST_PDFIUM").expect("set HG_TEST_PDFIUM");
    unsafe { std::env::set_var("HG_PDFIUM_PATH", &dylib) };
    let data_dir = std::env::temp_dir().join("hg-live-pdfium-shared-discovery");
    std::fs::create_dir_all(&data_dir).unwrap();

    let first = PdfiumPageRenderer::discover(&data_dir).expect("the env candidate binds");
    let second = PdfiumPageRenderer::discover(&data_dir).expect("the shared renderer persists");
    assert!(
        Arc::ptr_eq(&first, &second),
        "repeated production discovery must reuse one renderer"
    );
    let pdf = text_pdf(&[PAGE_TEXT]);
    let renders = first.render_pages(&pdf, &[1], 72).unwrap();
    assert!(matches!(renders.first(), Some(PageRender::Rendered(_))));
}
