//! Review finding 3: stream completion contracts. OpenAI streams complete only on the
//! `[DONE]` sentinel; Gemini streams only on a `finishReason` on the last event. A
//! bare EOF after deltas (or an empty body) is an INCOMPLETE stream and fails with
//! `Error::Provider` — a partially printed answer must surface as an error, never as a
//! synthesized complete one. The happy paths live in `gen_api.rs`.

use hiddengems_core::contract::{GenRequest, GenerationProvider};
use hiddengems_providers::generation::{GeminiGenerator, OpenAiGenerator};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn openai_rejects_a_stream_that_ends_without_the_done_sentinel() {
    // Deltas arrive, then a bare EOF: no `[DONE]`. Accepting this would present a
    // partial answer as a complete one.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n")
                .append_header("content-type", "text/event-stream"),
        )
        .mount(&server)
        .await;
    let generator = OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap();
    let error = generator.generate(GenRequest::new("q")).await.unwrap_err();
    assert!(error.to_string().contains("incomplete stream"), "{error}");
    assert!(
        !error.to_string().contains("partial"),
        "the error must not carry the streamed text as an answer: {error}"
    );
}

#[tokio::test]
async fn openai_rejects_an_empty_stream_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("")
                .append_header("content-type", "text/event-stream"),
        )
        .mount(&server)
        .await;
    let generator = OpenAiGenerator::new("key", "gpt-test", Some(&server.uri())).unwrap();
    let error = generator.generate(GenRequest::new("q")).await.unwrap_err();
    assert!(error.to_string().contains("incomplete stream"), "{error}");
}

#[tokio::test]
async fn gemini_rejects_a_stream_that_ends_without_a_finish_reason() {
    // Parts but no `finishReason` on the last event, then EOF: truncated.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(
                    "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"partial\"}]}}]}\n\n",
                )
                .append_header("content-type", "text/event-stream"),
        )
        .mount(&server)
        .await;
    let generator = GeminiGenerator::new("key", "gemini-test", Some(&server.uri())).unwrap();
    let error = generator.generate(GenRequest::new("q")).await.unwrap_err();
    assert!(error.to_string().contains("incomplete stream"), "{error}");
    assert!(
        !error.to_string().contains("partial"),
        "the error must not carry the streamed text as an answer: {error}"
    );
}

#[tokio::test]
async fn gemini_rejects_an_empty_stream_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("")
                .append_header("content-type", "text/event-stream"),
        )
        .mount(&server)
        .await;
    let generator = GeminiGenerator::new("key", "gemini-test", Some(&server.uri())).unwrap();
    let error = generator.generate(GenRequest::new("q")).await.unwrap_err();
    assert!(error.to_string().contains("incomplete stream"), "{error}");
}
