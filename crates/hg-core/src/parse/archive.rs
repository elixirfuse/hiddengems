//! ZIP files: the documents inside, as one document with a
//! `--- File: <name>` line before each. Pictures inside are left out: one document has one
//! text or one picture.
//!
//! An archive is a cheap way to ask for a lot of work, so everything is counted across
//! nested archives too. What is over a limit is left out and reported.

use super::ParserRegistry;
use super::embedded_images::{
    MAX_EMBEDDED_IMAGES, MAX_TOTAL_EMBEDDED_IMAGE_BYTES, is_image_ext, validate_embedded_image,
};
use super::zip_safe::{SafeZip, ZipLimits};
use crate::contract::{ImageAsset, ParsedDocument, Parser};
use crate::error::{Error, Result};

/// The (mime, ext) keys [`ZipParser`] registers with the registry.
pub const KEYS: [(&str, &str); 2] = [
    ("application/zip", "zip"),
    ("application/x-zip-compressed", "zip"),
];

/// Archives inside archives, deeper than anyone packs them on purpose.
const MAX_DEPTH: usize = 5;
/// Files opened. An office file inside can expand up to its own limit.
const MAX_FILES: usize = 500;
/// The text kept. More than this is a data dump, and hours of embedding.
const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;
/// Only the names are read beyond [`MAX_FILES`].
const MAX_ENTRIES: usize = 65_536;

/// Claims zip.
pub struct ZipParser {
    /// What is read inside. Nested archives are handled here.
    documents: ParserRegistry,
}

impl ZipParser {
    pub(super) fn new(documents: ParserRegistry) -> Self {
        Self { documents }
    }
}

/// A picture to read once all documents are.
struct Picture {
    /// Its place in [`Run::archives`].
    archive: usize,
    entry: String,
    shown: String,
}

/// One run over an archive and everything in it.
struct Run<'a> {
    documents: &'a ParserRegistry,
    /// Bytes that may still be unpacked.
    bytes_left: u64,
    opened: usize,
    read: usize,
    /// Documents that were left out, by a limit or because they are damaged.
    lost: usize,
    first_error: Option<Error>,
    text: String,
    images: Vec<ImageAsset>,
    image_bytes: usize,
    pictures: Vec<Picture>,
    /// The archives that `pictures` are in, open until those are read. Their packed bytes
    /// are bounded by `bytes_left`, which paid for them (over by one entry at most). The
    /// directory is not: open, it takes many times its packed size. `held_entries` bounds it.
    archives: Vec<Option<SafeZip>>,
    held_entries: usize,
}

impl Run<'_> {
    fn keep_image(&mut self, bytes: Vec<u8>, label: &str) {
        if self.images.len() >= MAX_EMBEDDED_IMAGES
            || self.image_bytes.saturating_add(bytes.len()) > MAX_TOTAL_EMBEDDED_IMAGE_BYTES
        {
            return;
        }
        let Some((mime, _, _)) = validate_embedded_image(&bytes, label) else {
            return;
        };
        self.image_bytes += bytes.len();
        self.images.push(ImageAsset {
            bytes,
            mime: Some(mime),
        });
    }

    fn archive(&mut self, bytes: &[u8], name: &str, inside: &str, depth: usize) -> Result<()> {
        let limits = ZipLimits {
            max_entries: MAX_ENTRIES,
            max_uncompressed_bytes: self.bytes_left,
            ..ZipLimits::default()
        };
        let mut archive = SafeZip::open(bytes, limits, name)?;
        let mut entries: Vec<String> = archive.names().to_vec();
        entries.sort();
        let directory = entries.len() + archive.rejected_entries();
        let place = self.archives.len();
        self.archives.push(None);
        let mut held = false;
        for entry in entries.iter().filter(|entry| is_visible(entry)) {
            let extension = ParserRegistry::extension_of(entry);
            let nested = extension == "zip";
            if is_image_ext(&extension) {
                // Pictures spend the same limits, so they wait for all documents, also for
                // those in the archives around this one.
                if !held && self.held_entries + directory <= MAX_ENTRIES {
                    self.held_entries += directory;
                    held = true;
                }
                if held && self.pictures.len() < MAX_FILES {
                    self.pictures.push(Picture {
                        archive: place,
                        entry: entry.clone(),
                        shown: format!("{inside}{entry}"),
                    });
                }
                continue;
            }
            let parser = self.documents.find("", &extension);
            if !nested && parser.is_none() && !extension.is_empty() {
                continue;
            }
            if self.opened == MAX_FILES
                || self.bytes_left == 0
                || self.text.len() >= MAX_TEXT_BYTES
                || (nested && depth == MAX_DEPTH)
            {
                if parser.is_some() || nested {
                    self.lost += 1;
                }
                continue;
            }
            self.opened += 1;
            let shown = format!("{inside}{entry}");
            let result = archive.read(entry, &shown).and_then(|bytes| {
                self.bytes_left = self.bytes_left.saturating_sub(bytes.len() as u64);
                let detected = super::detect::recognize(&bytes, &shown, &extension);
                if detected.is_some_and(|(true_mime, _)| true_mime.starts_with("image/")) {
                    self.keep_image(bytes, &shown);
                    return Ok(());
                }
                let is_nested_zip =
                    matches!(detected, Some((_, "zip"))) || (nested && detected.is_none());
                if is_nested_zip {
                    if depth == MAX_DEPTH {
                        self.lost += 1;
                        return Ok(());
                    }
                    return self.archive(&bytes, &shown, &format!("{shown}/"), depth + 1);
                }
                if extension.is_empty() {
                    let Some((true_mime, true_ext)) = detected else {
                        return Ok(());
                    };
                    if self.documents.find(true_mime, true_ext).is_none() {
                        return Ok(());
                    }
                }
                self.documents
                    .parse_by_content(&bytes, &shown, "")
                    .map(|(parsed, _)| {
                        self.read += 1;
                        self.push(&shown, &parsed.text);
                    })
            });
            if let Err(error) = result {
                tracing::debug!(target: "ingest", "`{name}`: {error}");
                self.lost += 1;
                self.first_error.get_or_insert(error);
            }
        }
        if held {
            self.archives[place] = Some(archive);
        }
        Ok(())
    }

    /// Reads the pictures with what the documents left of the limits.
    fn read_pictures(&mut self, name: &str) {
        for picture in std::mem::take(&mut self.pictures) {
            if self.images.len() >= MAX_EMBEDDED_IMAGES
                || self.opened == MAX_FILES
                || self.bytes_left == 0
            {
                break;
            }
            let Some(archive) = self.archives[picture.archive].as_mut() else {
                continue;
            };
            self.opened += 1;
            match archive.read(&picture.entry, &picture.shown) {
                Ok(bytes) => {
                    self.bytes_left = self.bytes_left.saturating_sub(bytes.len() as u64);
                    self.keep_image(bytes, &picture.shown);
                }
                Err(error) => {
                    tracing::debug!(target: "ingest", "`{name}`: {error}");
                    self.lost += 1;
                    self.first_error.get_or_insert(error);
                }
            }
        }
    }

    fn push(&mut self, name: &str, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if self.text.len() + text.len() > MAX_TEXT_BYTES {
            self.lost += 1;
            return;
        }
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str(&format!("--- File: {name}\n{text}"));
    }
}

/// Finder adds `__MACOSX` folders. The rest are hidden files and other people's code. A name
/// may start with `./`, which hides nothing.
fn is_visible(entry: &str) -> bool {
    !entry.ends_with('/')
        && !entry.split(['/', '\\']).any(|part| {
            (part.starts_with('.') && part != ".") || part == "__MACOSX" || part == "node_modules"
        })
}

impl Parser for ZipParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        // Office files are zip archives too, so the type alone proves little.
        ext.eq_ignore_ascii_case("zip")
            || (ext.is_empty() && KEYS.iter().any(|(key, _)| mime.eq_ignore_ascii_case(key)))
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        let mut run = Run {
            documents: &self.documents,
            bytes_left: ZipLimits::default().max_uncompressed_bytes,
            opened: 0,
            read: 0,
            lost: 0,
            first_error: None,
            text: String::new(),
            images: Vec::new(),
            image_bytes: 0,
            pictures: Vec::new(),
            archives: Vec::new(),
            held_entries: 0,
        };
        run.archive(bytes, name, "", 1)?;
        run.read_pictures(name);
        // Protected or damaged throughout: that is a failure, not an empty archive.
        if let (0, true, Some(error)) = (run.read, run.images.is_empty(), run.first_error) {
            return Err(error);
        }
        if run.lost > 0 {
            tracing::warn!(
                "`{name}`: {} documents inside are left out, because they are damaged, \
                 protected or over the limit for one archive",
                run.lost
            );
        }
        let embedded_images = run.images.len();
        Ok(ParsedDocument {
            text: run.text,
            images: run.images,
            title: None,
            meta: serde_json::json!({
                "parser": "zip",
                "files": run.read,
                "lost": run.lost,
                "embedded_images": embedded_images,
            }),
        })
    }
}

/// Registers the parser under its (mime, ext) keys. `documents` reads what is inside.
pub(super) fn register(registry: &mut ParserRegistry, documents: ParserRegistry) {
    registry.register(&KEYS, ZipParser::new(documents));
}
