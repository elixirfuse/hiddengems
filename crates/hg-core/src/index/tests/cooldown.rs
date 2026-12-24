//! The cooldown regression guard (concurrency follow-up), split from `tests.rs` to
//! keep every file under the 400-line rule: the embedding cooldown must be awaited on
//! the async clock, never slept off on the calling thread.

use std::sync::Arc;

use super::{
    CooldownPolicy, FixedChunker, IndexOptions, IndexPipeline, MockEmbedder, Store, record,
};

/// Regression guard (concurrency follow-up): the cooldown used to sleep the calling
/// thread, wedging the executor. On this single-threaded runtime with paused time, the
/// 90s cooldown and the independent timer below complete in real milliseconds — only
/// possible if the pause is awaited on the async clock; a `thread::sleep` regression
/// stalls the worker for the full 90 seconds and trips the real-time assertion.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_cooldown_awaits_the_async_clock_so_a_worker_keeps_advancing() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let embedder = MockEmbedder::new();
    let policy = CooldownPolicy::from_config(&crate::config::IndexingConfig {
        batches_before_cooldown: 1,
        cooldown_ms: 90_000,
        ..crate::config::IndexingConfig::default()
    });
    let pipeline = IndexPipeline::new(
        store,
        embedder,
        Arc::new(FixedChunker),
        Box::new(policy),
        IndexOptions {
            max_tokens_per_chunk: 4,
            chunk_overlap: 0,
            ..IndexOptions::default()
        },
    );
    let record = record("doc-1", "alpha beta gamma delta epsilon");

    let started = std::time::Instant::now();
    let (result, _) = tokio::join!(
        pipeline.index_document(&record),
        tokio::time::sleep(std::time::Duration::from_secs(45)),
    );
    result.unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "the cooldown blocked the worker thread for {:?}",
        started.elapsed()
    );
}

/// A folder of short files is one batch per document. Counting within each document never
/// reached the threshold, so the longest runs were the ones that got no pause.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn batches_count_across_the_documents_of_a_run() {
    let policy = CooldownPolicy::from_config(&crate::config::IndexingConfig {
        batches_before_cooldown: 2,
        cooldown_ms: 1_000,
        ..crate::config::IndexingConfig::default()
    });
    let pipeline = IndexPipeline::new(
        Arc::new(Store::open_in_memory().unwrap()),
        MockEmbedder::new(),
        Arc::new(FixedChunker),
        Box::new(policy),
        IndexOptions::default(),
    );
    let started = tokio::time::Instant::now();
    for id in ["a", "b", "c", "d"] {
        pipeline.index_document(&record(id, "short")).await.unwrap();
    }
    assert_eq!(started.elapsed(), std::time::Duration::from_secs(2));
}
