use super::*;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sample() -> Vec<f32> {
    let mut pcm = vec![0.0f32; 16_000]; // one second
    for (i, sample) in pcm.iter_mut().enumerate() {
        *sample = (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 16_000.0).sin() * 0.25;
    }
    pcm
}

#[tokio::test]
async fn the_wire_shape_is_multipart_with_model_and_bearer() {
    let server = MockServer::start().await;
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&captured);
    Mock::given(method("POST"))
        .and(path("/v1/audio/transcriptions"))
        .respond_with(move |request: &wiremock::Request| {
            if let Ok(mut body) = sink.lock() {
                *body = request.body.clone();
            }
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "text": "hello world"
            }))
        })
        .mount(&server)
        .await;
    let provider = ExternalAsr::new(&server.uri(), Some("sk-test"), " whisper-1 ").unwrap();
    let segments = provider
        .transcribe(&sample(), 16_000, Some("en-US"))
        .await
        .unwrap();
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].text, "hello world");
    assert_eq!(segments[0].start_ms, 0);
    assert_eq!(segments[0].end_ms, 1_000);
    assert_eq!(provider.id(), "external/whisper-1");
    assert!(!provider.is_local(), "audio leaves the machine");

    let body = captured.lock().unwrap().clone();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("name=\"model\""), "multipart model field");
    assert!(text.contains("whisper-1"));
    assert!(
        text.contains("name=\"language\""),
        "language hint forwarded"
    );
    assert!(text.contains("\r\n\r\nen\r\n"), "without the region");
    assert!(text.contains("name=\"file\""), "the WAV upload part");
    assert!(body.windows(4).any(|window| window == b"RIFF"));
}

#[tokio::test]
async fn auto_language_is_omitted_and_zero_rate_is_rejected() {
    let server = MockServer::start().await;
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&captured);
    Mock::given(method("POST"))
        .respond_with(move |request: &wiremock::Request| {
            *sink.lock().unwrap() = request.body.clone();
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "text": "ok" }))
        })
        .mount(&server)
        .await;
    let provider = ExternalAsr::new(&server.uri(), Option::<String>::None, "whisper-1").unwrap();
    assert!(provider.transcribe(&sample(), 0, None).await.is_err());
    provider
        .transcribe(&sample(), 16_000, Some("auto"))
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&captured.lock().unwrap()).into_owned();
    assert!(!body.contains("name=\"language\""), "{body}");
}

#[tokio::test]
async fn a_bearer_token_rides_the_request_when_configured() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(header("authorization", "Bearer sk-test"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "text": "with key" })),
        )
        .mount(&server)
        .await;
    let provider = ExternalAsr::new(&server.uri(), Some("sk-test"), "whisper-1").unwrap();
    let segments = provider.transcribe(&sample(), 16_000, None).await.unwrap();
    assert_eq!(segments[0].text, "with key");
}

#[tokio::test]
async fn an_error_status_becomes_a_request_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_string("bad key"))
        .mount(&server)
        .await;
    let provider = ExternalAsr::new(&server.uri(), Option::<String>::None, "whisper-1").unwrap();
    let err = provider
        .transcribe(&sample(), 16_000, None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("401"), "{err}");
    assert!(err.to_string().contains("bad key"), "{err}");
}

#[tokio::test]
async fn a_non_json_body_is_a_response_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
        .mount(&server)
        .await;
    let provider = ExternalAsr::new(&server.uri(), Option::<String>::None, "whisper-1").unwrap();
    let err = provider
        .transcribe(&sample(), 16_000, None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("malformed"), "{err}");
}

#[tokio::test]
async fn an_unexpected_body_is_quoted_only_in_part() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("é".repeat(50_000)))
        .mount(&server)
        .await;
    let provider = ExternalAsr::new(&server.uri(), Option::<String>::None, "whisper-1").unwrap();
    let err = provider
        .transcribe(&sample(), 16_000, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().chars().count() < 1_000,
        "bounded error text"
    );
}

#[tokio::test]
async fn a_hung_endpoint_times_out_instead_of_stalling_the_session() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(5)))
        .mount(&server)
        .await;
    let provider = ExternalAsr::new(&server.uri(), Option::<String>::None, "whisper-1")
        .unwrap()
        .with_timeout(Duration::from_millis(100));
    let error = provider
        .transcribe(&sample(), 16_000, None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unreachable"), "{error}");
    let asked = server.received_requests().await.unwrap().len();
    assert_eq!(asked, 1, "asking again would double the wait");
}

#[tokio::test]
async fn a_passing_failure_does_not_lose_the_words() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "text": "kept" })),
        )
        .mount(&server)
        .await;
    let provider = ExternalAsr::new(&server.uri(), Option::<String>::None, "whisper-1").unwrap();
    let segments = provider.transcribe(&sample(), 16_000, None).await.unwrap();
    assert_eq!(segments[0].text, "kept");
}

#[tokio::test]
async fn a_redirect_does_not_carry_the_recording_elsewhere() {
    let (server, elsewhere) = (MockServer::start().await, MockServer::start().await);
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(307).insert_header("location", elsewhere.uri().as_str()),
        )
        .mount(&server)
        .await;
    let provider = ExternalAsr::new(&server.uri(), Option::<String>::None, "whisper-1").unwrap();
    let result = provider.transcribe(&sample(), 16_000, None).await;
    assert!(result.unwrap_err().to_string().contains("307"));
    assert!(elsewhere.received_requests().await.unwrap().is_empty());
}

#[test]
fn empty_pcm_skips_the_request_and_trailing_slashes_are_normalized() {
    let provider = ExternalAsr::new("http://localhost:1/", Option::<String>::None, "m").unwrap();
    assert_eq!(
        provider.endpoint,
        "http://localhost:1/v1/audio/transcriptions"
    );
    let result = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(provider.transcribe(&[], 16_000, None));
    assert!(result.unwrap().is_empty());
}

/// Sends the headers to everyone who asks, and nothing after them. Returns its address and
/// how often it was asked.
async fn stalls_after_headers(
    status: &'static str,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = asked.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                let head = format!("HTTP/1.1 {status}\r\ncontent-length: 100\r\n\r\n");
                socket.write_all(head.as_bytes()).await.unwrap();
                // Reads the upload, and then holds the connection until the client leaves.
                let mut upload = [0; 4096];
                while socket.read(&mut upload).await.is_ok_and(|read| read > 0) {}
            });
        }
    });
    (address, asked)
}

#[tokio::test]
async fn a_server_that_hangs_after_its_headers_is_gone_too() {
    for status in ["200 OK", "503 Service Unavailable"] {
        let (address, asked) = stalls_after_headers(status).await;
        let provider = ExternalAsr::new(&address, Option::<String>::None, "whisper-1")
            .unwrap()
            .with_timeout(Duration::from_millis(200));
        let until_gone = crate::asr::UntilGone::new(&provider);
        for expected in [1, 2, 2] {
            let error = until_gone
                .transcribe(&sample(), 16_000, None)
                .await
                .unwrap_err();
            let asked = asked.load(std::sync::atomic::Ordering::SeqCst);
            assert_eq!(asked, expected, "{status}: {error}");
        }
    }
}
