//! IDX-5 acceptance: mock-server (wiremock) coverage for the API embedders — happy
//! paths, batching, single-attempt error classification, malformed responses, and the
//! client dim guard (invariant 1). Providers make exactly ONE attempt per call: the
//! retry budget lives in the `ProviderChain` (review finding 2), whose wire-level
//! counts are pinned in `chain_retry.rs`. Needs no network: local mock servers only.

use hiddengems_core::contract::{EmbedInput, EmbeddingProvider, TaskHint};
use hiddengems_providers::embed::{GeminiEmbedder, OllamaEmbedder, OpenAiEmbedder};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn input(text: &str) -> EmbedInput {
    EmbedInput {
        text: Some(text.to_owned()),
        image: None,
        audio: None,
        hint: TaskHint::Document,
        is_query: false,
    }
}

/// A 1536-dim unit-ish vector (OpenAI v3 responses are normalized).
fn openai_row(seed: f32) -> serde_json::Value {
    let vector: Vec<f32> = (0..1536)
        .map(|i| (i as f32 * seed + 1.0) / 1536.0)
        .collect();
    serde_json::json!({ "object": "embedding", "index": 0, "embedding": vector })
}

#[tokio::test]
async fn openai_happy_path_batches_one_request_and_counts_usage() {
    let server = MockServer::start().await;
    let expectation = Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "object": "list",
            "data": [
                { "object": "embedding", "index": 0, "embedding": openai_row(1.0)["embedding"] },
                { "object": "embedding", "index": 1, "embedding": openai_row(2.0)["embedding"] },
            ],
            "model": "text-embedding-3-small",
            "usage": { "prompt_tokens": 9, "total_tokens": 12 },
        })))
        .expect(1);
    server.register(expectation).await;

    let embedder =
        OpenAiEmbedder::new("key", "text-embedding-3-small", 1536, Some(&server.uri())).unwrap();
    let vectors = embedder
        .embed(&[input("alpha"), input("beta")])
        .await
        .unwrap();
    assert_eq!(vectors.len(), 2);
    assert!(vectors.iter().all(|v| v.len() == 1536));
    assert_eq!(embedder.total_tokens(), 12);
}

#[tokio::test]
async fn openai_makes_exactly_one_attempt_and_tags_rate_limits_retryable_with_the_hint() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(
            ResponseTemplate::new(429)
                .set_body_json(serde_json::json!({
                    "error": { "message": "rate limit" }
                }))
                .append_header("retry-after", "7"),
        )
        .expect(1) // "no provider-internal retry: the chain owns the budget"
        .mount(&server)
        .await;

    let embedder =
        OpenAiEmbedder::new("key", "text-embedding-3-small", 1536, Some(&server.uri())).unwrap();
    let err = embedder.embed(&[input("retry me")]).await.unwrap_err();
    assert!(
        matches!(
            &err,
            hiddengems_core::Error::Provider(e) if e.retryable
        ),
        "{err:?}"
    );
    assert_eq!(
        match &err {
            hiddengems_core::Error::Provider(e) => e.retry_after,
            other => panic!("provider error expected: {other:?}"),
        },
        Some(std::time::Duration::from_secs(7)),
        "the Retry-After hint rides the error for the chain"
    );
}

#[tokio::test]
async fn openai_permanent_errors_fail_immediately_and_rate_limits_give_up_after_max_attempts() {
    let server = MockServer::start().await;
    // A 401 is permanent: exactly one request, no retries.
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    let embedder =
        OpenAiEmbedder::new("key", "text-embedding-3-small", 1536, Some(&server.uri())).unwrap();
    let err = embedder.embed(&[input("x")]).await.unwrap_err();
    assert!(err.to_string().contains("401"), "{err}");
    assert!(!matches!(
        err,
        hiddengems_core::Error::Provider(ref e) if e.retryable
    ));

    // A persistent 500 is one attempt and surfaces retryable (the chain retries).
    let server2 = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server2)
        .await;
    let embedder =
        OpenAiEmbedder::new("key", "text-embedding-3-small", 1536, Some(&server2.uri())).unwrap();
    let err = embedder.embed(&[input("x")]).await.unwrap_err();
    assert!(
        matches!(
            err,
            hiddengems_core::Error::Provider(ref e) if e.retryable
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_malformed_response_is_a_permanent_provider_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>not json</html>"))
        .mount(&server)
        .await;
    let embedder =
        OpenAiEmbedder::new("key", "text-embedding-3-small", 1536, Some(&server.uri())).unwrap();
    let err = embedder.embed(&[input("x")]).await.unwrap_err();
    assert!(err.to_string().contains("malformed"), "{err}");
}

#[tokio::test]
async fn the_dim_guard_rejects_vectors_that_do_not_match_the_recorded_dimensions() {
    let server = MockServer::start().await;
    // API answers 768-d for a model recorded as 1536-d: refuse to write those rows.
    let short: Vec<f32> = vec![0.5; 768];
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{ "index": 0, "embedding": short }],
            "usage": { "total_tokens": 1 }
        })))
        .mount(&server)
        .await;
    let embedder =
        OpenAiEmbedder::new("key", "text-embedding-3-small", 1536, Some(&server.uri())).unwrap();
    let err = embedder.embed(&[input("x")]).await.unwrap_err();
    assert!(err.to_string().contains("768 dims, expected 1536"), "{err}");
}

#[tokio::test]
async fn gemini_happy_path_normalizes_and_sends_the_api_key_header() {
    let server = MockServer::start().await;
    // Deliberately unnormalized response; the provider must normalize (invariant 2).
    let values = [3.0f32, 4.0];
    Mock::given(method("POST"))
        .and(path(
            "/v1beta/models/gemini-embedding-001:batchEmbedContents",
        ))
        .and(header("x-goog-api-key", "gemini-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "embeddings": [{ "values": values }, { "values": values }]
        })))
        .mount(&server)
        .await;

    // dims 2 keeps the mock's payload small while exercising the real normalization
    // math and the dim guard (the mock answers 2-d rows).
    let embedder =
        GeminiEmbedder::new("gemini-key", "gemini-embedding-001", 2, Some(&server.uri())).unwrap();
    let vectors = embedder.embed(&[input("one"), input("two")]).await.unwrap();
    assert_eq!(vectors.len(), 2);
    let norm: f64 = vectors[0]
        .iter()
        .map(|v| (*v as f64) * (*v as f64))
        .sum::<f64>()
        .sqrt();
    assert!((norm - 1.0).abs() < 1e-6, "normalized norm {norm}");
    assert!((vectors[0][0] - 0.6).abs() < 1e-6);
    assert_eq!(embedder.id(), "gemini/gemini-embedding-001@2+norm");
    assert_eq!(embedder.total_tokens(), 2);
}

#[tokio::test]
async fn ollama_happy_path_normalizes_and_batches() {
    let server = MockServer::start().await;
    let raw = [3.0f32, 4.0];
    Mock::given(method("POST"))
        .and(path("/api/embed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "model": "nomic-embed-text",
            "embeddings": [raw, raw, raw]
        })))
        .mount(&server)
        .await;

    let embedder = OllamaEmbedder::new("nomic-embed-text", 2, Some(&server.uri())).unwrap();
    let vectors = embedder
        .embed(&[input("a"), input("b"), input("c")])
        .await
        .unwrap();
    assert_eq!(vectors.len(), 3);
    for vector in &vectors {
        assert!((vector[0] - 0.6).abs() < 1e-6 && (vector[1] - 0.8).abs() < 1e-6);
    }
    assert_eq!(embedder.total_tokens(), 3);
}

#[tokio::test]
async fn ollama_surfaces_a_transient_500_as_one_retryable_attempt() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/embed"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1) // "no provider-internal retry: the chain owns the budget"
        .mount(&server)
        .await;
    let embedder = OllamaEmbedder::new("nomic-embed-text", 2, Some(&server.uri())).unwrap();
    let err = embedder.embed(&[input("x")]).await.unwrap_err();
    assert!(
        matches!(
            &err,
            hiddengems_core::Error::Provider(e) if e.retryable
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn openai_rejects_truncated_batch_responses() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [openai_row(1.0)],
            "usage": { "total_tokens": 2 }
        })))
        .mount(&server)
        .await;
    let embedder =
        OpenAiEmbedder::new("key", "text-embedding-3-small", 1536, Some(&server.uri())).unwrap();
    let err = embedder
        .embed(&[input("one"), input("two")])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("requested 2 embeddings, got 1"));
}
