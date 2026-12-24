//! How the retry budget and the circuit breaker share one call: the breaker counts calls,
//! not attempts, a provider that is given up on costs no more waiting, and a call that
//! outlived its breaker state cannot change the next one.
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
use hiddengems_providers::ProviderChain;
use hiddengems_providers::mock::{MockEmbedder, MockGenerator};
use tokio::sync::Notify;

/// Far less than the 20 s that [`rate_limited`] asks for.
const PROMPT: Duration = Duration::from_secs(2);

fn backoff(max_attempts: u32, cap_ms: u64) -> BackoffConfig {
    BackoffConfig {
        base_ms: 1,
        multiplier: 1.0,
        cap_ms,
        max_attempts,
    }
}

fn breaker(failure_threshold: u32, cooldown_ms: u64) -> CircuitBreakerConfig {
    CircuitBreakerConfig {
        failure_threshold,
        cooldown_ms,
    }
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

fn unavailable() -> Error {
    ProviderError::new("scripted", "503").retryable().into()
}

fn rate_limited() -> Error {
    ProviderError::new("limited", "429")
        .retryable()
        .with_retry_after(Duration::from_secs(20))
        .into()
}

#[tokio::test]
async fn the_default_threshold_leaves_the_default_retry_budget_whole() {
    let generator = Arc::new(MockGenerator::failing("503", true));
    let chain = ProviderChain::new()
        .with_backoff(backoff(5, 2))
        .with_breaker_config(breaker(3, 60_000))
        .generator(
            "only",
            Arc::clone(&generator) as Arc<dyn GenerationProvider>,
        );

    for call in 1..=3 {
        let error = chain.generate(GenRequest::new("q")).await.unwrap_err();
        assert!(error.to_string().contains("503"), "{error}");
        assert_eq!(generator.call_count(), call * 5, "five attempts per call");
    }
    // Three exhausted calls are three failures: only now does the breaker refuse.
    let error = chain.generate(GenRequest::new("q")).await.unwrap_err();
    assert!(error.to_string().contains("circuit breakers open"));
    assert_eq!(generator.call_count(), 15);
}

/// Fails twice in every three calls, so every chain call succeeds on its last attempt.
struct Flaky {
    calls: AtomicUsize,
}

#[async_trait]
impl EmbeddingProvider for Flaky {
    fn id(&self) -> String {
        "flaky@1".into()
    }
    fn dimensions(&self) -> u32 {
        1
    }
    fn max_batch(&self) -> usize {
        1
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        if self.calls.fetch_add(1, Ordering::SeqCst) % 3 < 2 {
            return Err(unavailable());
        }
        Ok(vec![vec![1.0]; inputs.len()])
    }
}

#[tokio::test]
async fn an_embedding_that_succeeds_on_a_retry_never_counts_as_a_failure() {
    let chain = ProviderChain::new()
        .with_backoff(backoff(3, 2))
        .with_breaker_config(breaker(1, 60_000))
        .embedder(
            "flaky",
            Arc::new(Flaky {
                calls: AtomicUsize::new(0),
            }),
        );
    for _ in 0..3 {
        assert_eq!(chain.embed(&[input()]).await.unwrap(), [[1.0]]);
    }
}

#[tokio::test]
async fn a_half_open_probe_is_one_attempt() {
    let generator = Arc::new(MockGenerator::failing("503", true));
    let chain = ProviderChain::new()
        .with_backoff(backoff(4, 2))
        .with_breaker_config(breaker(1, 40))
        .generator(
            "only",
            Arc::clone(&generator) as Arc<dyn GenerationProvider>,
        );
    chain.generate(GenRequest::new("q")).await.unwrap_err();
    assert_eq!(generator.call_count(), 4);

    tokio::time::sleep(Duration::from_millis(60)).await;
    chain.generate(GenRequest::new("q")).await.unwrap_err();
    assert_eq!(generator.call_count(), 5, "a dead provider gets one probe");
}

/// Always asks for a wait far longer than [`PROMPT`].
#[derive(Default)]
struct RateLimited {
    calls: AtomicUsize,
}

#[async_trait]
impl GenerationProvider for RateLimited {
    async fn generate_stream(&self, _: GenRequest, _: &mut OnDelta<'_>) -> Result<GenResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(rate_limited())
    }
}

/// The same for embeddings, in the vector space of [`MockEmbedder`].
struct RateLimitedEmbedder;

#[async_trait]
impl EmbeddingProvider for RateLimitedEmbedder {
    fn id(&self) -> String {
        MockEmbedder::new().id()
    }
    fn dimensions(&self) -> u32 {
        MockEmbedder::new().dimensions()
    }
    fn max_batch(&self) -> usize {
        1
    }
    async fn embed(&self, _: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        Err(rate_limited())
    }
}

#[tokio::test]
async fn a_retry_after_is_not_waited_out_when_another_provider_can_answer() {
    for max_attempts in [1, 5] {
        let limited = Arc::new(RateLimited::default());
        let chain = ProviderChain::new()
            .with_backoff(backoff(max_attempts, 30_000))
            .with_breaker_config(breaker(3, 60_000))
            .generator(
                "limited",
                Arc::clone(&limited) as Arc<dyn GenerationProvider>,
            )
            .generator(
                "spare",
                Arc::new(MockGenerator::with_replies(vec!["spare".into()])),
            )
            .embedder("limited", Arc::new(RateLimitedEmbedder))
            .embedder("spare", Arc::new(MockEmbedder::new()));

        let response = tokio::time::timeout(PROMPT, chain.generate(GenRequest::new("q")))
            .await
            .expect("generation fails over without waiting")
            .unwrap();
        assert_eq!(response.text, "spare");
        assert_eq!(limited.calls.load(Ordering::SeqCst), 1);

        let vectors = tokio::time::timeout(PROMPT, chain.embed(&[input()]))
            .await
            .expect("embedding fails over without waiting")
            .unwrap();
        assert_eq!(vectors.len(), 1);
    }
}

/// Rate limited on every call but the second.
#[derive(Default)]
struct MostlyLimited {
    calls: AtomicUsize,
}

#[async_trait]
impl GenerationProvider for MostlyLimited {
    async fn generate_stream(&self, _: GenRequest, _: &mut OnDelta<'_>) -> Result<GenResponse> {
        if self.calls.fetch_add(1, Ordering::SeqCst) != 1 {
            return Err(rate_limited());
        }
        Ok(GenResponse {
            text: "ok".into(),
            ..GenResponse::default()
        })
    }
}

#[tokio::test]
async fn a_retry_after_is_honored_when_the_other_provider_is_down() {
    let limited = Arc::new(MostlyLimited::default());
    let spare = Arc::new(MockGenerator::failing("503", true));
    let chain = ProviderChain::new()
        .with_backoff(backoff(2, 5))
        .with_breaker_config(breaker(2, 60_000))
        .generator(
            "limited",
            Arc::clone(&limited) as Arc<dyn GenerationProvider>,
        )
        .generator("spare", Arc::clone(&spare) as Arc<dyn GenerationProvider>);

    // The success in between clears the first provider's count, not the spare's, so the
    // third call opens the breaker of the spare alone.
    assert!(chain.generate(GenRequest::new("q")).await.is_err());
    assert!(chain.generate(GenRequest::new("q")).await.is_ok());
    assert!(chain.generate(GenRequest::new("q")).await.is_err());
    assert_eq!(limited.calls.load(Ordering::SeqCst), 3);
    assert_eq!(spare.call_count(), 4, "two exhausted calls");

    // Nobody else can answer now: waiting and trying again is the only way.
    assert!(chain.generate(GenRequest::new("q")).await.is_err());
    assert_eq!(limited.calls.load(Ordering::SeqCst), 5, "budget used");
    assert_eq!(spare.call_count(), 4, "still open");
}

/// Each call waits for its own signal and then ends as scripted.
struct Gated {
    calls: AtomicUsize,
    gates: Vec<(Notify, bool)>,
}

impl Gated {
    /// One entry per call: whether it succeeds.
    fn new(outcomes: &[bool]) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            gates: outcomes.iter().map(|ok| (Notify::new(), *ok)).collect(),
        })
    }

    fn finish(&self, call: usize) {
        self.gates[call].0.notify_one();
    }

    async fn started(&self, calls: usize) {
        while self.calls.load(Ordering::SeqCst) < calls {
            tokio::task::yield_now().await;
        }
    }
}

#[async_trait]
impl GenerationProvider for Gated {
    async fn generate_stream(
        &self,
        _: GenRequest,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<GenResponse> {
        let (gate, succeeds) = &self.gates[self.calls.fetch_add(1, Ordering::SeqCst)];
        gate.notified().await;
        if !succeeds {
            return Err(unavailable());
        }
        on_delta("ok")?;
        Ok(GenResponse {
            text: "ok".into(),
            ..GenResponse::default()
        })
    }
}

/// Call 0 is still running while call 1 opens the breaker and call 2 probes it. However
/// call 0 ends, the probe must stay the only call.
#[tokio::test]
async fn a_call_from_before_the_breaker_opened_cannot_touch_the_probe() {
    #[derive(Clone, Copy, Debug)]
    enum End {
        Success,
        Failure,
        Cancelled,
    }
    for end in [End::Success, End::Failure, End::Cancelled] {
        let gated = Gated::new(&[matches!(end, End::Success), false, true, true]);
        let chain = Arc::new(
            ProviderChain::new()
                .with_backoff(backoff(1, 2))
                .with_breaker_config(breaker(1, 40))
                .generator("gated", Arc::clone(&gated) as Arc<dyn GenerationProvider>),
        );
        let call = || {
            let chain = Arc::clone(&chain);
            tokio::spawn(async move { chain.generate(GenRequest::new("q")).await })
        };

        let stale = call();
        gated.started(1).await;
        let opener = call();
        gated.started(2).await;
        gated.finish(1);
        opener.await.unwrap().unwrap_err();
        tokio::time::sleep(Duration::from_millis(60)).await;
        let probe = call();
        gated.started(3).await;

        match end {
            End::Cancelled => {
                stale.abort();
                assert!(stale.await.unwrap_err().is_cancelled());
            }
            _ => {
                gated.finish(0);
                let _ = stale.await.unwrap();
            }
        }
        // Longer than a cooldown that a stale failure would have restarted.
        tokio::time::sleep(Duration::from_millis(60)).await;
        let refused = tokio::time::timeout(PROMPT, chain.generate(GenRequest::new("q")))
            .await
            .unwrap_or_else(|_| panic!("{end:?}: a second call was admitted beside the probe"))
            .unwrap_err();
        assert!(refused.to_string().contains("circuit breakers open"));

        gated.finish(2);
        assert_eq!(probe.await.unwrap().unwrap().text, "ok");
        gated.finish(3);
        let after = chain.generate(GenRequest::new("q")).await;
        assert_eq!(after.unwrap().text, "ok", "{end:?}: the probe closed it");
    }
}
