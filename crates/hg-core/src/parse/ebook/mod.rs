//! Ebook & rich-text parsers (IDX-12): epub (zip + XHTML spine walk through the
//! bounded wrapper) and rtf (a small hand-rolled control-word stripper). The `epub`/`ical`
//! crates were skipped deliberately: fewer deps, and both formats' text layers are simple
//! enough to own.

mod epub;
mod rtf;

use crate::contract::{ParsedDocument, Parser};
use crate::error::{Error, ParseErrorKind, Result};
use crate::parse::zip_safe::ZipLimits;

/// The (mime, ext) keys the two parsers register with the [`super::ParserRegistry`].
pub const KEYS: [(&str, &str); 3] = [
    ("application/epub+zip", "epub"),
    ("application/rtf", "rtf"),
    ("text/rtf", "rtf"),
];

/// Claims epub (zip-packaged XHTML books).
#[derive(Debug, Default)]
pub struct EpubParser {
    limits: ZipLimits,
}

impl EpubParser {
    /// A parser with custom archive caps.
    pub fn with_limits(limits: ZipLimits) -> Self {
        Self { limits }
    }
}

impl Parser for EpubParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        ext.eq_ignore_ascii_case("epub") || mime.eq_ignore_ascii_case("application/epub+zip")
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        epub::parse(bytes, &self.limits, name)
    }
}

/// Claims rtf (Microsoft Rich Text Format).
#[derive(Debug, Default)]
pub struct RtfParser;

impl Parser for RtfParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        ext.eq_ignore_ascii_case("rtf")
            || mime.eq_ignore_ascii_case("application/rtf")
            || mime.eq_ignore_ascii_case("text/rtf")
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        rtf::parse(bytes, name)
    }
}

/// The [`ParseErrorKind::Malformed`] helper shared by the ebook parsers.
pub(crate) fn malformed(name: &str, message: impl Into<String>) -> Error {
    Error::Parse(crate::error::ParseError::new(
        ParseErrorKind::Malformed,
        name,
        message,
    ))
}

/// Registers both parsers under their (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&[("application/epub+zip", "epub")], EpubParser::default());
    registry.register(
        &[("application/rtf", "rtf"), ("text/rtf", "rtf")],
        RtfParser,
    );
}

#[cfg(test)]
mod tests;
