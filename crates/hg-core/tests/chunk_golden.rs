//! How the example text is cut without a tokenizer, and that the bundled tokenizer is the one
//! that the model needs. `parity/` checks the cut with it.

mod common;

use common::golden;
use hiddengems_core::chunk::CharChunker;
use hiddengems_core::contract::Chunker;

#[test]
fn char_engine_covers_the_about_doc_without_loss() {
    let doc = golden::about_doc();
    // Without overlap, character windows tile the document exactly.
    let chunks = CharChunker::new().chunk(&doc, 480, 0);
    assert_eq!(chunks.concat(), doc, "char windows tile the document");
    assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 480));
}

#[test]
fn the_tokenizer_model_has_the_vocabulary_of_the_model() {
    let Some(chunker) = golden::token_chunker() else {
        eprintln!("skipping: no tokenizer file (set HG_TEST_TOKENIZER_MODEL)");
        return;
    };
    assert_eq!(chunker.tokenizer().vocab_size(), 262_144);
}
