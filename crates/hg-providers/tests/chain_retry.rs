//! Review-finding acceptance (single retry budget + half-open probe release):
//!
//! * the `ProviderChain` owns the ONLY retry budget — providers make exactly one
//!   attempt per call, so a chain call with `max_attempts = N` produces exactly N wire
//!   requests (pinned at the wiremock layer for 503 and 429 with/without `Retry-After`);
//! * a `Retry-After` hint survives attempt exhaustion on the final error;
//! * a half-open probe that never resolves (cancelled/timed-out future) or hits a
//!   permanent error releases its slot, so the next call can probe again.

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
use hiddengems_providers::embed::OpenAiEmbedder;
use hiddengems_providers::generation::OpenAiGenerator;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn one_shot_backoff(max_attempts: u32) -> BackoffConfig {
    BackoffConfig {
        base_ms: 1,
        multiplier: 1.0,
        // Retry-After hints clamp to this, keeping the sleeps ~1-2 ms in tests.
        cap_ms: 2,
        max_attempts,
    }
}

fn fast_breaker() -> CircuitBreakerConfig {
    CircuitBreakerConfig {
        failure_threshold: 1,
        cooldown_ms: 40,
    }
}

fn openai_sse() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_string(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
        )
        .append_header("content-type", "text/event-stream")
}

fn embed_input() -> EmbedInput {
    EmbedInput {
        text: Some("q".into()),
        image: None,
        audio: None,
        hint: TaskHint::Query,
        is_query: true,
    }
}

#[tokio::test]
async fn fifty_three_errors_produce_exactly_max_attempts_wire_requests() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path_regex("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(503))
        .expect(2) // "chain max_attempts=2 -> exactly two HTTP requests"
        .mount(&server)
        .await;

    let chain = ProviderChain::new()
        .with_backoff(one_shot_backoff(2))
        .with_breaker_config(CircuitBreakerConfig {
            failure_threshold: 100,
            cooldown_ms: 1,
        })
        .generator(
            "openai",
            Arc::new(OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap())
                as Arc<dyn GenerationProvider>,
        );
    let error = chain
        .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::Provider(e) if e.retryable),
        "exhaustion surfaces the retryable provider error: {error}"
    );
    assert!(error.to_string().contains("503"), "{error}");
}

#[tokio::test]
async fn a_retry_after_hint_survives_attempt_exhaustion() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path_regex("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(429).append_header("retry-after", "7"))
        .expect(2)
        .mount(&server)
        .await;

    let chain = ProviderChain::new()
        .with_backoff(one_shot_backoff(2))
        .with_breaker_config(CircuitBreakerConfig {
            failure_threshold: 100,
            cooldown_ms: 1,
        })
        .generator(
            "openai",
            Arc::new(OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap())
                as Arc<dyn GenerationProvider>,
        );
    let error = chain
        .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
        .await
        .unwrap_err();
    match &error {
        Error::Provider(e) => {
            assert!(e.retryable, "{error}");
            assert_eq!(
                e.retry_after,
                Some(Duration::from_secs(7)),
                "the LAST error's Retry-After reaches the caller"
            );
        }
        other => panic!("provider error expected, got {other:?}"),
    }
}

#[tokio::test]
async fn rate_limits_without_a_hint_retry_within_the_same_budget() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path_regex("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(429))
        .expect(2)
        .mount(&server)
        .await;

    let chain = ProviderChain::new()
        .with_backoff(one_shot_backoff(2))
        .with_breaker_config(CircuitBreakerConfig {
            failure_threshold: 100,
            cooldown_ms: 1,
        })
        .generator(
            "openai",
            Arc::new(OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap())
                as Arc<dyn GenerationProvider>,
        );
    let error = chain
        .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
        .await
        .unwrap_err();
    match &error {
        Error::Provider(e) => {
            assert!(e.retryable, "{error}");
            assert_eq!(e.retry_after, None, "no header, no hint");
        }
        other => panic!("provider error expected, got {other:?}"),
    }
}

#[tokio::test]
async fn the_chain_retries_a_transient_failure_to_success_at_the_wire() {
    let server = MockServer::start().await;
    // One 503, then the real answer: exactly two requests total.
    Mock::given(method("POST"))
        .and(path_regex("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path_regex("/v1/chat/completions"))
        .respond_with(openai_sse())
        .expect(1)
        .mount(&server)
        .await;

    let chain = ProviderChain::new()
        .with_backoff(one_shot_backoff(3))
        .with_breaker_config(CircuitBreakerConfig {
            failure_threshold: 100,
            cooldown_ms: 1,
        })
        .generator(
            "openai",
            Arc::new(OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap())
                as Arc<dyn GenerationProvider>,
        );
    let response = chain
        .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
        .await
        .unwrap();
    assert_eq!(response.text, "ok");
}

#[tokio::test]
async fn the_embedding_path_retries_at_the_chain_too() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(ResponseTemplate::new(503))
        .expect(2) // "embed failover retries live on the chain only"
        .mount(&server)
        .await;

    let chain = ProviderChain::new()
        .with_backoff(one_shot_backoff(2))
        .with_breaker_config(CircuitBreakerConfig {
            failure_threshold: 100,
            cooldown_ms: 1,
        })
        .embedder(
            "openai",
            Arc::new(
                OpenAiEmbedder::new("key", "text-embedding-3-small", 1536, Some(&server.uri()))
                    .unwrap(),
            ) as Arc<dyn EmbeddingProvider>,
        );
    let error = chain.embed(&[embed_input()]).await.unwrap_err();
    assert!(
        matches!(&error, Error::Provider(e) if e.retryable),
        "{error:?}"
    );
}

// -- half-open probe release (review finding 4) --------------------------------

/// Fails once with a retryable 503 (opens the breaker), then with permanent 401s:
/// permanent errors never touch the breaker, so the probe slot must be released by
/// the guard for the next call to be admitted.
struct Scripted {
    calls: AtomicUsize,
}

#[async_trait]
impl GenerationProvider for Scripted {
    async fn generate_stream(
        &self,
        _req: GenRequest,
        _on_delta: &mut OnDelta<'_>,
    ) -> Result<GenResponse> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            return Err(Error::Provider(
                ProviderError::new("scripted", "503 boom").retryable(),
            ));
        }
        Err(Error::Provider(ProviderError::new(
            "scripted",
            "401 unauthorized",
        )))
    }
}

#[tokio::test]
async fn a_permanent_error_releases_the_half_open_probe_slot() {
    let scripted = Arc::new(Scripted {
        calls: AtomicUsize::new(0),
    });
    let chain = Arc::new(
        ProviderChain::new()
            .with_backoff(one_shot_backoff(1))
            .with_breaker_config(fast_breaker())
            .generator(
                "scripted",
                Arc::clone(&scripted) as Arc<dyn GenerationProvider>,
            ),
    );

    // Call 1: retryable failure -> the breaker opens (threshold 1).
    assert!(
        chain
            .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
            .await
            .is_err()
    );
    assert_eq!(scripted.calls.load(Ordering::SeqCst), 1);

    std::thread::sleep(Duration::from_millis(60));

    // Call 2: the half-open probe admits, then the PERMANENT 401 fails the call
    // without touching the breaker — the guard must release the slot.
    let error = chain
        .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("401"), "{error}");
    assert_eq!(scripted.calls.load(Ordering::SeqCst), 2);

    // Call 3: admitted again — a wedged half-open state would refuse it here.
    assert!(
        chain
            .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
            .await
            .is_err()
    );
    assert_eq!(scripted.calls.load(Ordering::SeqCst), 3, "probe re-armed");
}

/// Call 1 fails (opening the breaker), call 2 never resolves, later calls serve.
struct HangSecond {
    calls: AtomicUsize,
}

#[async_trait]
impl GenerationProvider for HangSecond {
    async fn generate_stream(
        &self,
        _req: GenRequest,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<GenResponse> {
        match self.calls.fetch_add(1, Ordering::SeqCst) {
            0 => {
                return Err(Error::Provider(
                    ProviderError::new("hanging", "503 boom").retryable(),
                ));
            }
            1 => std::future::pending::<()>().await,
            _ => {}
        }
        on_delta("recovered")?;
        Ok(GenResponse {
            text: "recovered".into(),
            ..GenResponse::default()
        })
    }
}

#[tokio::test]
async fn a_cancelled_probe_frees_the_slot_for_the_next_call() {
    let hanging = Arc::new(HangSecond {
        calls: AtomicUsize::new(0),
    });
    let chain = ProviderChain::new()
        .with_backoff(one_shot_backoff(1))
        .with_breaker_config(fast_breaker())
        .generator(
            "hanging",
            Arc::clone(&hanging) as Arc<dyn GenerationProvider>,
        );

    // Call 1 opens the breaker, so that call 2 really is a half-open probe.
    assert!(chain.generate(GenRequest::new("q")).await.is_err());
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Call 2 hangs until the timeout drops the future mid-await.
    let outcome = tokio::time::timeout(
        Duration::from_millis(80),
        chain.generate(GenRequest::new("q")),
    )
    .await;
    assert!(outcome.is_err(), "the probe hangs and times out");
    assert_eq!(hanging.calls.load(Ordering::SeqCst), 2);

    // Call 3 goes through: the cancelled probe's slot was released.
    let response = chain
        .generate(GenRequest::new("q"))
        .await
        .expect("the released slot admits the next probe");
    assert_eq!(response.text, "recovered");
    assert_eq!(hanging.calls.load(Ordering::SeqCst), 3);
}
