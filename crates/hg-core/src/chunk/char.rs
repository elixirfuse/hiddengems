//! The character chunker (IDX-3): the fallback when no tokenizer file is available.
//!
//! Windows of `max_tokens` characters stepping `max_tokens - overlap` characters. It
//! keeps the index usable without the SentencePiece model, but a "token" here is one `char`,
//! so passages are shorter than the model could take.

use crate::contract::Chunker;

/// Character-window chunker.
#[derive(Debug, Default)]
pub struct CharChunker;

impl CharChunker {
    /// The [`Chunker::unit`] of the fallback.
    pub const UNIT: &'static str = "characters";

    pub fn new() -> Self {
        Self
    }
}

impl Chunker for CharChunker {
    fn unit(&self) -> &'static str {
        Self::UNIT
    }

    fn chunk(&self, text: &str, max_tokens: usize, overlap: usize) -> Vec<String> {
        if max_tokens == 0 || text.is_empty() {
            return Vec::new();
        }
        let step = max_tokens.saturating_sub(overlap).max(1);
        let boundaries: Vec<usize> = text
            .char_indices()
            .map(|(byte_idx, _)| byte_idx)
            .chain(std::iter::once(text.len()))
            .collect();
        let total = boundaries.len() - 1;
        let mut chunks = Vec::new();
        let mut start = 0usize;
        while start < total {
            let end = (start + max_tokens).min(total);
            let slice = &text[boundaries[start]..boundaries[end]];
            if !slice.trim().is_empty() {
                chunks.push(slice.to_owned());
            }
            if end == total {
                break;
            }
            start += step;
        }
        chunks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_cover_the_text_without_gaps() {
        let chunker = CharChunker::new();
        let chunks = chunker.chunk("abcdefghij", 4, 0);
        assert_eq!(chunks, ["abcd", "efgh", "ij"]);
        assert_eq!(chunks.concat(), "abcdefghij");
    }

    #[test]
    fn overlap_repeats_the_tail_characters() {
        let chunker = CharChunker::new();
        let chunks = chunker.chunk("abcdefgh", 4, 2);
        assert_eq!(chunks, ["abcd", "cdef", "efgh"]);
        for pair in chunks.windows(2) {
            let tail: String = pair[0]
                .chars()
                .rev()
                .take(2)
                .collect::<Vec<_>>()
                .iter()
                .rev()
                .collect();
            assert!(pair[1].starts_with(&tail), "{chunks:?}");
        }
    }

    #[test]
    fn multibyte_characters_are_not_split() {
        let chunker = CharChunker::new();
        let text = "日本語テキスト";
        let chunks = chunker.chunk(text, 2, 0);
        assert_eq!(chunks, ["日本", "語テ", "キス", "ト"]);
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn empty_and_degenerate_inputs() {
        let chunker = CharChunker::new();
        assert!(chunker.chunk("", 10, 5).is_empty());
        assert!(chunker.chunk("abc", 0, 0).is_empty());
        // overlap >= max saturates the step instead of looping forever.
        let chunks = chunker.chunk("abcdef", 2, 400);
        assert_eq!(chunks.first().map(String::as_str), Some("ab"));
    }
}
