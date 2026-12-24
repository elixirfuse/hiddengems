//! The OpenAI-compatible external transcription client (AUD-3, feature
//! `asr-external`): posts closed segments as 16-bit PCM WAV multipart to
//! `<base_url>/audio/transcriptions` (`reqwest`, rustls) and reads `{"text": ...}` back.

use std::time::Duration;

use async_trait::async_trait;
use hiddengems_core::config::{api_root, is_loopback, warn_if_key_is_readable};
use reqwest::Client;
use reqwest::multipart::{Form, Part};

use crate::asr::{AsrProvider, TranscriptSegment};
use crate::error::{AsrError, Result};
use crate::wav;

/// The provider identity prefix recorded on transcripts.
pub const PROVIDER_PREFIX: &str = "external";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const RETRY_AFTER: [Duration; 2] = [Duration::from_millis(500), Duration::from_secs(2)];
const MAX_RETRY_WAIT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BYTES: usize = 64 * 1024;

/// An OpenAI-compatible `/v1/audio/transcriptions` client.
pub struct ExternalAsr {
    http: Client,
    endpoint: String,
    api_key: Option<String>,
    model: String,
    timeout: Duration,
    retries: bool,
}

fn snippet(body: &str) -> String {
    body.chars().take(400).collect()
}

fn host_port(url: &reqwest::Url) -> Option<String> {
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

fn failed(stage: &str, error: &reqwest::Error) -> AsrError {
    let mut message = format!("{stage}: {error}");
    let mut cause = std::error::Error::source(error);
    while let Some(inner) = cause {
        message.push_str(&format!(": {inner}"));
        cause = inner.source();
    }
    match error.url().and_then(host_port) {
        Some(server) if error.is_connect() || error.is_timeout() => {
            AsrError::Unreachable { server, message }
        }
        _ => AsrError::Runtime(message),
    }
}

fn parse_retry_after(response: &reqwest::Response) -> Option<Duration> {
    let raw = response.headers().get(reqwest::header::RETRY_AFTER)?;
    let secs = raw.to_str().ok()?.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(secs).min(MAX_RETRY_WAIT))
}

async fn read_bounded(
    mut response: reqwest::Response,
    max_bytes: usize,
    truncate_on_limit: bool,
) -> std::result::Result<String, AsrError> {
    let mut body = Vec::new();
    // Errors of the body do not name the server, and without it a timeout is asked again.
    let url = response.url().clone();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| failed("body", &error.with_url(url.clone())))?
    {
        let remaining = max_bytes.saturating_sub(body.len());
        if chunk.len() > remaining {
            if truncate_on_limit {
                body.extend_from_slice(&chunk[..remaining]);
                break;
            }
            return Err(AsrError::Response(format!(
                "response exceeded {max_bytes} bytes"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

impl ExternalAsr {
    /// Builds a client for `base_url` (see [`api_root`]); `api_key` becomes a `Bearer`
    /// token when present; `model` is the form's `model` field.
    pub fn new(
        base_url: &str,
        api_key: Option<impl Into<String>>,
        model: impl Into<String>,
    ) -> Result<Self> {
        let root = api_root(base_url)
            .map_err(|message| AsrError::Runtime(format!("speech server address {message}")))?;
        if api_key.is_some() {
            warn_if_key_is_readable(&root);
        }
        let mut http = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        if is_loopback(&root) {
            http = http.no_proxy();
        }
        Ok(Self {
            http: http
                .build()
                .map_err(|e| AsrError::Runtime(format!("http client: {e}")))?,
            endpoint: format!("{root}/audio/transcriptions"),
            api_key: api_key.map(Into::into),
            model: model.into().trim().to_owned(),
            timeout: REQUEST_TIMEOUT,
            retries: true,
        })
    }

    /// Overrides the per-request timeout (used by short connection probes).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Disables automatic retries (used by short connection probes).
    pub fn without_retries(mut self) -> Self {
        self.retries = false;
        self
    }

    /// One upload. Returns the response body, or `(error, transient, retry_after)`.
    async fn send(
        &self,
        wav_bytes: Vec<u8>,
        lang_hint: Option<&str>,
    ) -> std::result::Result<String, (AsrError, bool, Option<Duration>)> {
        let file = Part::bytes(wav_bytes)
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|e| (AsrError::Runtime(format!("multipart: {e}")), false, None))?;
        let mut form = Form::new()
            .text("model", self.model.clone())
            .text("response_format", "json")
            .part("file", file);
        if let Some(language) = lang_hint
            .and_then(super::language_code)
            .filter(|code| !code.eq_ignore_ascii_case("auto"))
        {
            form = form.text("language", language);
        }
        let mut request = self
            .http
            .post(&self.endpoint)
            .timeout(self.timeout)
            .multipart(form);
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let response = request.send().await.map_err(|e| {
            // The server has had all the time it gets, and the recorder keeps the audio.
            let hangs = e.is_timeout() && !e.is_connect();
            (failed("request", &e), !e.is_builder() && !hangs, None)
        })?;
        let status = response.status();
        let retry_after = parse_retry_after(&response);
        if !status.is_success() {
            let transient = status.is_server_error() || status.as_u16() == 429;
            let body = match read_bounded(response, MAX_ERROR_BYTES, true).await {
                // It hangs, so asking again would only wait again.
                Err(error @ AsrError::Unreachable { .. }) if transient => {
                    return Err((error, false, None));
                }
                body => body.unwrap_or_default(),
            };
            let error = AsrError::Request {
                status: status.as_u16(),
                body: snippet(&body),
            };
            return Err((error, transient, retry_after));
        }
        let body = read_bounded(response, MAX_RESPONSE_BYTES, false)
            .await
            .map_err(|e| {
                let transient = !matches!(e, AsrError::Response(_) | AsrError::Unreachable { .. });
                (e, transient, None)
            })?;
        Ok(body)
    }
}

#[async_trait]
impl AsrProvider for ExternalAsr {
    fn id(&self) -> String {
        format!("{PROVIDER_PREFIX}/{}", self.model)
    }

    fn is_local(&self) -> bool {
        false
    }

    async fn transcribe(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        lang_hint: Option<&str>,
    ) -> Result<Vec<TranscriptSegment>> {
        if pcm.is_empty() {
            return Ok(Vec::new());
        }
        if sample_rate == 0 {
            return Err(AsrError::Runtime("sample_rate must be greater than 0".into()).into());
        }
        let wav_bytes = wav::encode_wav_bytes(sample_rate, pcm)?;
        let mut pauses = RETRY_AFTER.iter();
        let body = loop {
            match self.send(wav_bytes.clone(), lang_hint).await {
                Ok(body) => break body,
                Err((error, transient, retry_after)) if self.retries && transient => {
                    match pauses.next() {
                        Some(default_pause) => {
                            let wait = retry_after.unwrap_or(*default_pause);
                            tracing::warn!("transcription failed, trying again: {error}");
                            tokio::time::sleep(wait).await;
                        }
                        None => return Err(error.into()),
                    }
                }
                Err((error, _, _)) => return Err(error.into()),
            }
        };
        let parsed: serde_json::Value = serde_json::from_str(&body)
            .map_err(|e| AsrError::Response(format!("{e} in {}", snippet(&body))))?;
        let text = parsed
            .get("text")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| AsrError::Response(format!("no `text` field in {}", snippet(&body))))?;
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![TranscriptSegment {
            text,
            start_ms: 0,
            end_ms: pcm.len() as u64 * 1000 / u64::from(sample_rate),
            confidence: None,
            words: Vec::new(),
        }])
    }
}

#[cfg(test)]
#[path = "external_tests.rs"]
mod tests;
