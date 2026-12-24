//! `SafeZip` (IDX-12): the shared safety wrapper every zip-based parser goes
//! through — docx/pptx/xlsx (OOXML), odt/ods/odp (ODF) and epub. Untrusted zips are refused
//! before they can OOM or exhaust the disk:
//!
//! * **entry count** and **total uncompressed size** caps — the whole archive may not
//!   expand beyond the budget across all reads (re-indexing reads a document's entries
//!   once each, so the budget is a firm document ceiling);
//! * **per-entry size cap** and a **compression-ratio cap** checked against the central
//!   directory's declared sizes *before* decompressing, then re-checked against the
//!   actually-decompressed byte count (`take`-bounded) so lying headers still lose;
//! * **zip-slip** protection: entry names with absolute paths, drive letters, or `..`
//!   components are never returned by [`SafeZip::names`] and refused on read
//!   (nothing here extracts to disk, but name matching feeds epub/ooxml lookups and the
//!   guard keeps hostile names out of meta and diagnostics).
//!
//! Caps are configurable ([`ZipLimits`], API-level — no config keys in this task) and
//! the defaults are generous for real documents: 256 MiB archive input, 4096 entries,
//! 64 MiB total expansion, 32 MiB per entry, a 200:1 ratio, 512-char names at depth 32.
//! Overruns fail with [`ParseErrorKind::TooLarge`], corrupt/foreign payloads with
//! `Malformed` / `Unsupported` — never a panic, never silent truncation.

use std::io::{Cursor, Read};

use zip::ZipArchive;

use crate::error::{Error, ParseError, ParseErrorKind, Result};

/// The extraction budget for one archive. Defaults documented on each field; parsers
/// pass this through [`ZipLimits::default()`] unless a caller narrows it.
#[derive(Clone, Debug)]
pub struct ZipLimits {
    /// The compressed input this wrapper will even look at.
    pub max_archive_bytes: u64,
    /// Number of directory entries allowed.
    pub max_entries: usize,
    /// Total decompressed bytes across every read of this archive.
    pub max_uncompressed_bytes: u64,
    /// A single entry may not decompress beyond this.
    pub max_entry_bytes: u64,
    /// Declared `uncompressed / compressed` beyond this is a zip bomb; stored entries
    /// (ratio 1) are exempt from the check by construction.
    pub max_compression_ratio: u64,
    /// Entry-name length cap (deep-path DoS through absurd names).
    pub max_name_len: usize,
    /// Entry-name path-component depth cap.
    pub max_name_depth: usize,
}

impl Default for ZipLimits {
    fn default() -> Self {
        Self {
            max_archive_bytes: 256 * 1024 * 1024,
            max_entries: 4096,
            max_uncompressed_bytes: 64 * 1024 * 1024,
            max_entry_bytes: 32 * 1024 * 1024,
            max_compression_ratio: 200,
            max_name_len: 512,
            max_name_depth: 32,
        }
    }
}

/// A zip archive opened under [`ZipLimits`]. `read` enforces the budgets; `names` only
/// ever yields zip-slip-safe entry names.
pub struct SafeZip {
    archive: ZipArchive<Cursor<Vec<u8>>>,
    limits: ZipLimits,
    /// Total decompressed bytes spent so far (budget accounting across reads).
    spent: u64,
    /// Safe entry names, in directory order.
    names: Vec<String>,
    /// Entries dropped for unsafe names (zip-slip / oversize names), for diagnostics.
    rejected: usize,
}

impl SafeZip {
    /// Opens `bytes` under `limits`. The payload must already be zip (callers sniff the
    /// `PK` magic so foreign data stays `Unsupported` at the parser boundary); a
    /// structurally broken archive is [`ParseErrorKind::Malformed`].
    pub fn open(bytes: &[u8], limits: ZipLimits, input: &str) -> Result<Self> {
        if bytes.len() as u64 > limits.max_archive_bytes {
            return Err(too_large(
                input,
                format!(
                    "archive is {} bytes, over the {}-byte cap",
                    bytes.len(),
                    limits.max_archive_bytes
                ),
            ));
        }
        let archive = ZipArchive::new(Cursor::new(bytes.to_vec()))
            .map_err(|error| malformed(input, format!("zip open failed: {error}")))?;
        if archive.len() > limits.max_entries {
            return Err(too_large(
                input,
                format!(
                    "{} entries, over the {}-entry cap",
                    archive.len(),
                    limits.max_entries
                ),
            ));
        }
        let mut names = Vec::with_capacity(archive.len());
        let mut rejected = 0usize;
        // zip 9 decodes entry names lazily (cp437 vs the UTF-8 flag); a name that
        // cannot decode is treated like an unsafe name, not a hard failure.
        for name in archive.file_names() {
            match name.as_ref().map(|name| name.as_ref()) {
                Ok(name) if name_is_safe(name, &limits) => names.push(name.to_owned()),
                Ok(name) => {
                    tracing::warn!(input, entry = %name, "zip entry refused (unsafe name)");
                    rejected += 1;
                }
                Err(error) => {
                    tracing::warn!(input, %error, "zip entry refused (name undecodable)");
                    rejected += 1;
                }
            }
        }
        Ok(Self {
            archive,
            limits,
            spent: 0,
            names,
            rejected,
        })
    }

    /// The safe entry names (zip-slip paths excluded), in directory order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// How many entries were dropped for unsafe names.
    pub fn rejected_entries(&self) -> usize {
        self.rejected
    }

    /// Whether `name` is a readable (safe, present) entry.
    pub fn contains(&self, name: &str) -> bool {
        self.names.iter().any(|known| known == name)
    }

    /// Reads and decompresses one entry under the caps. Ratios are judged on the
    /// declared sizes first, then the decompression itself is `take`-bounded so
    /// headers that lie still hit [`ParseErrorKind::TooLarge`].
    pub fn read(&mut self, name: &str, input: &str) -> Result<Vec<u8>> {
        if !name_is_safe(name, &self.limits) {
            return Err(malformed(
                input,
                format!("entry `{name}` refused (unsafe path: zip-slip guard)"),
            ));
        }
        let file = self
            .archive
            .by_name(name)
            .map_err(|error| malformed(input, format!("entry `{name}` unreadable: {error}")))?;
        let (declared_uncompressed, declared_compressed) = (file.size(), file.compressed_size());
        if declared_uncompressed > self.limits.max_entry_bytes {
            return Err(too_large(
                input,
                format!(
                    "entry `{name}` declares {declared_uncompressed} bytes, over the \
                     {}-byte entry cap",
                    self.limits.max_entry_bytes
                ),
            ));
        }
        if declared_compressed > 0
            && declared_uncompressed
                > self
                    .limits
                    .max_compression_ratio
                    .saturating_mul(declared_compressed)
        {
            return Err(too_large(
                input,
                format!(
                    "entry `{name}` declares a {}x compression ratio, over the {}x cap \
                     (zip bomb shape)",
                    declared_uncompressed / declared_compressed,
                    self.limits.max_compression_ratio
                ),
            ));
        }
        let remaining = self
            .limits
            .max_uncompressed_bytes
            .saturating_sub(self.spent);
        if declared_uncompressed > remaining {
            return Err(too_large(
                input,
                format!(
                    "reading `{name}` would exceed the {}-byte total expansion cap \
                     ({} bytes already spent)",
                    self.limits.max_uncompressed_bytes, self.spent
                ),
            ));
        }
        // +1 so "exactly the cap" parses but one byte more (lying headers) fails.
        let cap = remaining.min(self.limits.max_entry_bytes).min(
            self.limits
                .max_compression_ratio
                .saturating_mul(declared_compressed),
        );
        let mut out = Vec::new();
        file.take(cap.saturating_add(1))
            .read_to_end(&mut out)
            .map_err(|error| {
                malformed(input, format!("entry `{name}` decompress failed: {error}"))
            })?;
        if out.len() as u64 > cap {
            return Err(too_large(
                input,
                format!("entry `{name}` decompressed past the {cap}-byte budget"),
            ));
        }
        self.spent += out.len() as u64;
        Ok(out)
    }
}

/// Zip-slip guard: `true` when an entry name is safe to surface and read. Refused:
/// NUL bytes, absolute `/` or `\\` prefixes, Windows drive letters (`C:`), any `..`
/// component (on either separator), plus the name-length and depth caps.
fn name_is_safe(name: &str, limits: &ZipLimits) -> bool {
    if name.is_empty() || name.contains('\0') || name.len() > limits.max_name_len {
        return false;
    }
    if name.starts_with('/') || name.starts_with('\\') {
        return false;
    }
    if name.len() >= 2 && name.as_bytes()[1] == b':' && name.as_bytes()[0].is_ascii_alphabetic() {
        return false; // Windows drive prefix ("C:/evil")
    }
    let components = name.split(['/', '\\']).filter(|part| !part.is_empty());
    let mut depth = 0usize;
    for part in components {
        if part == ".." {
            return false;
        }
        depth += 1;
        if depth > limits.max_name_depth {
            return false;
        }
    }
    true
}

fn too_large(input: &str, message: impl Into<String>) -> Error {
    Error::Parse(ParseError::new(ParseErrorKind::TooLarge, input, message))
}

fn malformed(input: &str, message: impl Into<String>) -> Error {
    Error::Parse(ParseError::malformed(input, message))
}

#[cfg(test)]
pub(crate) mod tests;
