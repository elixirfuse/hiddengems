//! Draws PDF pages with `hayro`, a renderer written in Rust. Windows and Linux have no
//! renderer that every computer comes with, and this one needs no file beside the program.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{InterpreterSettings, InterpreterWarning};
use hayro::hayro_syntax::{LoadPdfError, Pdf, page::Page};
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};

use super::{PageRender, PageRenderer, RenderBudget, RenderedPage};
use crate::error::{Error, ParseError, ParseErrorKind, Result};
use crate::parse::pdf_guard::{ENCRYPTED_PDF, quietly};

mod bounds;

pub struct RustPageRenderer;

impl PageRenderer for RustPageRenderer {
    fn render_pages(&self, pdf: &[u8], pages: &[usize], dpi: u32) -> Result<Vec<PageRender>> {
        self.render_bounded(pdf, pages, dpi, &mut RenderBudget::new(pages.len())?)
    }

    fn render_bounded(
        &self,
        pdf: &[u8],
        pages: &[usize],
        dpi: u32,
        budget: &mut RenderBudget,
    ) -> Result<Vec<PageRender>> {
        // `hayro` panics on some broken files. That may cost a page, never the program.
        let document = quietly(|| open(pdf)).unwrap_or_else(|()| Err(refused("it is broken")))?;
        let scale = dpi.max(1) as f32 / 72.0;
        let mut draw = |number: usize| {
            let page = number.checked_sub(1);
            let page = page
                .and_then(|index| document.pages().get(index))
                .ok_or("there is no such page")?;
            let (width, height, rgb) = quietly(|| draw_page(page, scale, budget))
                .unwrap_or_else(|()| Err("its content is broken".to_owned()))?;
            RenderedPage::from_rgb(number, width, height, rgb)
        };
        let failed = |page, message| PageRender::Failed { page, message };
        Ok(pages
            .iter()
            .map(|&page| draw(page).map_or_else(|e| failed(page, e), PageRender::Rendered))
            .collect())
    }
}

fn refused(reason: &str) -> Error {
    Error::Parse(ParseError::new(
        ParseErrorKind::Unsupported,
        "visual PDF",
        reason,
    ))
}

fn open(pdf: &[u8]) -> Result<Pdf> {
    // It tries the empty password itself.
    let document = Pdf::new(pdf.to_vec()).map_err(|error| match error {
        LoadPdfError::Decryption(_) => refused(ENCRYPTED_PDF),
        LoadPdfError::Invalid => refused("it cannot be opened"),
    })?;
    bounds::check(&document).map_err(refused)?;
    Ok(document)
}

/// Width, height and three bytes for each pixel, from the top left.
fn draw_page(
    page: &Page<'_>,
    scale: f32,
    budget: &mut RenderBudget,
) -> std::result::Result<(u32, u32, Vec<u8>), String> {
    let (across, down) = page.render_dimensions();
    let (width, height) = (
        (across * scale).round() as u32,
        (down * scale).round() as u32,
    );
    // It also refuses what does not fit in 16 bits.
    budget.reserve(width, height).map_err(|e| e.to_string())?;

    bounds::check_page(page)?;

    let unreadable = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&unreadable);
    let interpreter = InterpreterSettings {
        warning_sink: Arc::new(move |warning| {
            if matches!(warning, InterpreterWarning::ImageDecodeFailure) {
                seen.store(true, Ordering::Relaxed);
            }
        }),
        ..InterpreterSettings::default()
    };
    // Not `hayro::render`: it cuts fractions of a pixel off the size, and any other scale than
    // the exact one would soften the letters of a scan.
    let mut canvas = RenderContext::new(width as u16, height as u16);
    let place = Affine::scale(f64::from(scale)) * page.initial_transform(true).to_kurbo();
    let (cache, settings) = (RenderCache::new(), RenderSettings::default());
    render_into(page, &cache, &interpreter, &settings, &mut canvas, place);
    canvas.flush();
    let mut pixels = Pixmap::new(canvas.width(), canvas.height());
    let on_white = RasterizerSettings {
        target_init: TargetInit::Clear(WHITE),
        ..RasterizerSettings::default()
    };
    canvas.render_with(&mut pixels, &mut Resources::default(), on_white);
    let rgba = pixels.data_as_u8_slice().as_chunks::<4>().0;
    let rgb: Vec<u8> = rgba.iter().flat_map(|[r, g, b, _]| [*r, *g, *b]).collect();
    // An empty page in the index would only be in the way of others.
    if unreadable.load(Ordering::Relaxed) && rgb.iter().all(|value| *value == u8::MAX) {
        return Err("its picture cannot be read".to_owned());
    }
    Ok((width, height, rgb))
}

#[cfg(test)]
mod tests;
