//! What has to stay the same from one version to the next, or a library that exists would
//! stop fitting the program: how text is cut, how vectors are stored, what stands before a
//! text when it is embedded, and when a document is embedded again. [`guards`] and
//! [`pipeline`] hold the last two. No test here needs a network or a model; the ones that need
//! the tokenizer say so when it is missing.
//!
//! Whether the model still gives the stored vector is checked beside the provider, in
//! `hg-providers/tests/local_onnx.rs`.

// The shared fixture helpers live beside the other integration tests' doubles; this
// target is rooted at `tests/parity/main.rs`, so the path must be spelled out.
#[path = "../common/mod.rs"]
mod common;

mod guards;
mod pipeline;

use common::golden;
use hiddengems_core::chunk::TokenChunker;
use hiddengems_core::contract::Chunker;
use hiddengems_core::store::{decode_f32_le, encode_f32_le};

fn token_lengths(chunker: &TokenChunker, chunks: &[String]) -> Vec<usize> {
    let tokens = |chunk: &String| chunker.tokenizer().encode(chunk).unwrap().len();
    chunks.iter().map(tokens).collect()
}

fn char_lengths(chunks: &[String]) -> Vec<usize> {
    chunks.iter().map(|chunk| chunk.chars().count()).collect()
}

#[test]
fn the_about_doc_keeps_its_golden_chunks() {
    let Some(chunker) = golden::token_chunker() else {
        eprintln!("skipping: no tokenizer file (set HG_TEST_TOKENIZER_MODEL)");
        return;
    };
    let doc = golden::about_doc();
    let chunks = chunker.chunk(&doc, 480, 0);
    assert_eq!(chunks, golden::about_chunks());
    assert_eq!(chunks.concat(), doc, "the chunks tile the document");

    // With the default overlap: as many chunks, none over the limit, later ones start earlier.
    let overlapping = chunker.chunk(&doc, 480, 5);
    assert_eq!(token_lengths(&chunker, &overlapping), [480, 480, 65]);
    assert_eq!(char_lengths(&overlapping), [1817, 2029, 248]);
}

#[test]
fn the_golden_vector_is_stored_byte_for_byte() {
    let bytes = golden::about_vector();
    let vector = decode_f32_le(&bytes).unwrap();
    assert_eq!(vector.len(), 768);
    let norm: f64 = vector
        .iter()
        .map(|v| f64::from(*v).powi(2))
        .sum::<f64>()
        .sqrt();
    assert!((norm - 1.0).abs() < 1e-6, "norm {norm}");
    assert_eq!(encode_f32_le(&vector), bytes);
}
