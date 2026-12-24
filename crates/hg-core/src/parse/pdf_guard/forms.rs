//! The reference chains `pdf-extract` follows without checking: `/Parent` links and drawn
//! forms. See [`super`] for the limits' purpose.

use std::collections::{HashMap, HashSet};

use pdf_extract::content::Content;
use pdf_extract::{Dictionary, Document, Object, ObjectId, Stream};

use super::weight::{MAX_TOKENS, tokens};
use super::{rejected, too_large};
use crate::error::{Error, Result};

/// `lopdf` stops descending the page tree at the same depth.
const MAX_PARENTS: usize = 256;
/// Real files nest a handful of forms; pdfium also gives up in this range.
const MAX_FORM_DEPTH: usize = 32;
/// Operations one page may run through forms, repeats included.
const MAX_FORM_OPERATIONS: u64 = 10_000_000;
/// The most that a page and the forms within each other hold at a time. Every one of them stays
/// in memory while the next is read.
const MAX_HELD_TOKENS: u64 = 2 * MAX_TOKENS;
/// Reading a form costs time even when nothing in it is drawn.
const BYTES_PER_OPERATION: u64 = 64;

/// Refuses documents whose reference chains `pdf-extract` could not walk safely. Returns for
/// each of `pages`, in order, whether it draws a picture. The ones whose content does not fit
/// are not read, and count as drawing theirs.
pub(super) fn check(doc: &Document, name: &str, pages: &[(ObjectId, bool)]) -> Result<Vec<bool>> {
    let mut forms = Forms {
        doc,
        name,
        held: 0,
        seen: HashMap::new(),
    };
    let mut pictures = Vec::new();
    for &(id, fits) in pages {
        pictures.push(false);
        let Ok(page) = doc.get_dictionary(id) else {
            continue;
        };
        let resources = page_resources(doc, page, name)?;
        let Some(resources) = resources.filter(|resources| resources.has(b"XObject")) else {
            continue; // nothing to draw: skip decoding the content a second time
        };
        if !fits {
            pictures.pop();
            pictures.push(true);
        } else if let Ok(content) = doc.get_page_content(id) {
            let drawn = forms.drawn(&content, resources, 0)?;
            pictures.pop();
            pictures.push(drawn.picture);
        }
    }
    Ok(pictures)
}

/// Walks the page's `/Parent` chain to its end; returns the nearest `/Resources`.
fn page_resources<'a>(
    doc: &'a Document,
    page: &'a Dictionary,
    name: &str,
) -> Result<Option<&'a Dictionary>> {
    let mut resources = None;
    let mut visited = HashSet::new();
    let mut node = page;
    loop {
        if !visited.insert(std::ptr::from_ref(node)) {
            return Err(rejected(name, "pdf page tree has a /Parent cycle"));
        }
        if visited.len() > MAX_PARENTS {
            return Err(too_large(
                name,
                "pdf page tree nests deeper than 256 levels",
            ));
        }
        resources = resources.or_else(|| dictionary(doc, node, b"Resources"));
        let parent = node.get(b"Parent").and_then(Object::as_reference);
        match parent.and_then(|id| doc.get_dictionary(id)) {
            Ok(parent) => node = parent,
            Err(_) => return Ok(resources),
        }
    }
}

/// What drawing one form costs.
#[derive(Clone, Copy)]
struct Cost {
    /// Levels of forms below and including this one.
    depth: usize,
    /// Tokens in memory at a time, those of nested forms included.
    held: u64,
    /// Operations run, nested forms and repeats included.
    operations: u64,
    /// Whether it shows an image, itself or in a nested form.
    picture: bool,
}

/// A form's cost depends on the resources it runs under, because a form without its own
/// inherits its caller's; the key is both identities (stable: the document is borrowed).
type FormKey = (*const Stream, *const Dictionary);

struct Forms<'a> {
    doc: &'a Document,
    name: &'a str,
    /// The tokens of the page and the forms that are being walked.
    held: u64,
    /// `None` while the form is being walked: meeting it again is a cycle.
    seen: HashMap<FormKey, Option<Cost>>,
}

impl<'a> Forms<'a> {
    /// The combined cost of the forms `content` draws. Recursion is safe here: `level`
    /// is checked before every descent.
    fn drawn(&mut self, content: &[u8], resources: &'a Dictionary, level: usize) -> Result<Cost> {
        let mut total = Cost {
            depth: 0,
            held: 0,
            operations: 0,
            picture: false,
        };
        let tokens = tokens(content);
        self.held += tokens;
        if tokens > MAX_TOKENS || self.held > MAX_HELD_TOKENS {
            return Err(self.too_many());
        }
        let Ok(content) = Content::decode(content) else {
            self.held -= tokens;
            return Ok(total); // the extractor reports undecodable content itself
        };
        let xobjects = dictionary(self.doc, resources, b"XObject");
        total.operations = content.operations.len() as u64;
        for operation in &content.operations {
            if operation.operator != "Do" {
                continue;
            }
            let target = operation
                .operands
                .first()
                .and_then(|name| name.as_name().ok());
            let form = target
                .zip(xobjects)
                .and_then(|(name, xobjects)| resolve(self.doc, xobjects, name))
                .and_then(|form| form.as_stream().ok());
            let Some(form) = form else { continue };
            let cost = self.form(form, resources, level + 1)?;
            total.depth = total.depth.max(cost.depth);
            total.held = total.held.max(cost.held);
            total.picture |= cost.picture;
            total.operations = total.operations.saturating_add(cost.operations);
            if level + total.depth > MAX_FORM_DEPTH {
                return Err(self.too_deep());
            }
            // A form that was walked before may be drawn from deeper down this time.
            if self.held + total.held > MAX_HELD_TOKENS {
                return Err(self.too_many());
            }
        }
        self.held -= tokens;
        total.held += tokens;
        // A page's own operations run once and are paid for by its size; only what
        // forms multiply is bounded.
        let expanded = total.operations - content.operations.len() as u64;
        if expanded > MAX_FORM_OPERATIONS {
            return Err(too_large(
                self.name,
                "pdf forms expand past 10000000 operations on one page",
            ));
        }
        Ok(total)
    }

    fn form(&mut self, form: &'a Stream, caller: &'a Dictionary, level: usize) -> Result<Cost> {
        if level > MAX_FORM_DEPTH {
            return Err(self.too_deep());
        }
        let resources = dictionary(self.doc, &form.dict, b"Resources").unwrap_or(caller);
        let key = (std::ptr::from_ref(form), std::ptr::from_ref(resources));
        match self.seen.get(&key) {
            Some(Some(cost)) => return Ok(*cost),
            Some(None) => return Err(rejected(self.name, "pdf form draws itself")),
            None => {}
        }
        self.seen.insert(key, None);
        let content = form
            .decompressed_content()
            .unwrap_or_else(|_| form.content.clone());
        let nested = self.drawn(&content, resources, level)?;
        let subtype = form.dict.get(b"Subtype").and_then(Object::as_name);
        let cost = Cost {
            picture: nested.picture || matches!(subtype, Ok(b"Image")),
            depth: nested.depth + 1,
            held: nested.held,
            operations: nested
                .operations
                .saturating_add(1 + content.len() as u64 / BYTES_PER_OPERATION),
        };
        self.seen.insert(key, Some(cost));
        Ok(cost)
    }

    fn too_many(&self) -> Error {
        too_large(self.name, "pdf form holds too many operations")
    }

    fn too_deep(&self) -> Error {
        too_large(self.name, "pdf forms nest deeper than 32 levels")
    }
}

/// `dict[key]`, following a reference.
fn resolve<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    match dict.get(key).ok()? {
        Object::Reference(id) => doc.get_object(*id).ok(),
        object => Some(object),
    }
}

fn dictionary<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Dictionary> {
    resolve(doc, dict, key)?.as_dict().ok()
}
