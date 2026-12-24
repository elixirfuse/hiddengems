//! rtf extraction (IDX-12): a hand-rolled Rich Text Format control-word stripper (no
//! crate: the text layer is small enough to own). [`token`] splits the bytes; this module tracks
//! groups so `\fonttbl`-style destinations stay out, decodes `\uN` escapes (surrogate
//! pairs included) while swallowing the `\ucN`-sized ANSI fallback that follows, decodes
//! `\'hh` with the code page of the font or document ([`charset`]), and turns paragraph,
//! cell and row marks into whitespace. Of a drawn shape only the text box is read. Corrupted RTF in document text (`\'` with non-hex digits, `\u` without a
//! number) and pathological group nesting fail as `Malformed`; bytes without the
//! `{\rtf` signature refuse as `Unsupported`.

mod charset;
mod dos;
mod token;

use crate::contract::ParsedDocument;
use crate::error::{Error, ParseErrorKind, Result};

use super::malformed;
use charset::Charsets;
use token::{Token, Tokens};

/// Destination control words whose ENTIRE group is metadata/rendering noise, not
/// document text. (`\*` marks unknown destinations for skipping the same way.)
const SKIP_DESTINATIONS: [&str; 28] = [
    "shprslt", // the same shape again, for old readers
    "colortbl",
    "stylesheet",
    "info",
    "pict",
    "object",
    "generator",
    "listtable",
    "listoverridetable",
    "latentstyles",
    "datastore",
    "thematicdata",
    "rsidtbl",
    "xmlnstbl",
    "header",
    "headerl",
    "headerr",
    "headerf",
    "footer",
    "footerl",
    "footerr",
    "footerf",
    "ftnsep",
    "ftnsepc",
    "aftnsep",
    "aftnsepc",
    "fldinst",
    "filetbl",
];

/// Group nesting beyond this is pathological, not a document.
const MAX_DEPTH: usize = 512;

/// Whether a group's content is document text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Skip {
    No,
    /// Metadata, with everything nested inside.
    All,
    /// Right after `\*`: the next control word names the destination.
    Starred,
    /// Inside `\*\shpinst`: drawing properties, except for a `\shptxt` group.
    Shape,
    /// The font table: only the character sets are read.
    Fonts,
}

/// The state a `{` saves and its `}` restores.
#[derive(Clone, Copy)]
struct Group {
    skip: Skip,
    /// The active `\ucN`: how many fallback characters follow each `\uN`.
    fallback: usize,
    /// The active `\fN`.
    font: Option<i64>,
}

/// Parses an RTF byte stream into text.
pub(super) fn parse(bytes: &[u8], name: &str) -> Result<ParsedDocument> {
    // Magic: allow a UTF-8 BOM and whitespace before `{\rtf`; anything else is not RTF.
    let body = bytes
        .strip_prefix(b"\xEF\xBB\xBF")
        .unwrap_or(bytes)
        .trim_ascii_start();
    if !body.starts_with(b"{\\rtf") {
        return Err(Error::Parse(crate::error::ParseError::new(
            ParseErrorKind::Unsupported,
            name,
            "not an rtf file (no `{\\rtf` signature)",
        )));
    }
    let mut walker = Walker {
        name,
        out: String::new(),
        outer: Vec::new(),
        group: Group {
            skip: Skip::No,
            fallback: 1,
            font: None,
        },
        charsets: Charsets::default(),
        bytes: Vec::new(),
        pending: 0,
        high: None,
    };
    for token in Tokens::new(body) {
        walker.token(token)?;
    }
    walker.flush();
    Ok(ParsedDocument {
        text: normalize(&walker.out),
        images: Vec::new(),
        title: None,
        meta: serde_json::json!({ "parser": "rtf" }),
    })
}

struct Walker<'a> {
    name: &'a str,
    out: String,
    /// The saved states of the enclosing groups.
    outer: Vec<Group>,
    group: Group,
    charsets: Charsets,
    /// Text bytes not decoded yet: one character can take two of them.
    bytes: Vec<u8>,
    /// Fallback characters still to swallow after a `\uN`.
    pending: usize,
    /// The first half of a surrogate pair, waiting for the second `\uN`.
    high: Option<u16>,
}

impl Walker<'_> {
    fn token(&mut self, token: Token<'_>) -> Result<()> {
        if !matches!(token, Token::Hex(Some(_)) | Token::Text(_)) {
            self.flush();
        }
        match token {
            Token::Open => {
                if self.outer.len() >= MAX_DEPTH {
                    return Err(malformed(self.name, "rtf nests deeper than 512 groups"));
                }
                self.outer.push(self.group);
                if self.group.skip == Skip::Starred {
                    self.group.skip = Skip::All;
                }
                self.pending = 0; // a brace ends a fallback early
            }
            Token::Close => {
                if let Some(group) = self.outer.pop() {
                    if self.group.skip == Skip::No
                        && group.skip == Skip::Shape
                        && !self.out.ends_with('\n')
                    {
                        self.push('\n'); // the anchoring paragraph goes on here
                    }
                    self.group = group;
                }
                self.pending = 0;
            }
            Token::Word { name, parameter } if self.group.skip != Skip::No => {
                self.skipped_word(name, parameter);
            }
            _ if self.group.skip != Skip::No => {}
            // `\*` marks the group it opens as an ignorable destination.
            Token::Symbol(b'*') => self.group.skip = Skip::Starred,
            Token::Symbol(b'\n') => {
                self.pending = 0;
                self.push('\n'); // an escaped line break means `\par`
            }
            // Control words are never taken as fallback: writers that omit the fallback
            // put the next `\uN` or `\par` there, and losing it is worse than keeping
            // a stray fallback character.
            Token::Word { name, parameter } => {
                self.pending = 0;
                self.word(name, parameter)?;
            }
            Token::Hex(None) => {
                return Err(malformed(self.name, "`\\'` escape is not hexadecimal"));
            }
            _ if self.pending > 0 => self.pending -= 1,
            Token::Hex(Some(byte)) | Token::Text(byte) => self.bytes.push(byte),
            Token::Symbol(byte) => match byte {
                b'\\' | b'{' | b'}' => self.push(byte as char),
                b'~' => self.push(' '), // non-breaking space: one space is plenty
                b'_' => self.push('-'), // non-breaking hyphen
                _ => {}                 // `\-`, `\|`, ... carry no text
            },
        }
        Ok(())
    }

    /// A control word in a group that is not text: it can still start a part that is, or
    /// describe a font.
    fn skipped_word(&mut self, word: &str, parameter: Option<i64>) {
        match (self.group.skip, word) {
            (Skip::Starred, "shpinst") => self.group.skip = Skip::Shape,
            (Skip::Starred, _) => self.group.skip = Skip::All,
            (Skip::Shape, "shptxt") => {
                self.group.skip = Skip::No;
                self.push('\n');
            }
            (Skip::Fonts, "f") => self.charsets.entry = parameter,
            (Skip::Fonts, "fcharset") => self.charsets.set_font(parameter.unwrap_or(0)),
            _ => {}
        }
    }

    fn word(&mut self, word: &str, parameter: Option<i64>) -> Result<()> {
        match word {
            "u" => {
                let Some(code) = parameter else {
                    return Err(malformed(
                        self.name,
                        "`\\u` escape has no numeric parameter",
                    ));
                };
                self.unicode(code);
                self.pending = self.group.fallback;
            }
            "uc" => {
                self.group.fallback = parameter.unwrap_or(1).unsigned_abs().min(64) as usize;
            }
            "par" | "line" | "row" | "nestrow" | "page" | "column" | "sect" => self.push('\n'),
            "tab" | "cell" | "nestcell" => self.push('\t'),
            "emspace" | "enspace" | "qmspace" => self.push(' '),
            "lquote" => self.push('\u{2018}'),
            "rquote" => self.push('\u{2019}'),
            "ldblquote" => self.push('\u{201C}'),
            "rdblquote" => self.push('\u{201D}'),
            "emdash" => self.push('\u{2014}'),
            "endash" => self.push('\u{2013}'),
            "bullet" => self.push('\u{2022}'),
            "f" => self.group.font = parameter,
            "plain" => self.group.font = None,
            "deff" => self.charsets.default_font = parameter,
            "ansicpg" => self.charsets.set_document(parameter.unwrap_or(0)),
            "mac" => self.charsets.set_document(10000),
            "pc" => self.charsets.set_document(437),
            "pca" => self.charsets.set_document(850),
            "fonttbl" => self.group.skip = Skip::Fonts,
            skipped if SKIP_DESTINATIONS.contains(&skipped) => self.group.skip = Skip::All,
            _ => {} // \rtf, \ansi, \deffn, unknown ignored words: no text
        }
        Ok(())
    }

    /// Emits a `\uN` code. The spec stores UTF-16 units as signed 16-bit numbers, but
    /// real writers (TextEdit among them) also use the unsigned form; astral characters
    /// arrive as two escapes. A half without its partner has no character and drops.
    fn unicode(&mut self, code: i64) {
        let unit = match code {
            -0x8000..=0xFFFF => (code & 0xFFFF) as u16,
            _ => {
                // Beyond 16 bits is outside the spec, but the intent is unambiguous.
                if let Some(decoded) = u32::try_from(code).ok().and_then(char::from_u32) {
                    self.push(decoded);
                }
                return;
            }
        };
        let high = self.high.take();
        match unit {
            0xD800..=0xDBFF => self.high = Some(unit),
            0xDC00..=0xDFFF => {
                if let Some(Ok(decoded)) =
                    high.and_then(|high| char::decode_utf16([high, unit]).next())
                {
                    self.push(decoded);
                }
            }
            _ => {
                if let Some(decoded) = char::from_u32(u32::from(unit)) {
                    self.push(decoded);
                }
            }
        }
    }

    /// Decodes the collected bytes. Runs before anything that can change the font.
    fn flush(&mut self) {
        if self.bytes.is_empty() {
            return;
        }
        let encoding = self.charsets.of(self.group.font);
        let text = encoding.decode(&self.bytes);
        self.out.push_str(&text);
        self.high = None;
        self.bytes.clear();
    }

    fn push(&mut self, decoded: char) {
        self.high = None;
        self.out.push(decoded);
    }
}

/// Trims lines, collapses blank-line runs to one blank line.
fn normalize(raw: &str) -> String {
    let lines: Vec<&str> = raw
        .split('\n')
        .map(|line| line.trim_end())
        .collect::<Vec<_>>();
    let mut out = String::with_capacity(raw.len());
    let mut blank = false;
    for line in lines {
        if line.is_empty() {
            if !blank && !out.is_empty() {
                out.push('\n');
            }
            blank = true;
        } else {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
            blank = false;
        }
    }
    out.trim().to_owned()
}
