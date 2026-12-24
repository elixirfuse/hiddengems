//! Shared HTTP plumbing for the API providers (IDX-5/IDX-14): client construction and
//! error classification.
//!
//! Deliberately NO retry loop lives here. The single retry budget is owned by the
//! [`crate::ProviderChain`] (see its module docs): a review finding showed two chain
//! attempts producing four HTTP 503 responses because this layer ALSO retried — the
//! budgets multiplied. Providers make exactly one attempt per call and classify the
//! outcome (`retryable` flag + `retry_after` hint); the chain decides whether to back
//! off, retry, or fail over.

use std::time::Duration;

use hiddengems_core::config::is_loopback;
use hiddengems_core::error::{ProviderError, Result};
use reqwest::{RequestBuilder, StatusCode};

const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Longest silence tolerated on a generation stream. Generous because a local
/// server sends nothing until it has processed the whole prompt, on CPU.
const HTTP_STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Settings every client shares. A proxy from the environment is dropped when `base_url`
/// is this machine: prompts for Ollama or a server of the user must not leave it (invariant 9),
/// and a proxy could not reach our loopback anyway.
///
/// Redirects are never followed. A 307 sends the whole body, which is the user's text, to
/// wherever it points, and reqwest removes only the standard credential headers on the way
/// to another host, not Gemini's `x-goog-api-key`.
fn client_builder(base_url: &str) -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder()
        .user_agent(concat!("hiddengems/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(HTTP_CONNECT_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    if is_loopback(base_url) {
        builder.no_proxy()
    } else {
        builder
    }
}

/// Builds the shared HTTP client for API providers with connect/request timeouts.
pub fn build_http_client(provider: &str, base_url: &str) -> Result<reqwest::Client> {
    client_builder(base_url)
        .timeout(HTTP_REQUEST_TIMEOUT)
        .build()
        .map_err(|e| ProviderError::new(provider, format!("http client: {e}")).into())
}

/// Builds the HTTP client for streamed generation. A total timeout would cut off every
/// answer that takes longer than it to write, so only silence is bounded: the timer
/// restarts with each chunk that arrives.
pub fn build_streaming_client(provider: &str, base_url: &str) -> Result<reqwest::Client> {
    streaming_client(provider, base_url, HTTP_STREAM_IDLE_TIMEOUT)
}

fn streaming_client(provider: &str, base_url: &str, idle: Duration) -> Result<reqwest::Client> {
    client_builder(base_url)
        .read_timeout(idle)
        .build()
        .map_err(|e| ProviderError::new(provider, format!("http client: {e}")).into())
}

/// Sends `request` exactly once. Transport failures (connection reset, timeout) come
/// back as retryable [`ProviderError`]s so the provider chain can back off and retry —
/// but no retry happens here. Errors carry the provider name and the underlying source.
pub async fn send_once(request: RequestBuilder, provider: &str) -> Result<reqwest::Response> {
    request.send().await.map_err(|error| {
        // A request that could not be built (bad URL, illegal header value) fails the
        // same way every time; the rest is the network's doing.
        let transient = error.is_timeout() || error.is_connect() || error.is_request();
        transport_error(provider, "transport", error, transient).into()
    })
}

/// Maximum bytes buffered for one JSON API response (64 MiB).
#[cfg(any(feature = "api-openai", feature = "api-gemini", feature = "api-ollama"))]
const MAX_JSON_BYTES: usize = 64 * 1024 * 1024;
/// Maximum bytes read from an error response before truncating for display (64 KiB).
const MAX_ERROR_BYTES: usize = 64 * 1024;

/// Reads a response body up to `max_bytes` so a misbehaving server cannot OOM the process.
async fn read_bounded(
    mut response: reqwest::Response,
    max_bytes: usize,
    provider: &str,
    stage: &str,
    transient_on_io: bool,
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| transport_error(provider, stage, error, transient_on_io))?
    {
        let remaining = max_bytes.saturating_sub(body.len());
        if chunk.len() > remaining {
            if !transient_on_io {
                body.extend_from_slice(&chunk[..remaining]);
                break;
            }
            return Err(ProviderError::new(
                provider,
                format!("{stage}: response exceeded {max_bytes} bytes"),
            )
            .into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Formats `host` or `host:port` without exposing URL userinfo credentials.
pub(crate) fn host_port(url: &reqwest::Url) -> Option<String> {
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// Reads a whole JSON body. Losing the connection mid-body is as transient as losing it
/// before the headers; a body that arrived complete but is not JSON is permanent.
#[cfg(any(feature = "api-openai", feature = "api-gemini", feature = "api-ollama"))]
pub(crate) async fn read_json(
    response: reqwest::Response,
    provider: &str,
) -> Result<serde_json::Value> {
    let body = read_bounded(
        response,
        MAX_JSON_BYTES,
        provider,
        "reading the response",
        true,
    )
    .await?;
    serde_json::from_slice(&body).map_err(|error| {
        ProviderError::new(provider, format!("malformed response: {error}"))
            .with_source(error)
            .into()
    })
}

/// Wraps a reqwest failure. reqwest's own message stops at "builder error" or "error
/// sending request", so the chain of causes is spelled out.
pub(crate) fn transport_error(
    provider: &str,
    stage: &str,
    error: reqwest::Error,
    transient: bool,
) -> ProviderError {
    let mut message = format!("{stage}: {error}");
    let mut cause = std::error::Error::source(&error);
    while let Some(inner) = cause {
        message.push_str(&format!(": {inner}"));
        cause = inner.source();
    }
    let mut wrapped = ProviderError::new(provider, message);
    if error.is_connect() || error.is_timeout() {
        wrapped.unreachable = error.url().and_then(host_port);
    }
    let wrapped = wrapped.with_source(error);
    if transient {
        wrapped.retryable()
    } else {
        wrapped
    }
}

/// 429 (rate limit) and 5xx (server trouble) deserve another attempt (at the chain).
pub(crate) fn is_transient(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

/// Parses an integer `Retry-After` header (seconds), if present.
pub(crate) fn parse_retry_after(response: &reqwest::Response) -> Option<Duration> {
    let raw = response.headers().get(reqwest::header::RETRY_AFTER)?;
    let secs = raw.to_str().ok()?.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(secs))
}

/// Turns an HTTP response that is not `success` into the right [`ProviderError`]:
/// transient statuses are retryable (the chain owns the retry), everything else fails
/// over immediately.
pub async fn error_for_status(
    response: reqwest::Response,
    provider: &str,
) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    // Read the pacing hint before `text()` consumes the response.
    let retry_after = parse_retry_after(&response);
    let body = read_bounded(
        response,
        MAX_ERROR_BYTES,
        provider,
        "reading error response",
        false,
    )
    .await
    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    .unwrap_or_default();
    let detail = truncate(&body, 200);
    let hint = if status.is_redirection() {
        "redirects are not followed; "
    } else {
        ""
    };
    let mut error = ProviderError::new(provider, format!("{status}: {hint}{detail}"));
    // The names OpenAI and llama.cpp's server use.
    if ["context_length_exceeded", "exceed_context_size_error"]
        .iter()
        .any(|name| body.contains(name))
    {
        error = error.prompt_too_long();
    }
    if is_transient(status) {
        error = error.retryable();
        // Surface the server's pacing hint to the provider chain (IDX-14 backoff).
        if let Some(hint) = retry_after {
            error = error.with_retry_after(hint);
        }
    }
    Err(error.into())
}

/// Truncates to at most `max` Unicode scalar values (never panics on multi-byte UTF-8).
pub(crate) fn truncate(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_statuses_are_exactly_rate_limit_and_server_errors() {
        assert!(is_transient(StatusCode::TOO_MANY_REQUESTS));
        assert!(is_transient(StatusCode::BAD_GATEWAY));
        assert!(is_transient(StatusCode::INTERNAL_SERVER_ERROR));
        assert!(!is_transient(StatusCode::UNAUTHORIZED));
        assert!(!is_transient(StatusCode::BAD_REQUEST));
        assert!(!is_transient(StatusCode::OK));
    }

    /// Accepts one request and answers with `chunks` body bytes, `gap` apart.
    fn drip_server(chunks: usize, gap: Duration) -> String {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0u8; 4096]);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {chunks}\r\n\r\n"
            );
            for _ in 0..chunks {
                std::thread::sleep(gap);
                // The client hanging up early is one of the outcomes under test.
                if stream.write_all(b"x").is_err() {
                    return;
                }
            }
        });
        url
    }

    #[tokio::test]
    async fn a_stream_may_outlast_the_idle_timeout_but_not_go_silent_for_it() {
        let idle = Duration::from_millis(400);
        let client = streaming_client("test", "http://127.0.0.1", idle).unwrap();

        // 10 chunks 80 ms apart: 800 ms in total, never silent for 400 ms.
        let url = drip_server(10, Duration::from_millis(80));
        let body = client.get(url).send().await.unwrap().text().await.unwrap();
        assert_eq!(body.len(), 10, "a slow but live stream completes");

        // Silent for longer than the limit: the stalled server is given up on.
        let url = drip_server(1, Duration::from_secs(3));
        let stalled = client.get(url).send().await.unwrap().text().await;
        assert!(stalled.unwrap_err().is_timeout());
    }

    #[test]
    fn truncate_respects_multibyte_utf8_boundaries() {
        let text = "é".repeat(250);
        let out = truncate(&text, 200);
        assert!(out.ends_with("..."));
        assert_eq!(out.chars().count(), 203);
        assert_eq!(truncate("short", 200), "short");
    }
}
