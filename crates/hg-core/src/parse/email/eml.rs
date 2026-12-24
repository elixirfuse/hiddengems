//! eml extraction (IDX-12): the RFC-822 headers worth indexing (Subject/From/To/Cc/
//! Date) plus the body. Of alternatives the plain version wins in either order (review
//! finding 12), and html, through the html parser's extraction, is used when no plain part
//! has content (many senders ship an empty plain twin);
//! the Subject becomes the document title. A chosen body that cannot be decoded (bad
//! quoted-printable, broken base64) is corrupt input and fails as `Malformed` — never silent
//! truncation. A version that is not chosen cannot fail the mail (RV-29). A forwarded mail
//! follows the body, with its own headers.

use mailparse::{MailHeaderMap, ParsedMail};

use super::malformed;
use crate::contract::{ImageAsset, ParsedDocument};
use crate::error::Result;
use crate::parse::embedded_images::{
    MAX_EMBEDDED_IMAGES, MAX_TOTAL_EMBEDDED_IMAGE_BYTES, validate_embedded_image,
};
use crate::parse::html::{self, NodeBudget};

/// The headers printed (in order) ahead of the body, when present.
const HEADERS: [&str; 5] = ["Subject", "From", "To", "Cc", "Date"];

/// Parses an eml message.
pub(super) fn parse(bytes: &[u8], name: &str) -> Result<ParsedDocument> {
    let mut scan = Scan {
        attachments: 0,
        forwarded: 0,
        budget: NodeBudget::default(),
        images: Vec::new(),
        image_bytes: 0,
        name,
    };
    let message = scan.message(bytes)?;
    let embedded_images = scan.images.len();
    Ok(ParsedDocument {
        text: message.text,
        images: scan.images,
        title: message.subject,
        meta: serde_json::json!({
            "parser": "eml",
            "html_body": message.html,
            "attachments": scan.attachments,
            "embedded_images": embedded_images,
        }),
    })
}

/// The text of one inline part, or why it has none. The error counts only if the part is
/// chosen for the body.
struct Piece {
    html: bool,
    text: Result<String>,
}

/// One mail as text: its headers, then its body.
struct Message {
    subject: Option<String>,
    text: String,
    html: bool,
}

/// How many mails inside each other are read. Each may use as much stack as the first.
const MAX_FORWARDED: usize = 4;

/// The depth-first walk over the parts of a mail.
struct Scan<'a> {
    /// Attachments and binary parts: counted, never decoded.
    attachments: usize,
    /// How many mails the current one is inside of.
    forwarded: usize,
    /// Shared by every html part, so many small bombs cost no more than one.
    budget: NodeBudget,
    images: Vec<ImageAsset>,
    image_bytes: usize,
    name: &'a str,
}

impl Scan<'_> {
    fn collect_image(&mut self, part: &ParsedMail<'_>) {
        if self.images.len() >= MAX_EMBEDDED_IMAGES
            || self.image_bytes >= MAX_TOTAL_EMBEDDED_IMAGE_BYTES
        {
            return;
        }
        let Ok(raw) = part.get_body_raw() else {
            return;
        };
        if self.image_bytes.saturating_add(raw.len()) > MAX_TOTAL_EMBEDDED_IMAGE_BYTES {
            return;
        }
        let Some((mime, _, _)) = validate_embedded_image(&raw, self.name) else {
            return;
        };
        self.image_bytes += raw.len();
        self.images.push(ImageAsset {
            bytes: raw,
            mime: Some(mime),
        });
    }
    fn message(&mut self, bytes: &[u8]) -> Result<Message> {
        let mail = mailparse::parse_mail(bytes)
            .map_err(|error| malformed(self.name, format!("rfc822 parse failed: {error}")))?;
        let body = self.collect(&mail);
        let html = body.iter().any(|piece| piece.html);
        let mut texts = body
            .into_iter()
            .map(|piece| piece.text)
            .collect::<Result<Vec<String>>>()?;
        let body_text = match texts.len() {
            1 => texts.remove(0),
            _ => {
                let texts: Vec<&str> = texts.iter().map(|text| text.trim_end()).collect();
                texts.join("\n\n")
            }
        };
        let mut text = String::new();
        let mut subject = None;
        for header in HEADERS {
            let Some(value) = mail.headers.get_first_value(header) else {
                continue;
            };
            if header == "Subject" {
                subject = Some(value.clone()).filter(|value| !value.is_empty());
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(header);
            text.push_str(": ");
            text.push_str(value.trim());
        }
        if !body_text.is_empty() {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&body_text);
        }
        Ok(Message {
            subject,
            text,
            html,
        })
    }

    /// A mail inside this one, whether shown or attached. One that cannot be read counts as
    /// an attachment: the mail around it is still good.
    fn forwarded(&mut self, part: &ParsedMail<'_>) -> Vec<Piece> {
        let message = if self.forwarded < MAX_FORWARDED {
            self.forwarded += 1;
            let bytes = part.get_body_raw().ok();
            let message = bytes.and_then(|bytes| self.message(&bytes).ok());
            self.forwarded -= 1;
            message
        } else {
            None
        };
        match message {
            Some(message) if !message.text.trim().is_empty() => vec![Piece {
                // Not a version of the text around it, even if it was written in html.
                html: false,
                text: Ok(message.text),
            }],
            _ => {
                self.attachments += 1;
                Vec::new()
            }
        }
    }

    /// The pieces of `part` that belong to the body, in message order. Never a blank one.
    fn collect(&mut self, part: &ParsedMail<'_>) -> Vec<Piece> {
        let mime = part.ctype.mimetype.to_ascii_lowercase();
        if mime == "message/rfc822" {
            return self.forwarded(part);
        }
        let is_raster_image = mime.starts_with("image/") && mime != "image/svg+xml";
        if is_raster_image {
            self.collect_image(part);
        }
        if matches!(
            part.get_content_disposition().disposition,
            mailparse::DispositionType::Attachment
        ) {
            self.attachments += 1;
            return Vec::new();
        }
        if mime.starts_with("multipart/") {
            let parts = part.subparts.iter().map(|part| self.collect(part));
            let parts: Vec<Vec<Piece>> = parts.filter(|pieces| !pieces.is_empty()).collect();
            return if mime == "multipart/alternative" {
                best_version(parts)
            } else {
                joined(parts)
            };
        }
        if !mime.starts_with("text/") && !mime.is_empty() {
            self.attachments += 1;
            return Vec::new();
        }
        let html = mime == "text/html";
        if !html && mime != "text/plain" && !mime.is_empty() {
            return Vec::new();
        }
        let decoded = part
            .get_body()
            .map_err(|error| malformed(self.name, format!("body decode failed ({mime}): {error}")));
        let text = if html {
            decoded
                .and_then(|page| Ok(html::extract(&page, false, &mut self.budget, self.name)?.text))
        } else {
            decoded
        };
        match &text {
            Ok(text) if text.trim().is_empty() => Vec::new(),
            _ => vec![Piece { html, text }],
        }
    }
}

/// Alternatives are versions of one text: the first plain one that can be read, else the
/// first that can be read.
fn best_version(mut versions: Vec<Vec<Piece>>) -> Vec<Piece> {
    let readable = |pieces: &Vec<Piece>| pieces.iter().all(|piece| piece.text.is_ok());
    let plain = |pieces: &Vec<Piece>| pieces.iter().all(|piece| !piece.html);
    let best = versions
        .iter()
        .position(|pieces| plain(pieces) && readable(pieces))
        .or_else(|| versions.iter().position(readable))
        .unwrap_or(0);
    if versions.is_empty() {
        return Vec::new();
    }
    versions.swap_remove(best)
}

/// Other multiparts are one text in pieces. When it starts with plain text, html parts are
/// twins of it that the sender did not mark as alternatives. When it starts with html, a
/// plain part is more text, such as the footer a mailing list adds.
fn joined(parts: Vec<Vec<Piece>>) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = parts.into_iter().flatten().collect();
    if pieces.first().is_some_and(|first| !first.html) {
        pieces.retain(|piece| !piece.html);
    }
    pieces
}
