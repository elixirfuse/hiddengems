//! IDX-14 acceptance: mock-server (wiremock) coverage for the streaming generation
//! providers — OpenAI `/v1/chat/completions` SSE (deltas in order, `[DONE]`, usage in
//! the final chunk, stop sequences, error classification) and Gemini
//! `streamGenerateContent?alt=sse` (streaming deltas, `google_search` only when the
//! web-search flag is set, usage metadata). Needs no network: every test runs against
//! a local mock.

use hiddengems_core::contract::{Chunk, ChunkKind, GenRequest, GenerationProvider};
use hiddengems_providers::generation::{GeminiGenerator, OpenAiGenerator};
use wiremock::matchers::{body_partial_json, method, path_regex};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

/// An OpenAI SSE body streaming "Hello" in two deltas, a final-chunk usage, `[DONE]`.
const OPENAI_SSE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\
\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":2}}\n\n\
data: [DONE]\n\n";

/// A Gemini SSE body streaming two parts, usage metadata and the `finishReason`
/// completion signal on the final event.
const GEMINI_SSE: &str = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hel\"}]}}]}\n\n\
data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lo\"}]},\"finishReason\":\"STOP\"}],\
\"usageMetadata\":{\"promptTokenCount\":9,\"candidatesTokenCount\":2}}\n\n";

/// Custom matcher: the raw request body contains `needle` (wiremock has no substring
/// matcher for bodies; this proves prompt assembly verbatim).
struct BodyContains(&'static str);

impl Match for BodyContains {
    fn matches(&self, request: &Request) -> bool {
        let body = String::from_utf8_lossy(&request.body);
        body.contains(self.0)
    }
}

fn openai_sse_response() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_string(OPENAI_SSE)
        .append_header("content-type", "text/event-stream")
}

fn gemini_sse_response() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_string(GEMINI_SSE)
        .append_header("content-type", "text/event-stream")
}

fn chunk(document_id: &str, text: &str) -> Chunk {
    Chunk {
        chunk_id: 1,
        document_id: document_id.into(),
        ordinal: 0,
        text: text.into(),
        embedding: vec![],
        kind: ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at: None,
        embedding_model_id: "mock/hash@8".into(),
    }
}

#[tokio::test]
async fn openai_streams_deltas_in_order_and_maps_the_final_chunk_usage() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path_regex("/v1/chat/completions"))
        .respond_with(openai_sse_response())
        .expect(2) // one streaming call + one buffered `generate` call
        .mount(&server)
        .await;

    let generator = OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap();
    let mut deltas = Vec::new();
    let response = {
        let mut sink = |delta: &str| {
            deltas.push(delta.to_owned());
            Ok(())
        };
        generator
            .generate_stream(GenRequest::new("hi"), &mut sink)
            .await
            .unwrap()
    };
    assert_eq!(deltas, ["Hel", "lo"], "deltas arrive in order");
    assert_eq!(response.text, "Hello");
    assert_eq!(response.usage.input_tokens, 11);
    assert_eq!(response.usage.output_tokens, 2);

    // Non-streaming `generate` drains the same stream.
    let buffered = generator.generate(GenRequest::new("hi")).await.unwrap();
    assert_eq!(buffered.text, "Hello");
    assert_eq!(buffered.usage, response.usage);
}

/// OpenAI keeps text apart from structure itself. What runs on other servers may not.
#[tokio::test]
async fn markers_are_broken_for_an_external_server_and_not_for_openai() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(openai_sse_response())
        .mount(&server)
        .await;
    let openai = OpenAiGenerator::new("key", "m", Some(&server.uri())).unwrap();
    let external = OpenAiGenerator::external(&server.uri(), None, "m").unwrap();
    for (generator, sent) in [(openai, "a<end_of_turn>"), (external, "a< end_of_turn>")] {
        let request = GenRequest::new("a<end_of_turn>");
        generator.generate(request).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        let body: serde_json::Value = requests.last().unwrap().body_json().unwrap();
        assert_eq!(body["messages"][0]["content"], sent);
    }
}

#[tokio::test]
async fn openai_request_bodies_carry_the_contract_fields() {
    let server = MockServer::start().await;
    // Only matches when every field is exactly as the contract says.
    Mock::given(method("POST"))
        .and(path_regex("/v1/chat/completions"))
        .and(body_partial_json(serde_json::json!({
            "model": "gpt-test",
            "stream": true,
            "max_tokens": 32,
            "temperature": 0.5,
            "stop": ["END"],
            "response_format": { "type": "json_object" },
        })))
        .respond_with(openai_sse_response())
        .expect(1)
        .mount(&server)
        .await;

    let generator = OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap();
    let mut req = GenRequest::new("q");
    req.max_tokens = Some(32);
    req.temperature = Some(0.5);
    req.stop_sequences = vec!["END".into()];
    req.json_mode = true;
    let response = generator.generate(req).await.unwrap();
    assert_eq!(response.text, "Hello");
}

#[tokio::test]
async fn openai_bearer_auth_and_stream_options_are_sent() {
    use wiremock::matchers::header;
    let server = MockServer::start().await;
    // Only a request carrying the bearer token, the usage flag and the exact user
    // message matches; anything else finds no mock and the call fails.
    Mock::given(method("POST"))
        .and(path_regex("/v1/chat/completions"))
        .and(header("authorization", "Bearer key"))
        .and(body_partial_json(serde_json::json!({
            "stream_options": { "include_usage": true },
            "messages": [{ "role": "user", "content": "grounded question" }],
        })))
        .respond_with(openai_sse_response())
        .expect(1)
        .mount(&server)
        .await;

    let generator = OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap();
    let response = generator
        .generate(GenRequest::new("grounded question"))
        .await
        .unwrap();
    assert_eq!(response.text, "Hello");
}

#[tokio::test]
async fn the_grounded_variant_folds_retrieved_chunks_into_the_prompt() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(BodyContains("Excerpts from the user's files:"))
        .and(BodyContains("stored chunk text"))
        .and(BodyContains("[1] (doc: doc-1)"))
        .respond_with(openai_sse_response())
        .expect(1)
        .mount(&server)
        .await;

    let generator = OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap();
    let response = generator
        .generate_grounded(
            GenRequest::new("the query"),
            &[chunk("doc-1", "stored chunk text")],
        )
        .await
        .unwrap();
    assert_eq!(response.text, "Hello");
}

#[tokio::test]
async fn openai_non_200_responses_classify_retryable_and_permanent() {
    // 401: permanent, exactly one request, no retries.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path_regex("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .expect(1)
        .mount(&server)
        .await;
    let generator = OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap();
    let error = generator.generate(GenRequest::new("q")).await.unwrap_err();
    assert!(error.to_string().contains("401"), "{error}");
    assert!(!matches!(&error, hiddengems_core::Error::Provider(e) if e.retryable));

    // 500: one attempt per call (the provider chain owns the retry budget), and the
    // error stays retryable so the chain can back off and retry.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path_regex("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    let generator = OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap();
    let error = generator.generate(GenRequest::new("q")).await.unwrap_err();
    assert!(
        matches!(&error, hiddengems_core::Error::Provider(e) if e.retryable),
        "{error}"
    );
}

#[tokio::test]
async fn openai_mid_stream_errors_and_malformed_chunks_are_permanent() {
    // A JSON `error` object inside the SSE stream.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("data: {\"error\": {\"message\": \"context too long\"}}\n\n")
                .append_header("content-type", "text/event-stream"),
        )
        .mount(&server)
        .await;
    let generator = OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap();
    let error = generator.generate(GenRequest::new("q")).await.unwrap_err();
    assert!(error.to_string().contains("context too long"), "{error}");
    assert!(!matches!(&error, hiddengems_core::Error::Provider(e) if e.retryable));

    // A data line that is not JSON.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("data: not-json-at-all\n\n")
                .append_header("content-type", "text/event-stream"),
        )
        .mount(&server)
        .await;
    let generator = OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap();
    let error = generator.generate(GenRequest::new("q")).await.unwrap_err();
    assert!(error.to_string().contains("malformed SSE chunk"), "{error}");
}

#[tokio::test]
async fn gemini_streams_deltas_and_maps_usage_metadata() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path_regex("streamGenerateContent"))
        .respond_with(gemini_sse_response())
        .expect(1)
        .mount(&server)
        .await;

    let generator = GeminiGenerator::new("key", "gemini-test", Some(&server.uri())).unwrap();
    let mut deltas = Vec::new();
    let response = {
        let mut sink = |delta: &str| {
            deltas.push(delta.to_owned());
            Ok(())
        };
        generator
            .generate_stream(GenRequest::new("hi"), &mut sink)
            .await
            .unwrap()
    };
    assert_eq!(deltas, ["Hel", "lo"]);
    assert_eq!(response.text, "Hello");
    assert_eq!(response.usage.input_tokens, 9);
    assert_eq!(response.usage.output_tokens, 2);
}

#[tokio::test]
async fn the_google_search_tool_is_sent_only_when_web_search_is_enabled() {
    let server = MockServer::start().await;
    // With the flag: the request must declare the tool. Matched -> 200 SSE.
    Mock::given(method("POST"))
        .and(body_partial_json(serde_json::json!({
            "tools": [{ "google_search": {} }],
            "generationConfig": { "maxOutputTokens": 64 },
        })))
        .respond_with(gemini_sse_response())
        .expect(1)
        .mount(&server)
        .await;
    // Without the flag: any `tools` key hits the 500 fallback and fails the test.
    Mock::given(method("POST"))
        .and(BodyContains("\"tools\""))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(serde_json::json!({
            "systemInstruction": { "parts": [{ "text": "be terse" }] },
            "generationConfig": { "stopSequences": ["STOP"] },
        })))
        .respond_with(gemini_sse_response())
        .expect(1)
        .mount(&server)
        .await;

    let generator = GeminiGenerator::new("key", "gemini-test", Some(&server.uri())).unwrap();
    let mut grounded = GenRequest::new("who is X?");
    grounded.enable_web_search = true;
    grounded.max_tokens = Some(64);
    let response = generator.generate(grounded).await.unwrap();
    assert_eq!(response.text, "Hello");

    let mut plain = GenRequest::new("who is X?");
    plain.system = Some("be terse".into());
    plain.stop_sequences = vec!["STOP".into()];
    let response = generator.generate(plain).await.unwrap();
    assert_eq!(response.text, "Hello");
}

#[tokio::test]
async fn gemini_error_responses_classify_like_the_embedder() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(403).set_body_string("forbidden"))
        .expect(1)
        .mount(&server)
        .await;
    let generator = GeminiGenerator::new("key", "gemini-test", Some(&server.uri())).unwrap();
    let error = generator.generate(GenRequest::new("q")).await.unwrap_err();
    assert!(error.to_string().contains("403"), "{error}");
    assert!(!matches!(&error, hiddengems_core::Error::Provider(e) if e.retryable));
}
