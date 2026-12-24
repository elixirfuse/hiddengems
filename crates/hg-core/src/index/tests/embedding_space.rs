//! Invariant 1 is checked before embedding: refusing only at the store write would spend
//! hours (or API money) embedding a folder that can never be written.

use super::*;

/// [`MockEmbedder`] under another model id.
struct OtherModel(Arc<MockEmbedder>);

#[async_trait]
impl EmbeddingProvider for OtherModel {
    fn id(&self) -> EmbeddingModelId {
        "mock/other@4".to_owned()
    }
    fn dimensions(&self) -> u32 {
        4
    }
    fn max_batch(&self) -> usize {
        2
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        self.0.embed(inputs).await
    }
}

fn other_pipeline(store: &Arc<Store>, embedder: &Arc<MockEmbedder>) -> IndexPipeline {
    IndexPipeline::new(
        Arc::clone(store),
        Arc::new(OtherModel(Arc::clone(embedder))),
        Arc::new(FixedChunker),
        Box::new(NoThrottle),
        IndexOptions::default(),
    )
}

#[tokio::test]
async fn a_foreign_index_is_refused_before_any_embed_call() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let first = MockEmbedder::new();
    pipeline(Arc::clone(&store), first)
        .index_document(&record("doc-1", "alpha"))
        .await
        .unwrap();

    let other = MockEmbedder::new();
    let result = other_pipeline(&store, &other)
        .index_document(&record("doc-2", "beta"))
        .await
        .unwrap();
    let IndexStatus::Failed { message } = &result.status else {
        panic!("{result:?}");
    };
    assert!(message.contains("mock/hash@4"), "{message}");
    assert_eq!(
        other.call_count(),
        0,
        "refused before spending the embedding"
    );
}

#[tokio::test]
async fn the_only_document_can_still_move_to_another_model() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    pipeline(Arc::clone(&store), MockEmbedder::new())
        .index_document(&record("doc-1", "alpha"))
        .await
        .unwrap();
    let result = other_pipeline(&store, &MockEmbedder::new())
        .index_document(&record("doc-1", "alpha"))
        .await
        .unwrap();
    assert!(
        matches!(result.status, IndexStatus::Indexed { .. }),
        "{result:?}"
    );
}
