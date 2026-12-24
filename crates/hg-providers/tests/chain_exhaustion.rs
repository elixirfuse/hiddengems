//! What the chain does once a call can only end one way: it does not sleep before
//! reporting a failure nobody will retry, and a ledger it cannot write does not take a
//! finished answer away.
#![cfg(feature = "mock")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use hiddengems_core::config::{BackoffConfig, CircuitBreakerConfig};
use hiddengems_core::contract::{
    EmbedInput, EmbeddingProvider, GenRequest, GenResponse, GenerationProvider, OnDelta, TaskHint,
};
use hiddengems_core::error::{Error, ProviderError, Result};
use hiddengems_core::store::Store;
use hiddengems_providers::ProviderChain;
use hiddengems_providers::chain::ledger::UsageLedger;
use hiddengems_providers::mock::{MockEmbedder, MockGenerator};

/// Always asks for a wait far longer than [`PROMPT`].
#[derive(Default)]
struct RateLimited {
    calls: AtomicUsize,
}

impl RateLimited {
    fn fail<T>(&self) -> Result<T> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(Error::Provider(
            ProviderError::new("limited", "429")
                .retryable()
                .with_retry_after(Duration::from_secs(20)),
        ))
    }
}

#[async_trait]
impl GenerationProvider for RateLimited {
    async fn generate_stream(&self, _: GenRequest, _: &mut OnDelta<'_>) -> Result<GenResponse> {
        self.fail()
    }
}

#[async_trait]
impl EmbeddingProvider for RateLimited {
    fn id(&self) -> String {
        "limited@8".into()
    }
    fn dimensions(&self) -> u32 {
        8
    }
    fn max_batch(&self) -> usize {
        1
    }
    async fn embed(&self, _: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        self.fail()
    }
}

const PROMPT: Duration = Duration::from_secs(2);

/// A retry budget of one attempt, so the first failure is also the last.
fn chain() -> ProviderChain {
    ProviderChain::new()
        .with_backoff(BackoffConfig {
            base_ms: 1,
            multiplier: 1.0,
            cap_ms: 30_000,
            max_attempts: 1,
        })
        .with_breaker_config(CircuitBreakerConfig {
            failure_threshold: 1,
            cooldown_ms: 60_000,
        })
}

fn input() -> EmbedInput {
    EmbedInput {
        text: Some("q".into()),
        image: None,
        audio: None,
        hint: TaskHint::Query,
        is_query: true,
    }
}

#[tokio::test]
async fn generation_does_not_sleep_after_its_last_attempt() {
    let limited = Arc::new(RateLimited::default());
    let chain = chain().generator("only", Arc::clone(&limited) as Arc<dyn GenerationProvider>);
    let error = tokio::time::timeout(PROMPT, chain.generate(GenRequest::new("q")))
        .await
        .expect("nothing is left to wait for")
        .unwrap_err();
    assert!(error.to_string().contains("429"), "{error}");
    assert_eq!(limited.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn embedding_does_not_sleep_after_its_last_attempt() {
    let limited = Arc::new(RateLimited::default());
    let chain = chain().embedder("only", Arc::clone(&limited) as Arc<dyn EmbeddingProvider>);
    let error = tokio::time::timeout(PROMPT, chain.embed(&[input()]))
        .await
        .expect("nothing is left to wait for")
        .unwrap_err();
    assert!(error.to_string().contains("429"), "{error}");
    assert_eq!(limited.calls.load(Ordering::SeqCst), 1);
}

/// SQLite accepts deeper JSON than the store parses back, so this entry makes every
/// ledger update fail while the rest of the store works.
fn ledger_that_cannot_be_updated() -> Arc<UsageLedger> {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let nested = (0..200).fold(serde_json::json!(1), |inner, _| serde_json::json!([inner]));
    for key in ["ledger/gen/mock", "ledger/embed/mock"] {
        store.kv_set(key, &nested).unwrap();
    }
    let ledger = Arc::new(UsageLedger::new(store));
    assert!(ledger.record_embed("mock", 1).is_err());
    ledger
}

#[tokio::test]
async fn a_failed_ledger_write_keeps_the_finished_result() {
    let chain = chain()
        .generator(
            "mock",
            Arc::new(MockGenerator::with_replies(vec!["answer".into()])),
        )
        .embedder("mock", Arc::new(MockEmbedder::new()))
        .with_ledger(ledger_that_cannot_be_updated());
    let response = chain.generate(GenRequest::new("q")).await.unwrap();
    assert_eq!(response.text, "answer");
    assert_eq!(chain.embed(&[input()]).await.unwrap().len(), 1);
}
