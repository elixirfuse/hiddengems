//! The SentencePiece token chunker (IDX-3).
//!
//! It tokenizes with the search model's own SentencePiece model (vocab 262144) and fills
//! chunks greedily to `max_tokens`, cutting between tokens. Where it cuts decides what is in
//! the library, so `tests/parity/` holds the result for a known text.
//!
//! The stored `chunk_overlap` (5) is recorded per document (invariant 6) and is a window
//! back-step here, so a sentence that is cut is still whole near one of the edges. With
//! `overlap = 0` the chunks tile the document exactly.

use std::path::{Path, PathBuf};

use crate::contract::Chunker;
use crate::error::{Error, Result};

/// The `HG_*`-style env override that points the golden tests (and local runs) at a
/// tokenizer file outside the repository, so they work without the bundled fixture.
pub const ENV_TOKENIZER_MODEL: &str = "HG_TEST_TOKENIZER_MODEL";

/// A loaded SentencePiece model. Thin wrapper over the `sentencepiece` bindings, kept
/// behind a named type so callers (providers, IDX-4) tokenize with the same model file
/// the chunker uses.
#[derive(Debug)]
pub struct Tokenizer {
    processor: sentencepiece::SentencePieceProcessor,
}

impl Tokenizer {
    /// Loads a `.model` file (raw SentencePiece protobuf, e.g. the tokenizer of
    /// `google/embeddinggemma-2`).
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let processor = sentencepiece::SentencePieceProcessor::open(path.as_ref())
            .map_err(|e| Error::config(path.as_ref().display().to_string(), e.to_string()))?;
        Ok(Self { processor })
    }

    /// Resolves the tokenizer file the current environment provides, trying in order:
    ///
    /// 1. `HG_TEST_TOKENIZER_MODEL` — an explicit local copy;
    /// 2. `<models_dir>/embeddinggemma-2-onnx/tokenizer.model` — the model-manager
    ///    layout (`hgem models download embeddinggemma-2-onnx`, IDX-17); the tokenizer
    ///    ships with the local-onnx model set;
    /// 3. the repository fixture `tests/golden/tokenizer.model` (dev checkouts). Last,
    ///    because merely looking for it makes macOS ask for a folder permission when the
    ///    checkout is in Documents.
    pub fn open_default(models_dir: Option<&Path>) -> Result<Self> {
        let candidates = Self::default_model_candidates(models_dir);
        let path = candidates
            .iter()
            .find(|path| path.is_file())
            .ok_or_else(|| {
                Error::config(
                    "tokenizer model",
                    format!(
                        "no tokenizer found; tried {} (set {ENV_TOKENIZER_MODEL} or run \
                         `hgem models download`)",
                        candidates
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )
            })?;
        Self::open(path)
    }

    /// The candidate paths [`Tokenizer::open_default`] checks, for diagnostics.
    pub fn default_model_candidates(models_dir: Option<&Path>) -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        if let Ok(env_path) = std::env::var(ENV_TOKENIZER_MODEL) {
            candidates.push(PathBuf::from(env_path));
        }
        if let Some(models_dir) = models_dir {
            // The model-manager layout (IDX-17): the tokenizer file ships with the
            // local-onnx model set, flat in its directory.
            candidates.push(
                models_dir
                    .join(crate::models::LOCAL_MODEL_NAME)
                    .join("tokenizer.model"),
            );
        }
        candidates
            .push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/tokenizer.model"));
        candidates
    }

    /// Vocabulary size (EmbeddingGemma's tokenizer: 262144).
    pub fn vocab_size(&self) -> usize {
        self.processor.len()
    }

    /// The id used to pad batches to a common length (`<pad>` in the Gemma vocab), if
    /// the model defines one.
    pub fn pad_id(&self) -> Option<u32> {
        self.processor.pad_id()
    }

    /// The start-of-sequence id (`<bos>`), if the model defines one.
    pub fn bos_id(&self) -> Option<u32> {
        self.processor.bos_id()
    }

    /// The end-of-sequence id (`<eos>`), if the model defines one.
    pub fn eos_id(&self) -> Option<u32> {
        self.processor.eos_id()
    }

    /// Token ids for `text`, without `<bos>`/`<eos>`: the chunker counts and cuts on
    /// these, so a model that needs framing adds it itself.
    pub fn encode(&self, text: &str) -> Result<Vec<u32>> {
        Ok(self
            .processor
            .encode(text)
            .map_err(sp_error)?
            .into_iter()
            .map(|piece| piece.id)
            .collect())
    }

    /// Text for token ids.
    pub fn decode(&self, ids: &[u32]) -> Result<String> {
        self.processor.decode_piece_ids(ids).map_err(sp_error)
    }
}

/// Whether a piece is a UTF-8 continuation byte, spelled `<0x80>` to `<0xBF>`.
fn is_continuation_byte(piece: &str) -> bool {
    piece
        .strip_prefix("<0x")
        .and_then(|rest| rest.strip_suffix('>'))
        .and_then(|digits| u8::from_str_radix(digits, 16).ok())
        .is_some_and(|byte| (0x80..=0xBF).contains(&byte))
}

fn sp_error(error: sentencepiece::SentencePieceError) -> Error {
    Error::config("tokenizer model", error.to_string())
}

/// About how much text goes through the tokenizer at a time. It makes an object for each
/// token, about 100 bytes for each byte of text, so a whole large file took gigabytes.
const ENCODE_BYTES: usize = 64 * 1024;

/// Where to end the next part of `text` so that encoding the parts gives the same tokens as
/// encoding the whole. No token of the EmbeddingGemma vocabulary has a line break beside
/// another character, and only `>\u{2581}</` has a space after one (`\u{2581}` is how the
/// model spells a space). Text with no such place stays whole.
fn encode_cut(text: &str) -> usize {
    let from = text.floor_char_boundary(ENCODE_BYTES);
    let mut before = None;
    for (at, next) in text[from..].char_indices() {
        if let Some(before) = before.replace(next) {
            let line = (before == '\n') != (next == '\n');
            if line || (next == ' ' && !matches!(before, ' ' | '\u{2581}' | '>')) {
                return from + at;
            }
        }
    }
    text.len()
}

/// Greedy SentencePiece-token fill: encode once, window the ids, decode each window.
///
/// Without byte-fallback characters window `i` starts at `i * (max_tokens - overlap)` so consecutive chunks share the
/// tail `overlap` tokens; no token is ever split because windows always align to token
/// boundaries. A character outside the vocabulary takes several byte tokens; a window that
/// would cut one ends before it, or it would decode to `\u{FFFD}` on both sides.
#[derive(Debug)]
pub struct TokenChunker {
    tokenizer: Tokenizer,
}

impl TokenChunker {
    pub fn new(tokenizer: Tokenizer) -> Self {
        Self { tokenizer }
    }

    pub fn tokenizer(&self) -> &Tokenizer {
        &self.tokenizer
    }

    /// The token ids of `text`, and for each whether it is a later byte of a character that
    /// is not in the vocabulary.
    fn tokens(&self, mut text: &str) -> Result<(Vec<u32>, Vec<bool>)> {
        let (mut ids, mut inside) = (Vec::new(), Vec::new());
        while !text.is_empty() {
            let (part, rest) = text.split_at(encode_cut(text));
            for piece in self.tokenizer.processor.encode(part).map_err(sp_error)? {
                ids.push(piece.id);
                inside.push(is_continuation_byte(&piece.piece));
            }
            text = rest;
        }
        Ok((ids, inside))
    }
}

impl Chunker for TokenChunker {
    fn unit(&self) -> &'static str {
        "tokens"
    }

    fn chunk(&self, text: &str, max_tokens: usize, overlap: usize) -> Vec<String> {
        if max_tokens == 0 {
            return Vec::new();
        }
        let (ids, inside) = match self.tokens(text) {
            Ok(tokens) => tokens,
            Err(err) => {
                tracing::warn!(error = %err, "TokenChunker::encode failed; returning no chunks");
                return Vec::new();
            }
        };
        if ids.is_empty() {
            return Vec::new();
        }
        let step = max_tokens.saturating_sub(overlap).max(1);
        // The last cut in `after + 1..=at` that splits no character. A character with more
        // tokens than that stays whole.
        let cut = |after: usize, at: usize| {
            let is_cut = |at: &usize| !inside.get(*at).is_some_and(|inside| *inside);
            let mut before = (after + 1..=at).rev();
            before
                .find(is_cut)
                .unwrap_or_else(|| (at..ids.len()).find(is_cut).unwrap_or(ids.len()))
        };
        let mut chunks = Vec::new();
        let mut start = 0usize;
        while start < ids.len() {
            let end = cut(start, (start + max_tokens).min(ids.len()));
            match self.tokenizer.decode(&ids[start..end]) {
                Ok(text) => {
                    // Whitespace-only spans (empty input, blank lines) carry no indexable
                    // text — the pipeline would filter them.
                    if !text.trim().is_empty() {
                        chunks.push(text);
                    }
                }
                Err(err) => {
                    tracing::warn!(start, end, error = %err, "TokenChunker::decode failed");
                }
            }
            if end == ids.len() {
                break;
            }
            start = cut(start, (start + step).min(end));
        }
        chunks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loads the repository fixture (or the env override); skipped when neither exists,
    /// so a fresh clone without the 4.7 MB fixture still passes the rest of the suite.
    fn tokenizer() -> Option<Tokenizer> {
        let candidates = Tokenizer::default_model_candidates(None);
        let path = candidates.iter().find(|path| path.is_file())?;
        Some(Tokenizer::open(path).unwrap())
    }

    #[test]
    fn the_models_dir_candidate_is_the_model_manager_layout() {
        let dir = tempfile::tempdir().unwrap();
        let candidates = Tokenizer::default_model_candidates(Some(dir.path()));
        assert!(
            candidates.contains(
                &dir.path()
                    .join(crate::models::LOCAL_MODEL_NAME)
                    .join("tokenizer.model")
            )
        );
    }

    #[test]
    fn overlap_windows_share_their_tail_tokens() {
        let Some(tokenizer) = tokenizer() else { return };
        let chunker = TokenChunker::new(tokenizer);
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa".repeat(20);
        let chunks = chunker.chunk(&text, 12, 4);
        assert!(chunks.len() > 2, "{}", chunks.len());
        for pair in chunks.windows(2) {
            let tail = chunker.tokenizer().encode(&pair[0]).unwrap();
            let head = chunker.tokenizer().encode(&pair[1]).unwrap();
            // The first `overlap` tokens of chunk i+1 are the last `overlap` of chunk i.
            assert_eq!(head[..4], tail[tail.len() - 4..]);
        }
        assert!(
            chunks.iter().all(|chunk| chunk.len() < text.len()),
            "chunks are bounded"
        );
    }

    #[test]
    fn encoding_in_parts_gives_the_tokens_of_the_whole() {
        let Some(tokenizer) = tokenizer() else { return };
        let chunker = TokenChunker::new(tokenizer);
        // Each repeats a stretch that puts a part's end at a different kind of place.
        for unit in [
            "Plain words, no line breaks at all. ",
            "line one\n\n\nline two\r\n\tindented\n",
            "<a> </a> <b>  </b>> </c>",
            "a \u{2581} b\u{2581}  \u{2581}c   d",
            "日本語のテキスト 🦀🦀 \u{10FFFF} é ñ\n",
            "nospacesorlinebreaks",
        ] {
            let text = unit.repeat(3 * ENCODE_BYTES / unit.len() + 1);
            let (ids, inside) = chunker.tokens(&text).unwrap();
            assert_eq!(ids.len(), inside.len());
            assert!(ids == chunker.tokenizer().encode(&text).unwrap(), "{unit}");
        }
        let prose = "words and words ".repeat(ENCODE_BYTES);
        assert!(encode_cut(&prose) < ENCODE_BYTES + 16, "it does cut");
    }

    #[test]
    fn empty_and_tiny_inputs_yield_no_or_one_chunks() {
        let Some(tokenizer) = tokenizer() else { return };
        let chunker = TokenChunker::new(tokenizer);
        assert!(chunker.chunk("", 480, 5).is_empty());
        assert!(chunker.chunk("   \n\t", 480, 5).is_empty());
        assert_eq!(chunker.chunk("short", 480, 5), ["short"]);
        // Zero max_tokens refuses rather than looping.
        assert!(chunker.chunk("short", 0, 0).is_empty());
    }

    #[test]
    fn max_zero_and_degenerate_overlaps_are_safe() {
        let Some(tokenizer) = tokenizer() else { return };
        let chunker = TokenChunker::new(tokenizer);
        // overlap >= max_tokens saturates the step to 1, still terminates.
        let chunks = chunker.chunk("one two three four five six", 4, 400);
        assert!(!chunks.is_empty());
    }

    #[test]
    fn the_bundled_tokenizer_has_the_embeddinggemma_vocabulary() {
        let Some(tokenizer) = tokenizer() else { return };
        assert_eq!(tokenizer.vocab_size(), 262_144);
    }
}
