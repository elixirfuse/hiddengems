//! The fixtures in `tests/golden/`:
//!
//! - `about_doc.txt`: a text about hiddengems, written for these tests;
//! - `about_doc_chunk_{0,1,2}.txt`: that text as [`TokenChunker`] cuts it at 480 tokens;
//! - `about_doc_vector.f32`: the vector that `embeddinggemma-2-onnx` gives the first of them,
//!   768 little-endian f32;
//! - `tokenizer.model`: the SentencePiece model (vocab 262144) of `google/embeddinggemma-2` at
//!   the revision that `src/models/mod.rs` pins, Apache-2.0 (`tokenizer.LICENSE`);
//!   `HG_TEST_TOKENIZER_MODEL` may point at a local copy instead.

use std::path::{Path, PathBuf};

use hiddengems_core::chunk::{TokenChunker, Tokenizer};

pub fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden")
}

pub fn about_doc() -> String {
    std::fs::read_to_string(golden_dir().join("about_doc.txt")).expect("golden about-doc")
}

pub fn about_chunks() -> Vec<String> {
    (0..3)
        .map(|i| {
            std::fs::read_to_string(golden_dir().join(format!("about_doc_chunk_{i}.txt")))
                .expect("golden chunk")
        })
        .collect()
}

pub fn about_vector() -> Vec<u8> {
    std::fs::read(golden_dir().join("about_doc_vector.f32")).expect("golden vector")
}

/// The real tokenizer from the first candidate that exists, or `None` on a
/// checkout without it. Callers skip then, and say so.
pub fn token_chunker() -> Option<TokenChunker> {
    let path = Tokenizer::default_model_candidates(None)
        .into_iter()
        .find(|path| path.is_file())?;
    Some(TokenChunker::new(Tokenizer::open(path).unwrap()))
}
