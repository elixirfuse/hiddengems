//! The guarded per-page PDF extraction behind both the parser ([`super::pdf`]) and the
//! index-time re-classification ([`super::pdf_visual`]).
//!
//! `lopdf` and `pdf-extract` trust the file in four ways an untrusted one can abuse. The
//! first three end or stall the whole process, where a panic would only unwind:
//!
//! * they decode every stream into memory without a limit ([`weight`], [`xref`], [`cmap`],
//!   [`load`]);
//! * they follow brackets in fonts ([`cmap`]) and reference chains that may be cycles
//!   ([`forms`]), down the stack:
//!   `/Parent` chains must end, and drawn forms must not reach themselves, nest too deep,
//!   or multiply (each level drawing the next twice doubles the work). Only forms a stream
//!   actually draws count. Producers commonly share one resource dictionary between a page
//!   and its forms, so a form *listing* itself is normal;
//! * they read an object as often as the file's table lists it, and streams that contain each
//!   other once each ([`memory`], [`repeats`]);
//! * they panic on features they do not know. That costs the rest of one page, never the
//!   document.

use std::cell::Cell;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Once;

use pdf_extract::{
    ConvertToFmt, Dictionary, Document, Object, ObjectId, PlainTextOutput, output_doc_page,
};

use crate::error::{Error, ParseError, ParseErrorKind, Result};

mod cmap;
mod forms;
mod load;
mod memory;
mod repeats;
pub(super) mod weight;
mod xref;

use weight::{MAX_STREAM_BYTES, MAX_TOKENS, decoded_size, tokens};

/// What all streams of a document may decode to, each page counting its content again.
/// Page content rarely shrinks more than tenfold, so honest files of any size fit.
const BASE_BYTES: u64 = 512 * 1024 * 1024;
const BYTES_PER_FILE_BYTE: u64 = 64;

/// The text of each page, in order. A page that cannot be read keeps the text ahead of the
/// problem, often none, which routes it to the render path like a scanned page.
pub(super) fn extract_pages(bytes: &[u8], name: &str) -> Result<Vec<String>> {
    Ok(read_pages(bytes, name)?.0)
}

/// [`extract_pages`], and for each page whether it draws a picture: without text, that is
/// what tells a scan from a blank page.
pub(super) fn read_pages(bytes: &[u8], name: &str) -> Result<(Vec<String>, Vec<bool>)> {
    let mut doc = quietly(|| load::load(bytes, name))
        .map_err(|()| rejected(name, "pdf extraction panicked (malformed content?)"))??;
    let mut budget = Budget {
        left: BASE_BYTES.saturating_add(bytes.len() as u64 * BYTES_PER_FILE_BYTE),
        name,
    };
    let weights = drop_heavy_streams(&mut doc, &mut budget)?;
    let mut pages = Vec::new();
    for page in doc.page_iter() {
        let weight = page_weight(&doc, page, &weights);
        budget.spend(weight.bytes)?;
        let fits = weight.bytes <= MAX_STREAM_BYTES && weight.tokens <= MAX_TOKENS;
        pages.push((page, fits));
    }
    // Only now, because it puts the content of each page together.
    let pictures = forms::check(&doc, name, &pages)?;

    let mut texts = Vec::with_capacity(pages.len());
    for (index, (page, fits)) in pages.into_iter().enumerate() {
        let mut text = String::new();
        let problem = if !fits {
            Some("its content is too large".to_owned())
        } else {
            show_only(&mut doc, page);
            let mut output = PlainTextOutput::new(Capped(&mut text));
            match quietly(|| output_doc_page(&doc, &mut output, 1)) {
                Ok(result) => result.err().map(|error| error.to_string()),
                Err(()) => Some("it uses a feature the extractor does not know".to_owned()),
            }
        };
        if let Some(problem) = problem {
            let page = index + 1;
            tracing::warn!(target: "parse", name, page, %problem, "pdf page is only partly readable");
        }
        // One letter of a font can stand for a long text, so pages can hold more than they weigh.
        budget.spend(text.len() as u64)?;
        texts.push(text);
    }
    Ok((texts, pictures))
}

/// The text of one page, which ends where it gets larger than a page may be.
struct Capped<'a>(&'a mut String);

impl std::fmt::Write for Capped<'_> {
    fn write_str(&mut self, more: &str) -> std::fmt::Result {
        if (self.0.len() + more.len()) as u64 > MAX_STREAM_BYTES {
            return Err(std::fmt::Error);
        }
        self.0.push_str(more);
        Ok(())
    }
}

impl ConvertToFmt for Capped<'_> {
    type Writer = Self;

    fn convert(self) -> Self {
        self
    }
}

#[derive(Clone, Copy, Default)]
struct Weight {
    bytes: u64,
    tokens: u64,
}

struct Budget<'a> {
    left: u64,
    name: &'a str,
}

impl Budget<'_> {
    fn spend(&mut self, bytes: u64) -> Result<()> {
        match self.left.checked_sub(bytes) {
            Some(left) => self.left = left,
            None => return Err(too_large(self.name, "pdf expands past its parsing budget")),
        }
        Ok(())
    }
}

/// Weighs every stream, and empties the ones extraction must not decode: images, whose
/// pixels `pdf-extract` would read as drawing commands, and anything that does not fit.
fn drop_heavy_streams(
    doc: &mut Document,
    budget: &mut Budget,
) -> Result<HashMap<ObjectId, Weight>> {
    let mut weights = HashMap::new();
    let fonts = cmap::font_streams(doc);
    for (id, object) in &mut doc.objects {
        let Ok(stream) = object.as_stream_mut() else {
            continue;
        };
        let subtype = stream.dict.get(b"Subtype").and_then(Object::as_name);
        let image = matches!(subtype, Ok(b"Image"));
        if image {
            stream.set_plain_content(Vec::new());
            continue;
        }
        let Some(bytes) = decoded_size(stream) else {
            stream.set_plain_content(Vec::new());
            // So that a page made of it is reported, not taken for a blank one.
            let tokens = u64::MAX;
            weights.insert(*id, Weight { bytes: 0, tokens });
            continue;
        };
        budget.spend(bytes)?;
        let content = stream.decompressed_content();
        let content = content.as_deref().unwrap_or(&stream.content);
        let cost = cmap::cost(content);
        if cost.codes > cmap::MAX_CODES || cost.depth > cmap::MAX_DEPTH && fonts.contains(id) {
            stream.set_plain_content(cmap::HARMLESS.to_vec());
            continue;
        }
        let tokens = tokens(content);
        weights.insert(*id, Weight { bytes, tokens });
    }
    Ok(weights)
}

/// What the content of `page` weighs; a page may list one stream many times.
fn page_weight(doc: &Document, page: ObjectId, weights: &HashMap<ObjectId, Weight>) -> Weight {
    let mut total = Weight::default();
    for id in doc.get_page_contents(page) {
        let weight = weights.get(&id).copied().unwrap_or_default();
        total.bytes = total.bytes.saturating_add(weight.bytes + 1);
        total.tokens = total.tokens.saturating_add(weight.tokens);
    }
    total
}

/// Makes `page` the only page. `pdf-extract` lists all pages again for each one it reads,
/// which on a long document costs more than the reading.
fn show_only(doc: &mut Document, page: ObjectId) {
    // Object number 0 is reserved, so no file can hold these.
    const CATALOG: ObjectId = (0, 1);
    const PAGES: ObjectId = (0, 2);
    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::from("Catalog"));
    catalog.set("Pages", PAGES);
    let mut pages = Dictionary::new();
    pages.set("Type", Object::from("Pages"));
    pages.set("Kids", vec![Object::from(page)]);
    doc.objects.insert(CATALOG, catalog.into());
    doc.objects.insert(PAGES, pages.into());
    doc.trailer.set("Root", CATALOG);
}

thread_local! {
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Runs `step`, turning a panic into `Err` without the usual message: a long document in a
/// script the extractor does not know would print one for every page.
pub(super) fn quietly<T>(step: impl FnOnce() -> T) -> std::result::Result<T, ()> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !QUIET.get() {
                previous(info);
            }
        }));
    });
    let before = QUIET.replace(true);
    let result = catch_unwind(AssertUnwindSafe(step));
    QUIET.set(before);
    result.map_err(|_| ())
}

fn too_large(name: &str, message: &str) -> Error {
    Error::Parse(ParseError::too_large(name, message))
}

/// The message of the parse error for a PDF that needs a password, for callers that word it
/// themselves.
pub const ENCRYPTED_PDF: &str = "encrypted PDFs that need a password are not supported";

/// The refusal for corrupt and foreign PDFs (`Unsupported`, never garbage).
pub(super) fn rejected(name: &str, message: impl std::fmt::Display) -> Error {
    Error::Parse(ParseError::new(
        ParseErrorKind::Unsupported,
        name,
        message.to_string(),
    ))
}

#[cfg(test)]
mod tests;
