//! Counting usage must not hold up anything else in the program.
#![cfg(feature = "mock")]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use hiddengems_core::contract::{EmbedInput, EmbeddingProvider, GenRequest, GenerationProvider};
use hiddengems_core::store::Store;
use hiddengems_providers::ProviderChain;
use hiddengems_providers::chain::ledger::UsageLedger;
use hiddengems_providers::mock::{MockEmbedder, MockGenerator};

/// How long another program keeps the database to itself. The ledger waits for up to 5 s.
const BUSY: Duration = Duration::from_millis(600);

/// Runs `call` on a chain with a ledger while the database is busy, on a single thread, and
/// returns how often a 10 ms timer fired meanwhile.
async fn ticks_during(
    call: impl AsyncFnOnce(&ProviderChain),
) -> (u32, Arc<Store>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.db");
    let store = Arc::new(Store::open(&path).unwrap());
    let chain = ProviderChain::new()
        .generator("mock", Arc::new(MockGenerator::new()))
        .embedder("mock", Arc::new(MockEmbedder::new()))
        .with_ledger(Arc::new(UsageLedger::new(Arc::clone(&store))));

    let (locked, is_locked) = mpsc::channel();
    let other = std::thread::spawn(move || {
        let other = Store::open(path).unwrap();
        // The change runs inside the write transaction.
        let hold = |_: &mut serde_json::Value| {
            locked.send(()).unwrap();
            std::thread::sleep(BUSY);
        };
        other.update_kv("busy", hold).unwrap();
    });
    is_locked.recv().unwrap();

    let ticks = Arc::new(AtomicU32::new(0));
    let timer = tokio::spawn({
        let ticks = Arc::clone(&ticks);
        async move {
            loop {
                tokio::time::sleep(Duration::from_millis(10)).await;
                ticks.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    call(&chain).await;
    let during = ticks.load(Ordering::Relaxed);
    timer.abort();
    other.join().unwrap();
    (during, store, dir)
}

#[tokio::test]
async fn counting_an_answer_does_not_block_other_tasks() {
    let (ticks, store, _dir) = ticks_during(async |chain| {
        chain.generate(GenRequest::new("hello")).await.unwrap();
    })
    .await;
    assert!(ticks >= 5, "the timer fired only {ticks} times");
    // Counted before the answer is returned, or a program that then ends loses it.
    let entry = store.kv_get("ledger/gen/mock").unwrap().unwrap();
    assert_eq!(entry["calls"], 1);
}

#[tokio::test]
async fn counting_vectors_does_not_block_other_tasks() {
    let input = EmbedInput {
        text: Some("hello".into()),
        image: None,
        audio: None,
        hint: hiddengems_core::contract::TaskHint::Query,
        is_query: true,
    };
    let (ticks, store, _dir) = ticks_during(async |chain| {
        chain.embed(&[input]).await.unwrap();
    })
    .await;
    assert!(ticks >= 5, "the timer fired only {ticks} times");
    let entry = store.kv_get("ledger/embed/mock").unwrap().unwrap();
    assert_eq!(entry["tokens"], 1);
}
