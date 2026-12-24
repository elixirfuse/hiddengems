//! The real [`PageRenderer`]: pdfium via `pdfium-render` (IDX-11, feature `ocr`).
//!
//! pdfium is never linked: `pdfium-render` ships pre-generated FFI bindings and loads
//! the platform pdfium library through `libloading` at runtime, so this module builds
//! on machines without any native artifact and renders only when a `libpdfium` exists.
//! Discovery follows the order of the ORT dylib (roadmap
//! §2: "env -> `<data_dir>/lib` -> beside the binary -> system path"):
//!
//! 1. `HG_PDFIUM_PATH` (tests / bundled layouts), then `PDFIUM_PATH`;
//! 2. `<data_dir>/lib/<platform pdfium name>`;
//! 3. the directory of the running binary;
//! 4. the OS library path (`bind_to_system_library`).
//!
//! When every step fails, [`discover`] returns `None`: the pipeline keeps the IDX-10
//! "visual pdf: no text pages" skip behavior (log + skip, never an error).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pdfium_render::prelude::*;

use super::{PageRender, PageRenderer, RenderBudget, RenderedPage};
use crate::error::{Error, ParseError, ParseErrorKind, Result};

/// Env vars consulted first by [`discover`] (the `HG_`-prefixed one wins).
pub const ENV_PDFIUM_HG: &str = "HG_PDFIUM_PATH";
pub const ENV_PDFIUM: &str = "PDFIUM_PATH";

/// The process-wide renderer. pdfium must be bound exactly once per process:
/// pdfium-render installs whichever bindings first reach `Pdfium::new` into its own
/// global registry and silently keeps them for every later `Pdfium`, so a second
/// discovery that re-bound the library would either run on the first library's
/// bindings or be misread as absent — which silently skipped OCR (concurrency
/// follow-up). The first successful discovery is shared for the process lifetime; a
/// FAILED discovery is not cached, so a later attempt (library installed since) can
/// still succeed.
static SHARED_RENDERER: Mutex<Option<Arc<PdfiumPageRenderer>>> = Mutex::new(None);

/// The platform pdfium library filename (`libpdfium.dylib` / `libpdfium.so` / `pdfium.dll`).
pub fn platform_library_name() -> String {
    Pdfium::pdfium_platform_library_name()
        .to_string_lossy()
        .into_owned()
}

/// A [`PageRenderer`] backed by a runtime-loaded pdfium library.
pub struct PdfiumPageRenderer {
    pdfium: Pdfium,
}

impl PdfiumPageRenderer {
    /// Binds the library at `path` (the full library filename, or a directory that the
    /// platform library name is joined to).
    pub fn bind(path: &Path) -> Result<Self> {
        let path = if path.is_dir() {
            path.join(platform_library_name())
        } else {
            path.to_path_buf()
        };
        let bindings = Pdfium::bind_to_library(&path)
            .map_err(|error| unsupported(format!("{}: {error}", path.display())))?;
        Ok(Self::from_bindings(bindings))
    }

    /// Binds the platform-named library from the OS library path.
    pub fn bind_system() -> Result<Self> {
        let bindings = Pdfium::bind_to_system_library()
            .map_err(|error| unsupported(format!("system library path: {error}")))?;
        Ok(Self::from_bindings(bindings))
    }

    fn from_bindings(bindings: Box<dyn PdfiumLibraryBindings>) -> Self {
        let pdfium = Pdfium::new(bindings);
        tracing::info!(target: "pdf_visual", "[PdfiumPageRenderer] pdfium library loaded");
        Self { pdfium }
    }

    fn open<'a>(&'a self, pdf: &'a [u8]) -> Result<PdfDocument<'a>> {
        self.pdfium
            .load_pdf_from_byte_slice(pdf, None)
            .map_err(|error| unsupported(format!("pdfium could not open the document: {error}")))
    }

    /// Runs the discovery order over `env` / `data_dir` / `exe_dir`, all injectable so
    /// tests never touch process state. `None` when no candidate binds.
    pub fn discover_with(
        env: &dyn Fn(&str) -> Option<String>,
        data_dir: Option<&Path>,
        exe_dir: Option<&Path>,
    ) -> Option<Self> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        for variable in [ENV_PDFIUM_HG, ENV_PDFIUM] {
            if let Some(path) = env(variable) {
                candidates.push(PathBuf::from(path));
            }
        }
        if let Some(dir) = data_dir {
            candidates.push(dir.join("lib").join(platform_library_name()));
        }
        if let Some(dir) = exe_dir {
            candidates.push(dir.join(platform_library_name()));
        }
        for path in candidates {
            match Self::bind(&path) {
                Ok(renderer) => return Some(renderer),
                Err(error) => tracing::debug!(target: "pdf_visual", "{error}"),
            }
        }
        match Self::bind_system() {
            Ok(renderer) => Some(renderer),
            Err(error) => {
                tracing::info!(
                    target: "pdf_visual",
                    "no pdfium library found ({error}); visual pdf pages will be skipped"
                );
                None
            }
        }
    }

    /// The real discovery order: process env vars, `<data_dir>/lib`, beside the
    /// running binary, then the OS library path. The first success is shared
    /// process-wide (one binding, one renderer; see [`SHARED_RENDERER`]); failures
    /// return `None` and may be retried later. `Send + Sync` comes from pdfium-render's
    /// `thread_safe` build, so every caller renders through the same instance.
    pub fn discover(data_dir: &Path) -> Option<Arc<PdfiumPageRenderer>> {
        let mut cached = SHARED_RENDERER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(shared) = cached.as_ref() {
            return Some(Arc::clone(shared));
        }
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf));
        let env =
            |key: &str| std::env::var_os(key).map(|value| value.to_string_lossy().into_owned());
        let discovered = Self::discover_with(&env, Some(data_dir), exe_dir.as_deref())?;
        let shared = Arc::new(discovered);
        *cached = Some(Arc::clone(&shared));
        Some(shared)
    }
}

impl PageRenderer for PdfiumPageRenderer {
    fn render_pages(&self, pdf: &[u8], pages: &[usize], dpi: u32) -> Result<Vec<PageRender>> {
        let mut budget = RenderBudget::new(pages.len())?;
        self.render_bounded(pdf, pages, dpi, &mut budget)
    }

    fn render_bounded(
        &self,
        pdf: &[u8],
        pages: &[usize],
        dpi: u32,
        budget: &mut RenderBudget,
    ) -> Result<Vec<PageRender>> {
        // Direct callers also need a bound on retained PNGs.
        if pages.len() > super::BATCH_PAGES {
            return Err(Error::Parse(ParseError::new(
                ParseErrorKind::TooLarge,
                "visual PDF",
                "render at most two pages per batch",
            )));
        }
        let document = self.open(pdf)?;
        let page_count = usize::try_from(document.pages().len()).unwrap_or(0);
        let scale = dpi.max(1) as f32 / 72.0;
        let mut renders = Vec::with_capacity(pages.len());
        for &page in pages {
            let index = page.saturating_sub(1);
            if index >= page_count {
                renders.push(PageRender::Failed {
                    page,
                    message: format!("page {page} is beyond the document ({page_count} pages)"),
                });
                continue;
            }
            let pdf_page = match document.pages().get(index as i32) {
                Ok(p) => p,
                Err(error) => {
                    renders.push(PageRender::Failed {
                        page,
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            // Match PdfRenderConfig's pixel rounding. Rust's saturating casts
            // turn non-finite or negative dimensions into rejected extremes.
            let reserved = budget.reserve(
                (pdf_page.width().value * scale).round() as u32,
                (pdf_page.height().value * scale).round() as u32,
            );
            renders.push(match reserved {
                Ok(()) => render_page(&pdf_page, page, scale),
                Err(error) => PageRender::Failed {
                    page,
                    message: error.to_string(),
                },
            });
        }
        Ok(renders)
    }
}

/// Renders one page to PNG bytes. Per-page failures stay per-page: the returned
/// [`PageRender::Failed`] never sinks the remaining pages.
fn render_page(pdf_page: &PdfPage<'_>, page: usize, scale: f32) -> PageRender {
    let rendered = (|| {
        let bitmap = pdf_page
            .render_with_config(&PdfRenderConfig::new().scale_page_by_factor(scale))
            .map_err(|error| format!("render: {error}"))?;
        let width = u32::try_from(bitmap.width()).unwrap_or(0);
        let height = u32::try_from(bitmap.height()).unwrap_or(0);
        let rgba = bitmap.as_rgba_bytes();
        let canvas = image::RgbaImage::from_raw(width, height, rgba)
            .ok_or_else(|| format!("bitmap {width}x{height}: buffer length mismatch"))?;
        let mut png = std::io::Cursor::new(Vec::new());
        canvas
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|error| format!("png encode: {error}"))?;
        Ok::<_, String>(RenderedPage {
            page,
            width,
            height,
            bytes: png.into_inner(),
            mime: "image/png",
        })
    })();
    match rendered {
        Ok(rendered) => PageRender::Rendered(rendered),
        Err(message) => PageRender::Failed { page, message },
    }
}

fn unsupported(message: String) -> Error {
    Error::Parse(ParseError::new(
        ParseErrorKind::Unsupported,
        "libpdfium",
        message,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Repeated and concurrent production discoveries agree (concurrency follow-up):
    /// every caller sees the same outcome — all `Some` with ONE shared renderer, or
    /// all `None` — whether or not this machine has a pdfium to bind. The injected
    /// `discover_with` stays untouched (it must never touch process state); this pins
    /// the process-wide sharing of the real `discover`.
    #[test]
    fn repeated_and_concurrent_discovery_shares_one_renderer() {
        // No env pin and an empty data dir: discovery depends only on the system
        // library path, identically for every caller.
        let dir = tempfile::tempdir().unwrap();
        let env = |_: &str| None;

        let first = PdfiumPageRenderer::discover_with(&env, Some(dir.path()), None);
        for _ in 0..2 {
            let again = PdfiumPageRenderer::discover_with(&env, Some(dir.path()), None);
            assert_eq!(
                first.is_some(),
                again.is_some(),
                "repeated discovery flips between found and absent"
            );
        }

        let barrier = Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let dir = dir.path().to_path_buf();
                std::thread::spawn(move || {
                    barrier.wait();
                    PdfiumPageRenderer::discover_with(&env, Some(&dir), None)
                })
            })
            .collect();
        let outcomes: Vec<bool> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap().is_some())
            .collect();
        let Some(first_outcome) = outcomes.first() else {
            return;
        };
        assert!(
            outcomes.iter().all(|outcome| outcome == first_outcome),
            "concurrent discoveries disagree: {outcomes:?}"
        );
    }

    #[test]
    fn the_shared_production_discovery_returns_the_same_renderer() {
        // Runs on whatever this machine has: the assertion is that repeated calls agree
        // and Some calls are pointer-identical (one process binding).
        let dir = tempfile::tempdir().unwrap();
        let first = PdfiumPageRenderer::discover(dir.path());
        let second = PdfiumPageRenderer::discover(dir.path());
        match (first, second) {
            (Some(first), Some(second)) => {
                assert!(
                    Arc::ptr_eq(&first, &second),
                    "production discovery must reuse the shared renderer"
                );
            }
            (None, None) => {} // no pdfium on this machine; consistently absent
            (first, second) => {
                panic!(
                    "discovery flipped between found={} and found={}",
                    first.is_some(),
                    second.is_some()
                );
            }
        }
    }
}
