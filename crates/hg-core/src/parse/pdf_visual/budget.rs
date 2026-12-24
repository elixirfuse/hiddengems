//! Bound both the largest native bitmap and total rendering work. Letter and
//! A4 pages fit at the highest supported resolution of 600 DPI.
use crate::error::{Error, ParseError, ParseErrorKind, Result};

pub(crate) const MAX_PAGES: usize = 256;
pub(crate) const BATCH_PAGES: usize = 2;
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 36_000_000;
const DOCUMENT_PIXELS: u64 = 512_000_000;

fn too_large(reason: &str) -> Error {
    Error::Parse(ParseError::new(
        ParseErrorKind::TooLarge,
        "visual PDF",
        reason,
    ))
}

/// Shared across all batches of one document.
pub struct RenderBudget {
    remaining: u64,
    exhausted: bool,
}

impl RenderBudget {
    pub fn new(pages: usize) -> Result<Self> {
        if pages > MAX_PAGES {
            return Err(too_large("too many visual pages"));
        }
        Ok(Self {
            remaining: DOCUMENT_PIXELS,
            exhausted: false,
        })
    }

    /// Whether a page was refused because the document used up its pixels. Rendering more
    /// pages is then pointless; a page that is too large by itself does not set this.
    pub(crate) fn exhausted(&self) -> bool {
        self.exhausted
    }

    /// Native renderers must reserve before allocating the bitmap.
    pub fn reserve(&mut self, width: u32, height: u32) -> Result<()> {
        let pixels = u64::from(width) * u64::from(height);
        if pixels == 0 || width > MAX_SIDE || height > MAX_SIDE || pixels > MAX_PIXELS {
            return Err(too_large("page exceeds bitmap limits"));
        }
        let Some(remaining) = self.remaining.checked_sub(pixels) else {
            self.exhausted = true;
            return Err(too_large("document exceeds pixel budget"));
        };
        self.remaining = remaining;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::{PageRender, PageRenderer, RenderedPage};

    #[test]
    fn bitmap_and_document_limits_are_checked_before_rendering() {
        let mut budget = RenderBudget::new(1).unwrap();
        budget.reserve(4961, 7016).unwrap();
        assert!(budget.reserve(6001, 6000).is_err());
        assert!(budget.reserve(u32::MAX, 1).is_err());
        assert!(budget.reserve(0, 10).is_err());
        assert!(RenderBudget::new(MAX_PAGES + 1).is_err());
    }

    #[test]
    fn an_injected_renderer_shares_one_pixel_budget_between_batches() {
        struct Fake;
        impl PageRenderer for Fake {
            fn render_pages(&self, _: &[u8], pages: &[usize], _: u32) -> Result<Vec<PageRender>> {
                Ok(pages
                    .iter()
                    .map(|&page| {
                        PageRender::Rendered(RenderedPage {
                            page,
                            width: 10,
                            height: 10,
                            bytes: vec![],
                            mime: "image/png",
                        })
                    })
                    .collect())
            }
        }
        let mut budget = RenderBudget {
            remaining: 200,
            exhausted: false,
        };
        Fake.render_bounded(&[], &[1, 2], 150, &mut budget).unwrap();
        assert!(!budget.exhausted());
        let renders = Fake.render_bounded(&[], &[3], 150, &mut budget).unwrap();
        assert!(matches!(renders[..], [PageRender::Failed { page: 3, .. }]));
        assert!(budget.exhausted());
    }
}
