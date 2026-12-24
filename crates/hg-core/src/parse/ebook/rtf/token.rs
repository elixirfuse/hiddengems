//! The RTF tokenizer: splits the byte stream into group braces, control words, control
//! symbols and text bytes. It knows nothing about destinations, so escaped braces and
//! `\binN` payloads read the same inside skipped groups as in document text (a walker
//! that skipped raw bytes there would lose track of the group nesting).

/// One lexical unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Token<'a> {
    /// `{`
    Open,
    /// `}`
    Close,
    /// `\word` with its optional numeric parameter. `\binN` payloads are consumed here.
    Word {
        name: &'a str,
        parameter: Option<i64>,
    },
    /// `\'hh`; `None` when the two digits are missing or not hexadecimal.
    Hex(Option<u8>),
    /// `\` plus one non-letter; an escaped line break arrives as `b'\n'`.
    Symbol(u8),
    /// A plain text byte. Raw line breaks are source formatting and never appear.
    Text(u8),
}

/// Iterates the tokens of `bytes`.
pub(super) struct Tokens<'a> {
    bytes: &'a [u8],
    cursor: usize,
}

impl<'a> Tokens<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, cursor: 0 }
    }

    /// Consumes bytes while `keep` holds and returns them.
    fn take_while(&mut self, keep: impl Fn(u8) -> bool) -> &'a [u8] {
        let rest = &self.bytes[self.cursor..];
        let end = rest
            .iter()
            .position(|byte| !keep(*byte))
            .unwrap_or(rest.len());
        self.cursor += end;
        &rest[..end]
    }

    /// Reads the control sequence whose backslash was just consumed.
    fn control(&mut self) -> Option<Token<'a>> {
        let byte = *self.bytes.get(self.cursor)?;
        if byte.is_ascii_alphabetic() {
            return Some(self.word());
        }
        self.cursor += 1;
        Some(match byte {
            b'\'' => {
                let digits = self.bytes.get(self.cursor..self.cursor + 2);
                let decoded = digits
                    .filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))
                    .and_then(|digits| std::str::from_utf8(digits).ok())
                    .and_then(|digits| u8::from_str_radix(digits, 16).ok());
                if decoded.is_some() {
                    self.cursor += 2;
                }
                Token::Hex(decoded)
            }
            // `\` CR LF is one break: the LF left behind is raw and drops.
            b'\r' | b'\n' => Token::Symbol(b'\n'),
            other => Token::Symbol(other),
        })
    }

    fn word(&mut self) -> Token<'a> {
        let name = self.take_while(|byte| byte.is_ascii_alphabetic());
        let name = std::str::from_utf8(name).unwrap_or("");
        let number_start = self.cursor;
        let mut parameter = None;
        if matches!(self.bytes.get(self.cursor), Some(byte) if byte.is_ascii_digit() || *byte == b'-')
        {
            self.cursor += 1;
            self.take_while(|byte| byte.is_ascii_digit());
            parameter = std::str::from_utf8(&self.bytes[number_start..self.cursor])
                .ok()
                .and_then(|number| number.parse::<i64>().ok());
        }
        if self.bytes.get(self.cursor) == Some(&b' ') {
            self.cursor += 1; // the single-space delimiter is consumed, not text
        }
        if name == "bin" {
            // N raw bytes that are never document text, clamped to what is left.
            let length = usize::try_from(parameter.unwrap_or(0)).unwrap_or(0);
            self.cursor += length.min(self.bytes.len() - self.cursor);
        }
        Token::Word { name, parameter }
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        self.take_while(|byte| matches!(byte, b'\r' | b'\n'));
        let byte = *self.bytes.get(self.cursor)?;
        self.cursor += 1;
        match byte {
            b'{' => Some(Token::Open),
            b'}' => Some(Token::Close),
            b'\\' => self.control(),
            text => Some(Token::Text(text)),
        }
    }
}
