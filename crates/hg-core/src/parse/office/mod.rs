//! Office & OpenDocument parsers (IDX-12): docx, pptx, xlsx, odt, ods, odp. Every
//! variant is a zip package, so dispatch first sniffs the `PK` magic (foreign payloads
//! under an office extension refuse as `Unsupported`, like the pdf/image parsers) and
//! opens the archive through the shared [`SafeZip`] — one bounded open per
//! document, every entry read under the caps. Legacy binary formats (.doc/.xls/.ppt) stay
//! out: each needs a parser of its own for files that few people still write.
//!
//! Slides print as `## Slide <N>`
//! blocks (pptx), sheets as `## Sheet "<name>"` blocks (xlsx/ods); document text is
//! one line per paragraph. Titles come from the packages' `dc:title` metadata.

mod core_props;
mod docx;
mod odf;
mod paragraphs;
mod pptx;
mod xlsx;
/// Shared streaming-XML event walker — also consumed by the epub parser (sibling
/// module), hence crate visibility.
pub(crate) mod xml_text;

use crate::contract::{ParsedDocument, Parser};
use crate::error::{Error, ParseError, ParseErrorKind, Result};
use crate::parse::zip_safe::{SafeZip, ZipLimits};

/// The (mime, ext) keys [`OfficeParser`] registers with the [`super::ParserRegistry`].
pub const KEYS: [(&str, &str); 6] = [
    (
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "docx",
    ),
    (
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "pptx",
    ),
    (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xlsx",
    ),
    ("application/vnd.oasis.opendocument.text", "odt"),
    ("application/vnd.oasis.opendocument.spreadsheet", "ods"),
    ("application/vnd.oasis.opendocument.presentation", "odp"),
];

/// Claims the six office formats. Caps default to [`ZipLimits::default()`]; narrow
/// them via [`OfficeParser::with_limits`] (API-level; no config keys in this task).
#[derive(Debug, Default)]
pub struct OfficeParser {
    limits: ZipLimits,
}

impl OfficeParser {
    /// A parser with custom archive caps.
    pub fn with_limits(limits: ZipLimits) -> Self {
        Self { limits }
    }
}

/// Which package layout to walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Docx,
    Pptx,
    Xlsx,
    Odt,
    Ods,
    Odp,
}

impl Kind {
    /// From a lowercased extension.
    fn from_ext(ext: &str) -> Option<Self> {
        Some(match ext {
            "docx" => Self::Docx,
            "pptx" => Self::Pptx,
            "xlsx" => Self::Xlsx,
            "odt" => Self::Odt,
            "ods" => Self::Ods,
            "odp" => Self::Odp,
            _ => return None,
        })
    }

    /// From a lowercased mime essence (the KEYS table).
    fn from_mime(mime: &str) -> Option<Self> {
        KEYS.iter()
            .find(|(key_mime, _)| key_mime.eq_ignore_ascii_case(mime))
            .and_then(|(_, ext)| Kind::from_ext(ext))
    }

    /// The `meta.parser` / log spelling.
    fn as_str(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Pptx => "pptx",
            Self::Xlsx => "xlsx",
            Self::Odt => "odt",
            Self::Ods => "ods",
            Self::Odp => "odp",
        }
    }
}

impl Parser for OfficeParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        let mime = mime.to_ascii_lowercase();
        let ext = ext.to_ascii_lowercase();
        Kind::from_ext(&ext).is_some() || Kind::from_mime(&mime).is_some()
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        let ext = crate::parse::ParserRegistry::extension_of(name);
        // The Parser trait hands parse() only (bytes, name) — and `mime_guess` derives
        // a mime FROM the extension anyway (CLI, IDX-8), so the extension is the
        // routing fact here. Extensionless office payloads have no resolvable kind and
        // refuse rather than guess.
        let Some(kind) = Kind::from_ext(&ext) else {
            return Err(Error::Parse(ParseError::unsupported(
                name,
                "unknown office extension",
                &ext,
            )));
        };
        // Every claimed format is a zip package: sniff before spending a zip open.
        if !bytes.starts_with(b"PK\x03\x04") && !bytes.starts_with(b"PK\x05\x06") {
            return Err(Error::Parse(ParseError::new(
                ParseErrorKind::Unsupported,
                name,
                format!(
                    "not a zip package (no `PK` signature); a `{}` file must be a \
                     zip archive",
                    kind.as_str()
                ),
            )));
        }
        match kind {
            // Calamine receives only bounded, repacked workbook parts.
            Kind::Xlsx => xlsx::parse(bytes, &self.limits, name),
            _ => {
                let mut archive = SafeZip::open(bytes, self.limits.clone(), name)?;
                match kind {
                    Kind::Docx => docx::parse(&mut archive, name),
                    Kind::Pptx => pptx::parse(&mut archive, name),
                    Kind::Odt => odf::parse_text(&mut archive, name, "odt"),
                    Kind::Odp => odf::parse_text(&mut archive, name, "odp"),
                    Kind::Ods => odf::parse_sheet(&mut archive, &self.limits, name),
                    Kind::Xlsx => unreachable!("handled above"),
                }
            }
        }
    }
}

/// Registers the parser under its (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&KEYS, OfficeParser::default());
}

#[cfg(test)]
mod tests;
