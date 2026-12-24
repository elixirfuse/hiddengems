//! What indexing stores beside the text, and when it pauses (RV-46).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hiddengems_core::chunk::CharChunker;
use hiddengems_core::contract::{SourceRecord, SourceType};
use hiddengems_core::index::{
    IndexOptions, IndexPipeline, IndexStatus, NoThrottle, SkipReason, ThrottlePolicy,
};
use hiddengems_core::store::Store;

mod common;

use common::{MODEL, embedder, source};

fn pipeline(store: &Arc<Store>, throttle: Box<dyn ThrottlePolicy>) -> IndexPipeline {
    IndexPipeline::new(
        Arc::clone(store),
        Arc::new(embedder()),
        Arc::new(CharChunker::new()),
        throttle,
        IndexOptions::default(),
    )
}

fn note(name: Option<&str>) -> SourceRecord {
    SourceRecord {
        content: "ask budget".into(),
        embedding_model_id: "whatever the caller says".into(),
        ..source("note", name)
    }
}

#[tokio::test]
async fn a_new_title_is_stored_without_embedding_again() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let pipeline = pipeline(&store, Box::new(NoThrottle));
    pipeline.index_document(&note(Some("Old"))).await.unwrap();

    for (name, stored) in [(Some("New"), "New"), (None, "New")] {
        let result = pipeline.index_document(&note(name)).await.unwrap();
        let skipped = IndexStatus::Skipped {
            reason: SkipReason::ContentUnchanged,
        };
        assert_eq!(result.status, skipped);
        assert_eq!(
            store.document_name("note").unwrap().as_deref(),
            Some(stored)
        );
    }
}

#[tokio::test]
async fn the_source_names_the_model_that_embedded_it() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let pipeline = pipeline(&store, Box::new(NoThrottle));
    pipeline.index_document(&note(None)).await.unwrap();
    let row = store.source("note").unwrap().unwrap();
    assert_eq!(row.record.embedding_model_id, MODEL);
}

struct Counting(Arc<AtomicUsize>);

impl ThrottlePolicy for Counting {
    fn after_batch(&self, _batch_index: usize, batch_size: usize) -> Duration {
        self.0.fetch_add(batch_size, Ordering::Relaxed);
        Duration::ZERO
    }
}

#[tokio::test]
async fn a_folder_of_pictures_takes_the_same_pauses_as_text() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedded = Arc::new(AtomicUsize::new(0));
    let pipeline = IndexPipeline::new(
        Arc::clone(&store),
        Arc::new(common::AnyEmbedder),
        Arc::new(CharChunker::new()),
        Box::new(Counting(Arc::clone(&embedded))),
        IndexOptions::default(),
    );
    for n in 0..3 {
        let picture = SourceRecord {
            source_type: SourceType::Image,
            image: Some(vec![n]),
            ..source(&format!("picture-{n}"), None)
        };
        pipeline.try_index_document(&picture, None).await.unwrap();
    }
    assert_eq!(embedded.load(Ordering::Relaxed), 3);
}
