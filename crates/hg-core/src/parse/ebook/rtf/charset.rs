//! The code pages behind `\'hh` bytes: the document's (`\ansicpgN`) and those of single
//! fonts (`\fcharsetN` in the font table), which WordPad uses for every other script.

use std::borrow::Cow;
use std::collections::HashMap;

use encoding_rs::*;

use super::dos;

/// A character encoding resolved from `\ansicpgN`, `\pc`/`\pca`, or `\fcharsetN`.
#[derive(Clone, Copy)]
pub(super) enum CodePage {
    Encoding(&'static Encoding),
    Cp437,
    Cp850,
}

impl CodePage {
    pub(super) fn decode<'a>(self, bytes: &'a [u8]) -> Cow<'a, str> {
        match self {
            Self::Encoding(encoding) => encoding.decode_without_bom_handling(bytes).0,
            Self::Cp437 => Cow::Owned(dos::decode_single_byte(bytes, &dos::CP437)),
            Self::Cp850 => Cow::Owned(dos::decode_single_byte(bytes, &dos::CP850)),
        }
    }
}

/// The fonts of one document and the encodings they imply.
pub(super) struct Charsets {
    document: CodePage,
    /// `\deffN`: the font of text that names none.
    pub default_font: Option<i64>,
    /// The font table entry being read.
    pub entry: Option<i64>,
    fonts: HashMap<i64, CodePage>,
}

impl Default for Charsets {
    fn default() -> Self {
        Self {
            document: CodePage::Encoding(WINDOWS_1252),
            default_font: None,
            entry: None,
            fonts: HashMap::new(),
        }
    }
}

impl Charsets {
    /// `\ansicpgN`. An unknown number keeps Windows-1252.
    pub(super) fn set_document(&mut self, code_page: i64) {
        self.document = match code_page {
            437 => CodePage::Cp437,
            850 => CodePage::Cp850,
            874 => CodePage::Encoding(WINDOWS_874),
            932 => CodePage::Encoding(SHIFT_JIS),
            936 => CodePage::Encoding(GBK),
            949 => CodePage::Encoding(EUC_KR),
            950 => CodePage::Encoding(BIG5),
            1250 => CodePage::Encoding(WINDOWS_1250),
            1251 => CodePage::Encoding(WINDOWS_1251),
            1253 => CodePage::Encoding(WINDOWS_1253),
            1254 => CodePage::Encoding(WINDOWS_1254),
            1255 => CodePage::Encoding(WINDOWS_1255),
            1256 => CodePage::Encoding(WINDOWS_1256),
            1257 => CodePage::Encoding(WINDOWS_1257),
            1258 => CodePage::Encoding(WINDOWS_1258),
            10000 => CodePage::Encoding(MACINTOSH),
            65001 => CodePage::Encoding(UTF_8),
            _ => CodePage::Encoding(WINDOWS_1252),
        };
    }

    /// `\fcharsetN` of the current font table entry. 0 (ANSI), 1 (default) and unknown
    /// numbers say nothing: writers put 0 on fonts whose text is in the document's page.
    pub(super) fn set_font(&mut self, charset: i64) {
        let encoding = match charset {
            77 => CodePage::Encoding(MACINTOSH),
            128 => CodePage::Encoding(SHIFT_JIS),
            129 => CodePage::Encoding(EUC_KR),
            134 => CodePage::Encoding(GBK),
            136 => CodePage::Encoding(BIG5),
            161 => CodePage::Encoding(WINDOWS_1253),
            162 => CodePage::Encoding(WINDOWS_1254),
            163 => CodePage::Encoding(WINDOWS_1258),
            177 => CodePage::Encoding(WINDOWS_1255),
            178 => CodePage::Encoding(WINDOWS_1256),
            186 => CodePage::Encoding(WINDOWS_1257),
            204 => CodePage::Encoding(WINDOWS_1251),
            222 => CodePage::Encoding(WINDOWS_874),
            238 => CodePage::Encoding(WINDOWS_1250),
            255 => CodePage::Cp437,
            _ => return,
        };
        if let Some(font) = self.entry {
            self.fonts.insert(font, encoding);
        }
    }

    /// The encoding of text in `font`.
    pub(super) fn of(&self, font: Option<i64>) -> CodePage {
        font.or(self.default_font)
            .and_then(|font| self.fonts.get(&font).copied())
            .unwrap_or(self.document)
    }
}
