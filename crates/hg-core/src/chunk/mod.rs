//! Chunkers (IDX-3): split document text into embedding-sized pieces.
//!
//! - [`TokenChunker`] counts what the search model counts, so a passage never exceeds what it
//!   reads. Tokenizer file resolution and the `HG_TEST_TOKENIZER_MODEL` override live in
//!   [`token`]; `tests/parity/` holds how a text is cut.
//! - [`CharChunker`] is the fallback when no tokenizer file is available.
//!
//! All engines honor the `Chunker` contract (`max_tokens`, `overlap`) and never split a
//! unit: windows advance by `max_tokens - overlap` units so consecutive chunks share the
//! tail `overlap` units.

mod char;
mod token;

pub use char::CharChunker;
pub use token::{ENV_TOKENIZER_MODEL, TokenChunker, Tokenizer};
