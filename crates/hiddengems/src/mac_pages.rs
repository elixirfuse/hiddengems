//! Draws PDF pages with macOS itself, so that reading scans needs no other library.

use hiddengems_core::error::{Error, ParseError, ParseErrorKind, Result};
use hiddengems_core::parse::pdf_visual::RenderBudget;
use hiddengems_core::parse::{PageRender, PageRenderer, RenderedPage};
use objc2_core_foundation::{CFData, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDataProvider, CGImageAlphaInfo, CGPDFBox,
    CGPDFDocument, CGPDFPage,
};

pub(crate) struct MacPages;

impl PageRenderer for MacPages {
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
        let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(pdf)));
        // It tries the empty password itself. Without the right one there are no pages.
        let document = CGPDFDocument::with_provider(provider.as_deref())
            .filter(|document| CGPDFDocument::is_unlocked(Some(document)))
            .ok_or_else(|| {
                Error::Parse(ParseError::new(
                    ParseErrorKind::Unsupported,
                    "visual PDF",
                    "macOS could not open the document",
                ))
            })?;
        let scale = f64::from(dpi.max(1)) / 72.0;
        let draw = |number: usize| {
            let page =
                CGPDFDocument::page(Some(&document), number).ok_or("there is no such page")?;
            let (width, height, rgb) = draw_page(&page, scale, budget)?;
            RenderedPage::from_rgb(number, width, height, rgb)
        };
        let failed = |page, message| PageRender::Failed { page, message };
        Ok(pages
            .iter()
            .copied()
            .zip(pages.iter().copied().map(draw))
            .map(|(page, drawn)| drawn.map_or_else(|e| failed(page, e), PageRender::Rendered))
            .collect())
    }
}

/// The part of the page that viewers show. Some files cut it larger than the page itself.
fn visible(page: &CGPDFPage) -> CGPDFBox {
    let edges = |area| {
        let CGRect { origin, size } = CGPDFPage::box_rect(Some(page), area);
        let (right, top) = (origin.x + size.width, origin.y + size.height);
        [origin.x, origin.y, -right, -top]
    };
    let (cut, page) = (edges(CGPDFBox::CropBox), edges(CGPDFBox::MediaBox));
    if cut.iter().zip(page).all(|(cut, page)| *cut >= page) {
        CGPDFBox::CropBox
    } else {
        CGPDFBox::MediaBox
    }
}

/// Width, height and three bytes for each pixel, from the top left.
fn draw_page(
    page: &CGPDFPage,
    scale: f64,
    budget: &mut RenderBudget,
) -> std::result::Result<(u32, u32, Vec<u8>), String> {
    let area = visible(page);
    let upright = CGPDFPage::box_rect(Some(page), area).size;
    let on_its_side = CGPDFPage::rotation_angle(Some(page)).rem_euclid(180) == 90;
    let size = if on_its_side {
        CGSize::new(upright.height, upright.width)
    } else {
        upright
    };
    // A size that is negative or not a number becomes 0, which the budget refuses.
    let (width, height) = (
        (size.width * scale).round() as u32,
        (size.height * scale).round() as u32,
    );
    budget.reserve(width, height).map_err(|e| e.to_string())?;

    let (columns, rows) = (width as usize, height as usize);
    // White, or whatever the page leaves out would be black.
    let mut pixels = vec![255u8; columns * rows * 4];
    // SAFETY: the buffer has `rows` rows of `columns` four-byte pixels, and it outlives the
    // context, which is dropped before the pixels are read.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            columns,
            rows,
            8,
            columns * 4,
            CGColorSpace::new_device_rgb().as_deref(),
            CGImageAlphaInfo::NoneSkipLast.0,
        )
    }
    .ok_or("macOS could not make the bitmap")?;
    CGContext::scale_ctm(Some(&context), scale, scale);
    // Turns the page and moves its corner to the origin. It never enlarges, hence the scale.
    let whole = CGRect::new(CGPoint::new(0.0, 0.0), size);
    let place = CGPDFPage::drawing_transform(Some(page), area, whole, 0, true);
    CGContext::concat_ctm(Some(&context), place);
    CGContext::draw_pdf_page(Some(&context), Some(page));
    drop(context);

    let rgb = pixels.as_chunks::<4>().0.iter();
    let rgb = rgb.flat_map(|[r, g, b, _]| [*r, *g, *b]).collect();
    Ok((width, height, rgb))
}

#[cfg(test)]
mod tests;
