//! How a document was cut is part of what makes it up to date (RV-19): a document cut by
//! the character fallback is cut again once a tokenizer is there, and never the other way.

use std::sync::Arc;

use hiddengems_core::chunk::CharChunker;
use hiddengems_core::contract::{Chunker, SourceRecord, SourceType};
use hiddengems_core::index::{
    DEFAULT_RAG_ENGINE, IndexOptions, IndexPipeline, IndexStatus, NoThrottle,
};
use hiddengems_core::store::Store;

mod common;

use common::{AnyEmbedder, source};

/// Stands in for the real tokenizer: one token is one word.
struct Words;

impl Chunker for Words {
    fn chunk(&self, text: &str, max_tokens: usize, _overlap: usize) -> Vec<String> {
        let words: Vec<&str> = text.split(' ').collect();
        words
            .chunks(max_tokens)
            .map(|part| part.join(" "))
            .collect()
    }

    fn unit(&self) -> &'static str {
        "tokens"
    }
}

fn pipeline(store: &Arc<Store>, chunker: impl Chunker + 'static) -> IndexPipeline {
    IndexPipeline::new(
        Arc::clone(store),
        Arc::new(AnyEmbedder),
        Arc::new(chunker),
        Box::new(NoThrottle),
        IndexOptions {
            max_tokens_per_chunk: 20,
            chunk_overlap: 0,
            ..IndexOptions::default()
        },
    )
}

fn note() -> SourceRecord {
    SourceRecord {
        content: "ask about the budget and the harbour before the end of the week".into(),
        ..source("note", None)
    }
}

/// Indexes `record`; whether it was embedded, and what is recorded about the cut.
async fn index(
    store: &Arc<Store>,
    chunker: impl Chunker + 'static,
    record: &SourceRecord,
) -> (bool, Option<String>) {
    let pipeline = pipeline(store, chunker);
    let status = pipeline.index_document(record).await.unwrap().status;
    assert!(!matches!(status, IndexStatus::Failed { .. }), "{status:?}");
    let id = &record.document_id;
    assert!(
        pipeline.indexed_with_current_settings(id).unwrap(),
        "`hgem ingest` skips a file by this answer, so it has to agree"
    );
    let state = store.doc_state(id, DEFAULT_RAG_ENGINE).unwrap().unwrap();
    (matches!(status, IndexStatus::Indexed { .. }), state.chunker)
}

fn cut_by(unit: &str) -> Option<String> {
    Some(unit.to_owned())
}

#[tokio::test]
async fn a_tokenizer_that_arrives_later_cuts_the_document_again_once() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let first = index(&store, CharChunker::new(), &note()).await;
    assert_eq!(first, (true, cut_by("characters")));
    assert!(
        !pipeline(&store, Words)
            .indexed_with_current_settings("note")
            .unwrap()
    );
    assert_eq!(
        index(&store, Words, &note()).await,
        (true, cut_by("tokens"))
    );
    assert_eq!(store.chunks_of("note").unwrap().len(), 1);
    assert_eq!(
        index(&store, Words, &note()).await,
        (false, cut_by("tokens"))
    );
}

#[tokio::test]
async fn a_tokenizer_that_is_gone_does_not_undo_the_better_cut() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    index(&store, Words, &note()).await;
    let again = index(&store, CharChunker::new(), &note()).await;
    assert_eq!(again, (false, cut_by("tokens")));
    // New content has to be indexed either way, and then says how it was cut.
    let mut changed = note();
    changed.content.push_str(", and ask again");
    let changed = index(&store, CharChunker::new(), &changed).await;
    assert_eq!(changed, (true, cut_by("characters")));
}

#[tokio::test]
async fn a_picture_is_not_embedded_again_for_a_tokenizer() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let picture = SourceRecord {
        content: String::new(),
        source_type: SourceType::Image,
        image: Some(b"pixels".to_vec()),
        ..source("ask budget", Some("ask budget.png"))
    };
    let first = index(&store, CharChunker::new(), &picture).await;
    assert_eq!(first, (true, cut_by("whole")));
    assert_eq!(
        index(&store, Words, &picture).await,
        (false, cut_by("whole"))
    );
}
