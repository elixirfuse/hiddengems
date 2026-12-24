//! Email & calendar parsers (IDX-12): eml through `mailparse` (headers + body) and ics
//! through a small hand-rolled RFC-5545 walker. text/plain bodies win over text/html; an
//! html-only message reuses [`crate::parse::HtmlParser`]'s extraction. Attachments are
//! counted, never decoded (their bytes are not document text and extracting arbitrary
//! binaries is out of scope), except forwarded mails, which are read as part of the text.

mod eml;
mod ics;

use crate::contract::{ParsedDocument, Parser};
use crate::error::{Error, ParseErrorKind, Result};

/// The (mime, ext) keys [`EmailParser`] registers with the [`super::ParserRegistry`].
pub const KEYS: [(&str, &str); 2] = [("message/rfc822", "eml"), ("text/calendar", "ics")];

/// Claims eml (RFC-822 mail) and ics (iCalendar).
#[derive(Debug, Default)]
pub struct EmailParser;

impl Parser for EmailParser {
    fn supports(&self, mime: &str, ext: &str) -> bool {
        let mime = mime.to_ascii_lowercase();
        let ext = ext.to_ascii_lowercase();
        matches!(ext.as_str(), "eml" | "ics") || mime == "message/rfc822" || mime == "text/calendar"
    }

    fn parse(&self, bytes: &[u8], name: &str) -> Result<ParsedDocument> {
        match crate::parse::ParserRegistry::extension_of(name).as_str() {
            "eml" => eml::parse(bytes, name),
            "ics" => ics::parse(bytes, name),
            // The trait-level claim was by mime (extensionless mail/calendar files
            // have no resolvable format split) — refuse rather than guess.
            _ => Err(Error::Parse(crate::error::ParseError::unsupported(
                name,
                "unknown email/calendar extension",
                "",
            ))),
        }
    }
}

/// The [`ParseErrorKind::Malformed`] helper shared by the email parsers.
pub(super) fn malformed(name: &str, message: impl Into<String>) -> Error {
    Error::Parse(crate::error::ParseError::new(
        ParseErrorKind::Malformed,
        name,
        message,
    ))
}

/// Registers the parser under its (mime, ext) keys.
pub fn register(registry: &mut super::ParserRegistry) {
    registry.register(&KEYS, EmailParser);
}

#[cfg(test)]
mod tests;
