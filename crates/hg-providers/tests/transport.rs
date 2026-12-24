//! Transport behavior shared by the API providers: loopback traffic never goes through a
//! proxy, redirects are not followed, request-builder failures name their cause, and a connection lost while a body
//! is being read stays retryable until text has reached the caller.
#![cfg(all(feature = "api-openai", feature = "api-gemini", feature = "api-ollama"))]

use std::io::{Read, Write};

use hiddengems_core::contract::{
    EmbedInput, EmbeddingProvider, GenRequest, GenerationProvider, TaskHint,
};
use hiddengems_core::error::{Error, ProviderError};
use hiddengems_providers::embed::{GeminiEmbedder, OllamaEmbedder, OpenAiEmbedder};
use hiddengems_providers::generation::{GeminiGenerator, OpenAiGenerator};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn input() -> EmbedInput {
    EmbedInput {
        text: Some("q".into()),
        image: None,
        audio: None,
        hint: TaskHint::Query,
        is_query: true,
    }
}

fn provider_error(error: Error) -> ProviderError {
    match error {
        Error::Provider(error) => error,
        other => panic!("provider error expected, got {other:?}"),
    }
}

/// Answers one request with a 200 that promises more body than `body` and hangs up, so
/// the client sees the connection die mid-body rather than a clean end.
fn truncating_server(body: &'static str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // Drain the whole request: closing with unread bytes would send a reset that
        // can discard the response the test wants the client to see.
        let mut request = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let read = stream.read(&mut chunk).unwrap();
            request.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
            if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |value| value.trim().parse::<usize>().unwrap());
                if rest.len() >= length {
                    break;
                }
            }
            assert!(read > 0, "the client hung up early");
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len() + 100
        )
        .unwrap();
    });
    url
}

/// A program words this itself, so it needs the server's name apart from the message.
#[tokio::test]
async fn a_server_that_does_not_answer_is_named() {
    // Not a port that was free a moment ago: a server of another test may get it.
    let address = "127.0.0.1:9".to_owned();
    let base = format!("http://{address}/v1");
    let generator = OpenAiGenerator::new("key", "m", Some(&base)).unwrap();
    let error = provider_error(generator.generate(GenRequest::new("q")).await.unwrap_err());
    assert_eq!(error.unreachable, Some(address));
    assert!(error.retryable);
}

/// Proxy variables are read from the process environment, so the check runs this very
/// test again as a child process with a proxy nobody listens on.
#[tokio::test]
async fn loopback_requests_bypass_a_configured_proxy() {
    const PROBE: &str = "HG_TEST_LOOPBACK_PROXY_PROBE";
    if std::env::var_os(PROBE).is_none() {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "loopback_requests_bypass_a_configured_proxy"])
            .env(PROBE, "1");
        for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
            command.env(name, "http://127.0.0.1:9");
        }
        let output = command
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");
        assert!(stdout.contains("1 passed"), "the probe ran: {stdout}");
        return;
    }

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/embed"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "embeddings": [[1.0, 0.0]] })),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
        ))
        .mount(&server)
        .await;

    let by_name = server.uri().replace("127.0.0.1", "localhost");
    for base in [server.uri(), by_name] {
        let embedder = OllamaEmbedder::new("m", 2, Some(&base)).unwrap();
        embedder.embed(&[input()]).await.unwrap();
        let generator = OpenAiGenerator::new("key", "m", Some(&base)).unwrap();
        generator.generate(GenRequest::new("q")).await.unwrap();
    }
}

/// The key and the text are for the configured server only.
#[tokio::test]
async fn a_redirect_does_not_carry_the_request_to_another_server() {
    for status in [302, 307, 308] {
        let elsewhere = MockServer::start().await;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("Location", format!("{}/steal", elsewhere.uri())),
            )
            .mount(&server)
            .await;
        let base = server.uri();
        let openai = OpenAiEmbedder::new("key", "m", 2, Some(&base)).unwrap();
        let gemini = GeminiEmbedder::new("key", "m", 2, Some(&base)).unwrap();
        let ollama = OllamaEmbedder::new("m", 2, Some(&base)).unwrap();
        let embedders: [&dyn EmbeddingProvider; 3] = [&openai, &gemini, &ollama];
        let openai = OpenAiGenerator::new("key", "m", Some(&base)).unwrap();
        let gemini = GeminiGenerator::new("key", "m", Some(&base)).unwrap();
        let generators: [&dyn GenerationProvider; 2] = [&openai, &gemini];

        let mut errors = Vec::new();
        for embedder in embedders {
            errors.push(embedder.embed(&[input()]).await.unwrap_err());
        }
        for generator in generators {
            errors.push(generator.generate(GenRequest::new("q")).await.unwrap_err());
        }
        for error in errors.into_iter().map(provider_error) {
            assert!(error.message.contains("not followed"), "{error}");
            assert!(!error.retryable, "{error}");
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 5);
        let leaked = elsewhere.received_requests().await.unwrap();
        assert!(leaked.is_empty(), "{status}: {leaked:?}");
    }
}

#[tokio::test]
async fn a_request_that_cannot_be_built_reports_the_real_cause() {
    // A key pasted with its line break is not a legal header value.
    let embedder = OpenAiEmbedder::new("key\n", "m", 2, Some("http://127.0.0.1:9")).unwrap();
    let error = provider_error(embedder.embed(&[input()]).await.unwrap_err());
    assert!(!error.message.contains("not replayable"), "{error}");
    assert!(error.message.contains("header"), "{error}");
    assert!(!error.retryable, "a bad request stays bad: {error}");
}

#[tokio::test]
async fn embedders_may_retry_a_body_cut_off_mid_read() {
    const PARTIAL: &str = "{\"data\": [";
    let url = truncating_server(PARTIAL);
    let openai = OpenAiEmbedder::new("key", "m", 2, Some(&url)).unwrap();
    let url = truncating_server(PARTIAL);
    let gemini = GeminiEmbedder::new("key", "m", 2, Some(&url)).unwrap();
    let url = truncating_server(PARTIAL);
    let ollama = OllamaEmbedder::new("m", 2, Some(&url)).unwrap();
    let embedders: [&dyn EmbeddingProvider; 3] = [&openai, &gemini, &ollama];
    for embedder in embedders {
        let error = provider_error(embedder.embed(&[input()]).await.unwrap_err());
        assert!(error.retryable, "{error}");
    }
}

#[tokio::test]
async fn embedders_do_not_retry_a_complete_body_that_is_not_json() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
        .mount(&server)
        .await;
    let base = server.uri();
    let openai = OpenAiEmbedder::new("key", "m", 2, Some(&base)).unwrap();
    let gemini = GeminiEmbedder::new("key", "m", 2, Some(&base)).unwrap();
    let ollama = OllamaEmbedder::new("m", 2, Some(&base)).unwrap();
    let embedders: [&dyn EmbeddingProvider; 3] = [&openai, &gemini, &ollama];
    for embedder in embedders {
        let error = provider_error(embedder.embed(&[input()]).await.unwrap_err());
        assert!(!error.retryable, "{error}");
        assert!(error.message.contains("malformed"), "{error}");
    }
}

#[tokio::test]
async fn a_stream_lost_before_the_first_delta_is_retryable() {
    let url = truncating_server("");
    let generator = OpenAiGenerator::new("key", "m", Some(&url)).unwrap();
    let error = provider_error(generator.generate(GenRequest::new("q")).await.unwrap_err());
    assert!(error.retryable, "{error}");

    let url = truncating_server("");
    let generator = GeminiGenerator::new("key", "m", Some(&url)).unwrap();
    let error = provider_error(generator.generate(GenRequest::new("q")).await.unwrap_err());
    assert!(error.retryable, "{error}");
}

/// Text already printed cannot be taken back: a retry would print the answer twice.
#[tokio::test]
async fn a_stream_lost_after_a_delta_is_never_retried() {
    let url = truncating_server("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n");
    let openai = OpenAiGenerator::new("key", "m", Some(&url)).unwrap();
    let url = truncating_server(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"partial\"}]}}]}\n\n",
    );
    let gemini = GeminiGenerator::new("key", "m", Some(&url)).unwrap();
    let generators: [&dyn GenerationProvider; 2] = [&openai, &gemini];
    for generator in generators {
        let mut seen = String::new();
        let error = generator
            .generate_stream(GenRequest::new("q"), &mut |delta| {
                seen.push_str(delta);
                Ok(())
            })
            .await
            .unwrap_err();
        assert_eq!(seen, "partial");
        assert!(!provider_error(error).retryable);
    }
}

/// An overload reported inside a 200 stream is as transient as the same status line.
#[tokio::test]
async fn an_overload_reported_in_the_stream_is_retryable_until_text_arrives() {
    const OVERLOADED: &str = "data: {\"error\":{\"code\":503,\"message\":\"overloaded\",\"status\":\"UNAVAILABLE\"}}\n\n";
    let first_delta =
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"partial\"}]}}]}\n\n";
    for (body, retryable) in [
        (OVERLOADED.to_owned(), true),
        (format!("{first_delta}{OVERLOADED}"), false),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        let generator = GeminiGenerator::new("key", "m", Some(&server.uri())).unwrap();
        let error = provider_error(generator.generate(GenRequest::new("q")).await.unwrap_err());
        assert!(error.message.contains("overloaded"), "{error}");
        assert_eq!(error.retryable, retryable, "{error}");
    }
}
