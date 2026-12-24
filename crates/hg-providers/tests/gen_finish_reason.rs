//! A finished stream is not automatically an answer: blocked and empty ones fail with the
//! provider's reason, truncated ones are kept (with a logged warning).
#![cfg(all(feature = "api-openai", feature = "api-gemini"))]

use hiddengems_core::contract::{GenRequest, GenerationProvider};
use hiddengems_core::error::{Error, Result};
use hiddengems_providers::generation::{GeminiGenerator, OpenAiGenerator};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn serve(body: String) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .mount(&server)
        .await;
    server
}

/// One OpenAI answer: `text` (when not empty), then `reason`, then the sentinel.
async fn openai(text: &str, reason: &str) -> Result<String> {
    let mut body = String::new();
    if !text.is_empty() {
        body.push_str(&format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}}}}]}}\n\n"
        ));
    }
    body.push_str(&format!(
        "data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{reason}\"}}]}}\n\n\
         data: [DONE]\n\n"
    ));
    let server = serve(body).await;
    let generator = OpenAiGenerator::new("key", "m", Some(&server.uri())).unwrap();
    let response = generator.generate(GenRequest::new("q")).await?;
    Ok(response.text)
}

async fn gemini(events: &[&str]) -> Result<String> {
    let body = events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect();
    let server = serve(body).await;
    let generator = GeminiGenerator::new("key", "m", Some(&server.uri())).unwrap();
    let response = generator.generate(GenRequest::new("q")).await?;
    Ok(response.text)
}

fn assert_permanent(outcome: Result<String>, reason: &str) {
    match outcome {
        Err(Error::Provider(error)) => {
            assert!(!error.retryable, "{error}");
            assert!(error.message.contains(reason), "{error}");
        }
        other => panic!("expected a provider error naming {reason}, got {other:?}"),
    }
}

#[tokio::test]
async fn openai_blocked_and_empty_answers_fail_with_the_reason() {
    assert_permanent(openai("", "content_filter").await, "content_filter");
    assert_permanent(
        openai("half an ans", "content_filter").await,
        "content_filter",
    );
    assert_permanent(openai("", "length").await, "length");
    assert_permanent(openai("", "stop").await, "stop");
}

#[tokio::test]
async fn gemini_blocked_and_empty_answers_fail_with_the_reason() {
    for reason in ["SAFETY", "PROHIBITED_CONTENT", "MAX_TOKENS", "STOP"] {
        let event = format!("{{\"candidates\":[{{\"finishReason\":\"{reason}\"}}]}}");
        assert_permanent(gemini(&[&event]).await, reason);
    }
    let text = "{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"half\"}]}}]}";
    let blocked = "{\"candidates\":[{\"finishReason\":\"SAFETY\"}]}";
    assert_permanent(gemini(&[text, blocked]).await, "SAFETY");
}

/// A refused prompt has no candidate at all, hence no `finishReason` either.
#[tokio::test]
async fn gemini_blocked_prompts_name_the_block_reason() {
    let event = "{\"promptFeedback\":{\"blockReason\":\"PROHIBITED_CONTENT\"}}";
    assert_permanent(gemini(&[event]).await, "PROHIBITED_CONTENT");
}

#[tokio::test]
async fn truncated_answers_with_text_are_still_answers() {
    assert_eq!(openai("cut sho", "length").await.unwrap(), "cut sho");
    let event = "{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"cut sho\"}]},\
                 \"finishReason\":\"MAX_TOKENS\"}]}";
    assert_eq!(gemini(&[event]).await.unwrap(), "cut sho");
}

#[tokio::test]
async fn gemini_counts_thinking_tokens_as_output() {
    let server = serve(
        [
            r#"{"usageMetadata":{"promptTokenCount":9,"thoughtsTokenCount":40}}"#,
            r#"{"candidates":[{"content":{"parts":[{"text":"Hi"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":9,"candidatesTokenCount":2,"thoughtsTokenCount":50}}"#,
        ]
        .map(|event| format!("data: {event}\n\n"))
        .concat(),
    )
    .await;
    let generator = GeminiGenerator::new("key", "m", Some(&server.uri())).unwrap();
    let response = generator.generate(GenRequest::new("q")).await.unwrap();
    assert_eq!(response.usage.input_tokens, 9);
    assert_eq!(response.usage.output_tokens, 52);
}

#[tokio::test]
async fn a_prompt_beyond_the_context_is_told_apart_from_other_refusals() {
    for (body, too_long) in [
        (r#"{"error":{"code":"context_length_exceeded"}}"#, true),
        (r#"{"error":{"type":"exceed_context_size_error"}}"#, true),
        (r#"{"error":{"code":"invalid_api_key"}}"#, false),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(400).set_body_string(body))
            .mount(&server)
            .await;
        let generator = OpenAiGenerator::new("key", "m", Some(&server.uri())).unwrap();
        match generator.generate(GenRequest::new("q")).await {
            Err(Error::Provider(error)) => {
                assert!(!error.retryable, "{error}");
                assert_eq!(error.prompt_too_long, too_long, "{body}");
            }
            other => panic!("{other:?}"),
        }
    }
}
