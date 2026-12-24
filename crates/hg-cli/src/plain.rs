//! Output without control characters. Titles, passages, file names and answers come from
//! files that anyone may have written, and a terminal obeys escape sequences in them: they
//! can retitle the window, hide text or, in some terminals, write the clipboard.

use std::io::{Result, Write};

/// Passes everything on except control characters other than line breaks and tabs.
pub(crate) struct Plain<W>(pub W);

impl<W: Write> Write for Plain<W> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        self.0.write_all(&clean(bytes))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> Result<()> {
        self.0.flush()
    }
}

/// `bytes` of UTF-8 text without them. Text arrives in whole characters, so the two bytes of
/// U+0080 to U+009F, which some terminals also obey, are never in separate calls.
fn clean(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while let [byte, after @ ..] = rest {
        rest = match (byte, after) {
            (0xC2, [0x80..=0x9F, after @ ..]) => after,
            (b'\n' | b'\t' | b' '..=0x7E | 0x80.., _) => {
                out.push(*byte);
                after
            }
            _ => after,
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_control_characters_are_removed() {
        let mut plain = Plain(Vec::new());
        write!(plain, "a\u{1b}[31mb\r\n\tü € 🫨\u{7f}\u{9b}2J \u{a0}Â").unwrap();
        let shown = String::from_utf8(plain.0).unwrap();
        assert_eq!(shown, "a[31mb\n\tü € 🫨2J \u{a0}Â");
    }
}
