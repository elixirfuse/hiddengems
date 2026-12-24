//! IDX-14 acceptance: fault injection over `ProviderChain` — failover from a broken
//! primary to a secondary, the circuit breaker's open/reject/half-open lifecycle,
//! retryable-vs-non-retryable classification, the invariant-1 embedding failover
//! guard, and the `kv` usage ledger. Fully offline: the scripted mock doubles never
//! touch a network or a model.
//!
//! Attempt accounting: every test uses `max_attempts = 1`, so one chain call makes
//! exactly one attempt per provider — breaker counts line up with call counts.

use std::sync::Arc;

use hiddengems_core::config::{BackoffConfig, CircuitBreakerConfig};
use hiddengems_core::contract::{
    EmbedInput, EmbeddingProvider, GenRequest, GenerationProvider, TaskHint,
};
use hiddengems_core::error::Error;
use hiddengems_core::store::Store;
use hiddengems_providers::ProviderChain;
use hiddengems_providers::chain::ledger::UsageLedger;
use hiddengems_providers::mock::{MockEmbedder, MockGenerator};

fn fast_backoff() -> BackoffConfig {
    BackoffConfig {
        base_ms: 1,
        multiplier: 1.0,
        cap_ms: 2,
        max_attempts: 1,
    }
}

fn fast_breaker() -> CircuitBreakerConfig {
    CircuitBreakerConfig {
        failure_threshold: 3,
        cooldown_ms: 40,
    }
}

#[tokio::test]
async fn generation_fails_over_from_a_broken_primary_to_the_secondary() {
    let broken = Arc::new(MockGenerator::failing("500 boom", true));
    let secondary = Arc::new(MockGenerator::with_replies(vec!["secondary answer".into()]));
    let chain = Arc::new(
        ProviderChain::new()
            .with_backoff(fast_backoff())
            .with_breaker_config(fast_breaker())
            .generator(
                "primary",
                Arc::clone(&broken) as Arc<dyn GenerationProvider>,
            )
            .generator(
                "secondary",
                Arc::clone(&secondary) as Arc<dyn GenerationProvider>,
            ),
    );

    let response = chain
        .generate_stream(GenRequest::new("hello"), &mut |_| Ok(()))
        .await
        .unwrap();
    assert_eq!(response.text, "secondary answer");
    assert_eq!(broken.call_count(), 1, "one attempt on the broken primary");
    assert_eq!(secondary.call_count(), 1);
}

#[tokio::test]
async fn the_breaker_opens_after_three_consecutive_failures_and_rejects_while_open() {
    let broken = Arc::new(MockGenerator::failing("503 down", true));
    let secondary = Arc::new(MockGenerator::with_replies(vec!["fallback".into()]));
    let chain = Arc::new(
        ProviderChain::new()
            .with_backoff(fast_backoff())
            .with_breaker_config(fast_breaker())
            .generator(
                "primary",
                Arc::clone(&broken) as Arc<dyn GenerationProvider>,
            )
            .generator(
                "secondary",
                Arc::clone(&secondary) as Arc<dyn GenerationProvider>,
            ),
    );

    for _ in 0..3 {
        let response = chain
            .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
            .await
            .unwrap();
        assert_eq!(response.text, "fallback");
    }
    assert_eq!(broken.call_count(), 3, "three consecutive failed calls");

    // Call 4: the breaker is open, so the primary is never contacted again.
    let response = chain
        .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
        .await
        .unwrap();
    assert_eq!(response.text, "fallback");
    assert_eq!(
        broken.call_count(),
        3,
        "the open breaker rejects without a call"
    );
}

#[tokio::test]
async fn an_open_breaker_on_every_provider_refuses_the_call() {
    let broken = Arc::new(MockGenerator::failing("503 down", true));
    let chain = Arc::new(
        ProviderChain::new()
            .with_backoff(fast_backoff())
            .with_breaker_config(fast_breaker())
            .generator(
                "primary",
                Arc::clone(&broken) as Arc<dyn GenerationProvider>,
            ),
    );
    for _ in 0..3 {
        assert!(
            chain
                .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
                .await
                .is_err()
        );
    }
    assert_eq!(broken.call_count(), 3);
    let error = chain
        .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("circuit breakers open"),
        "all-open chain reports the breaker, not the provider: {error}"
    );
}

#[tokio::test]
async fn the_half_open_probe_recovers_a_healed_provider() {
    // Fails exactly 3 times, then serves; the breaker opens at the 3rd failure.
    let healing = Arc::new(MockGenerator::failing_then(
        3,
        "503 down",
        true,
        "recovered!",
    ));
    let chain = Arc::new(
        ProviderChain::new()
            .with_backoff(fast_backoff())
            .with_breaker_config(fast_breaker()) // 40 ms cooldown
            .generator(
                "primary",
                Arc::clone(&healing) as Arc<dyn GenerationProvider>,
            ),
    );

    for _ in 0..3 {
        assert!(
            chain
                .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
                .await
                .is_err(),
            "calls 1-3 fail while the provider is broken"
        );
    }
    std::thread::sleep(std::time::Duration::from_millis(60));
    let response = chain
        .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
        .await
        .unwrap();
    assert_eq!(
        response.text, "recovered!",
        "the half-open probe went through"
    );
    // Closed again: the next call reaches the provider as well.
    let response = chain
        .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
        .await
        .unwrap();
    assert_eq!(response.text, "recovered!");
    assert_eq!(healing.call_count(), 5);
}

#[tokio::test]
async fn non_retryable_failures_stop_immediately_without_a_breaker_trip() {
    let unauthorized = Arc::new(MockGenerator::failing("401 unauthorized", false));
    let secondary = Arc::new(MockGenerator::with_replies(vec!["never".into()]));
    let chain = Arc::new(
        ProviderChain::new()
            .with_backoff(fast_backoff())
            .with_breaker_config(fast_breaker())
            .generator(
                "primary",
                Arc::clone(&unauthorized) as Arc<dyn GenerationProvider>,
            )
            .generator(
                "secondary",
                Arc::clone(&secondary) as Arc<dyn GenerationProvider>,
            ),
    );

    // 401 is permanent: the call fails at once, no failover, no breaker counting.
    for calls in 1..=4 {
        let error = chain
            .generate_stream(GenRequest::new("q"), &mut |_| Ok(()))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("401"), "{error}");
        assert_eq!(unauthorized.call_count(), calls, "attempted on every call");
        assert_eq!(
            secondary.call_count(),
            0,
            "permanent errors never fail over"
        );
    }
}

#[tokio::test]
async fn embedding_failover_serves_from_an_equal_dimension_secondary() {
    let embedder = Arc::new(
        ProviderChain::new()
            .with_backoff(fast_backoff())
            .with_breaker_config(fast_breaker())
            .embedder("primary", Arc::new(MockEmbedder::failing("500", true)))
            .embedder("secondary", Arc::new(MockEmbedder::new())),
    );
    let input = EmbedInput {
        text: Some("query".into()),
        image: None,
        audio: None,
        hint: TaskHint::Query,
        is_query: true,
    };
    let vectors = embedder.embed(&[input]).await.unwrap();
    assert_eq!(vectors.len(), 1);
    assert_eq!(
        embedder.dimensions(),
        8,
        "the chain reports the primary's dims"
    );
    assert_eq!(embedder.id(), "mock/hash@8");
}

#[tokio::test]
async fn embedding_failover_halts_with_dim_mismatch_on_a_dimension_change() {
    // Invariant-1 guard: the secondary reports 4 dims where the index space is 8-d.
    let embedder = Arc::new(
        ProviderChain::new()
            .with_backoff(fast_backoff())
            .with_breaker_config(fast_breaker())
            .embedder("primary", Arc::new(MockEmbedder::failing("500", true)))
            .embedder("tiny", Arc::new(MockEmbedder::with_dims(4))),
    );
    let input = EmbedInput {
        text: Some("query".into()),
        image: None,
        audio: None,
        hint: TaskHint::Query,
        is_query: true,
    };
    let error = embedder.embed(&[input]).await.unwrap_err();
    match error {
        Error::DimMismatch { expected, got, .. } => {
            assert_eq!((expected, got), (8, 4), "{error}");
            let text = error.to_string();
            assert!(text.contains("dimension mismatch"), "{text}");
            assert!(
                text.contains("hgem reindex"),
                "the actionable hint is present: {text}"
            );
        }
        other => panic!("expected DimMismatch, got {other:?}"),
    }
}

#[tokio::test]
async fn the_ledger_records_generation_usage_into_the_kv_store() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let chain = Arc::new(
        ProviderChain::new()
            .with_backoff(fast_backoff())
            .with_breaker_config(fast_breaker())
            .generator("mock", Arc::new(MockGenerator::new()))
            .with_ledger(Arc::new(UsageLedger::new(Arc::clone(&store)))),
    );
    chain
        .generate_stream(GenRequest::new("count my tokens please"), &mut |_| Ok(()))
        .await
        .unwrap();
    chain
        .generate_stream(GenRequest::new("again"), &mut |_| Ok(()))
        .await
        .unwrap();

    let entry = store
        .kv_get("ledger/gen/mock")
        .unwrap()
        .expect("ledger written");
    assert_eq!(entry["calls"], 2);
    assert!(entry["output_tokens"].as_u64().unwrap() > 0, "{entry}");
    assert!(entry["input_tokens"].as_u64().unwrap() > 0, "{entry}");
}

#[tokio::test]
async fn equal_width_different_models_never_share_vectors() {
    struct Other;
    #[async_trait::async_trait]
    impl EmbeddingProvider for Other {
        fn id(&self) -> String {
            "mock/other@8".into()
        }
        fn dimensions(&self) -> u32 {
            8
        }
        fn max_batch(&self) -> usize {
            1
        }
        async fn embed(&self, _: &[EmbedInput]) -> hiddengems_core::Result<Vec<Vec<f32>>> {
            panic!("incompatible fallback was called")
        }
    }
    let chain = ProviderChain::new()
        .with_backoff(fast_backoff())
        .embedder("primary", Arc::new(MockEmbedder::failing("503", true)))
        .embedder("secondary", Arc::new(Other));
    let input = EmbedInput {
        text: Some("query".into()),
        image: None,
        audio: None,
        hint: TaskHint::Query,
        is_query: true,
    };
    assert!(
        matches!(chain.embed(&[input]).await, Err(Error::DimMismatch {
        expected_model, got_model, expected:8, got:8
    }) if expected_model == "mock/hash@8" && got_model == "mock/other@8")
    );
}

#[tokio::test]
async fn pictures_need_every_provider_and_get_the_smallest_limit() {
    struct Seeing(Option<u32>);
    #[async_trait::async_trait]
    impl EmbeddingProvider for Seeing {
        fn id(&self) -> String {
            "mock/seeing@8".into()
        }
        fn dimensions(&self) -> u32 {
            8
        }
        fn max_batch(&self) -> usize {
            1
        }
        fn vision_capacity(&self) -> Option<u32> {
            self.0
        }
        async fn embed(&self, _: &[EmbedInput]) -> hiddengems_core::Result<Vec<Vec<f32>>> {
            unreachable!()
        }
    }
    let capacity = |limits: &[Option<u32>]| {
        limits
            .iter()
            .fold(ProviderChain::new(), |chain, limit| {
                chain.embedder("seeing", Arc::new(Seeing(*limit)))
            })
            .vision_capacity()
    };
    assert_eq!(capacity(&[]), None);
    assert_eq!(capacity(&[Some(280)]), Some(280));
    assert_eq!(capacity(&[Some(280), Some(70)]), Some(70));
    assert_eq!(capacity(&[Some(280), None]), None);
}
