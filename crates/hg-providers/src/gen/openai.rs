//! The OpenAI generation provider (IDX-14, feature `api-openai`):
//! `POST /v1/chat/completions` with SSE streaming.
//!
//! The `external` provider, a server of the user's own, speaks the same wire format.
//! Cancellation: a delta callback error (or the caller dropping the future) drops the response, which closes
//! the HTTP connection and stops server-side generation.
//!
//! Task hints have no analog here (invariant 3 is a local-embedder concern), and
//! `enable_web_search` is ignored: OpenAI exposes no `google_search` tool, and the
//! contract says providers without the tool skip the flag.

use async_trait::async_trait;
use hiddengems_core::config::{EXTERNAL_PROVIDER, api_root, warn_if_key_is_readable};
use hiddengems_core::contract::{
    ChatRole, GenRequest, GenResponse, GenUsage, GenerationProvider, OnDelta,
};
use hiddengems_core::error::{Error, ProviderError, Result};

use super::finish::{self, Ending};
use super::markers;
use super::sse::SseParser;
use crate::embed::retry;

const OPENAI: &str = "openai";
pub const ENV_BASE_URL: &str = "HG_TEST_OPENAI_BASE";
pub const DEFAULT_BASE_URL: &str = "https://api.openai.com";
/// The default chat model when the caller does not pin one.
pub const DEFAULT_MODEL: &str = "gpt-4o-mini";

/// OpenAI chat completions limits `stop` to four sequences.
const MAX_STOP_SEQUENCES: usize = 4;

/// The chat-completions client for `api.openai.com` and for a server of the user's own.
#[derive(Clone)]
pub(crate) struct ChatCompletionsClient {
    http: reqwest::Client,
    endpoint: String,
    /// `None` for a server that needs no bearer token.
    api_key: Option<String>,
    provider: &'static str,
}

impl ChatCompletionsClient {
    pub(crate) fn new(
        provider: &'static str,
        base_url: Option<&str>,
        env_base_url: &str,
        default_base_url: &'static str,
        api_key: Option<String>,
    ) -> Result<Self> {
        let base_url = match base_url {
            Some(url) => url.to_owned(),
            None => std::env::var(env_base_url).unwrap_or_else(|_| default_base_url.to_owned()),
        };
        let root = format!("{}/v1", base_url.trim_end_matches('/'));
        Self::at(provider, &root, api_key)
    }

    /// `root` is what `/chat/completions` is appended to.
    pub(crate) fn at(provider: &'static str, root: &str, api_key: Option<String>) -> Result<Self> {
        Ok(Self {
            http: retry::build_streaming_client(provider, root)?,
            endpoint: format!("{root}/chat/completions"),
            api_key,
            provider,
        })
    }
}

/// OpenAI message array for a [`GenRequest`]: system, then history, then the user turn.
pub(crate) fn chat_messages(req: &GenRequest) -> Vec<serde_json::Value> {
    let mut messages = Vec::new();
    if let Some(system) = &req.system {
        messages.push(serde_json::json!({ "role": "system", "content": system }));
    }
    for turn in &req.history {
        let role = match turn.role {
            ChatRole::System => "system",
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
        };
        messages.push(serde_json::json!({ "role": role, "content": turn.content }));
    }
    messages.push(serde_json::json!({ "role": "user", "content": req.prompt }));
    messages
}

/// The request body for `req`.
pub(crate) fn chat_completions_body(model: &str, req: &GenRequest) -> serde_json::Value {
    let mut body = serde_json::json!({
        "model": model,
        "messages": chat_messages(req),
    });
    if let Some(max_tokens) = req.max_tokens {
        body["max_tokens"] = serde_json::json!(max_tokens);
    }
    if let Some(temperature) = req.temperature {
        body["temperature"] = serde_json::json!(temperature);
    }
    if !req.stop_sequences.is_empty() {
        let stops: Vec<&String> = req.stop_sequences.iter().take(MAX_STOP_SEQUENCES).collect();
        body["stop"] = serde_json::json!(stops);
    }
    if req.json_mode {
        body["response_format"] = serde_json::json!({ "type": "json_object" });
    }
    body
}

/// Streams one chat completion through `on_delta`, returning the full response with the
/// usage from the final chunk (`stream_options.include_usage`).
///
/// Completion contract: the stream is successful only when the provider sent the
/// `[DONE]` sentinel. Deltas followed by a bare EOF are an incomplete stream and fail
/// with a [`ProviderError`] — a partially printed answer must surface as an error, not
/// as a synthesized complete one (the CLI streams deltas live). A stream that did
/// complete is still judged by its `finish_reason` ([`super::finish`]).
pub(crate) async fn stream_chat_completions(
    client: &ChatCompletionsClient,
    model: &str,
    req: GenRequest,
    on_delta: &mut OnDelta<'_>,
) -> Result<GenResponse> {
    // OpenAI keeps text and markers apart itself. The servers for models on a computer of the
    // user do not.
    let req = if client.provider == OPENAI {
        req
    } else {
        markers::quote_request(&req, |text| markers::quote(text).into_owned())
    };
    let mut body = chat_completions_body(model, &req);
    body["stream"] = serde_json::json!(true);
    body["stream_options"] = serde_json::json!({ "include_usage": true });

    let mut request = client.http.post(&client.endpoint).json(&body);
    if let Some(api_key) = &client.api_key {
        request = request.bearer_auth(api_key);
    }
    let provider = client.provider;
    let response = retry::send_once(request, provider).await?;
    let mut response = retry::error_for_status(response, provider).await?;

    let mut sse = SseParser::new();
    let mut text = String::new();
    let mut usage = GenUsage::default();
    let mut finish_reason: Option<String> = None;
    loop {
        // Once text has reached the caller a retry would print it twice, so only a
        // stream that has emitted nothing is worth another attempt.
        let payload = match sse.next_data() {
            Some(payload) => payload,
            None => match response.chunk().await.map_err(|error| {
                retry::transport_error(provider, "stream", error, text.is_empty())
            })? {
                Some(chunk) => {
                    sse.push(&chunk)
                        .map_err(|msg| ProviderError::new(provider, msg))?;
                    continue;
                }
                None => match sse.finish() {
                    Some(payload) => payload,
                    None => break,
                },
            },
        };
        if payload.trim() == "[DONE]" {
            let truncated = finish::check(provider, finish_reason.as_deref(), ending, &text)?;
            return Ok(GenResponse {
                text,
                usage,
                truncated,
                model: format!("{provider}/{model}"),
            });
        }
        let value: serde_json::Value = serde_json::from_str(&payload).map_err(|error| {
            ProviderError::new(provider, format!("malformed SSE chunk: {error}"))
        })?;
        if let Some(problem) = value.get("error").filter(|v| !v.is_null()) {
            return Err(finish::stream_error(provider, problem, text.is_empty()).into());
        }
        if let Some(reason) = value["choices"][0]["finish_reason"].as_str() {
            finish_reason = Some(reason.to_owned());
        }
        if let Some(delta) = value["choices"][0]["delta"]["content"].as_str()
            && !delta.is_empty()
        {
            on_delta(delta)?;
            text.push_str(delta);
        }
        if let Some(tokens) = value.get("usage").filter(|v| v.is_object()) {
            if let Some(n) = tokens["prompt_tokens"].as_u64() {
                usage.input_tokens = n;
            }
            if let Some(n) = tokens["completion_tokens"].as_u64() {
                usage.output_tokens = n;
            }
        }
    }
    Err(finish::incomplete(
        provider,
        "the connection closed before the `[DONE]` sentinel",
        text.is_empty(),
    )
    .into())
}

/// What an OpenAI `finish_reason` says about the answer.
fn ending(reason: &str) -> Ending {
    match reason {
        "content_filter" => Ending::Blocked,
        "length" => Ending::Truncated,
        _ => Ending::Complete,
    }
}

/// OpenAI generator for one fixed chat model.
pub struct OpenAiGenerator {
    client: ChatCompletionsClient,
    model: String,
}

impl OpenAiGenerator {
    /// `base_url` overrides the default endpoint (tests point it at a mock server).
    /// Retry policy is NOT configured here: the [`crate::ProviderChain`] owns the single
    /// retry budget; this provider makes exactly one attempt per call.
    pub fn new(
        api_key: impl Into<String>,
        model: impl Into<String>,
        base_url: Option<&str>,
    ) -> Result<Self> {
        Ok(Self {
            client: ChatCompletionsClient::new(
                OPENAI,
                base_url,
                ENV_BASE_URL,
                DEFAULT_BASE_URL,
                Some(api_key.into()),
            )?,
            model: model.into(),
        })
    }

    /// A model on the user's own server (`[providers.external_answers]`), with or without a
    /// key.
    pub fn external(base_url: &str, api_key: Option<String>, model: &str) -> Result<Self> {
        let root = api_root(base_url)
            .map_err(|message| Error::config("providers.external_answers.base_url", message))?;
        if api_key.is_some() {
            warn_if_key_is_readable(&root);
        }
        Ok(Self {
            client: ChatCompletionsClient::at(EXTERNAL_PROVIDER, &root, api_key)?,
            model: model.trim().to_owned(),
        })
    }

    /// [`DEFAULT_MODEL`] with the given key.
    pub fn with_default_model(api_key: impl Into<String>) -> Result<Self> {
        Self::new(api_key, DEFAULT_MODEL, None)
    }
}

#[async_trait]
impl GenerationProvider for OpenAiGenerator {
    async fn generate_stream(
        &self,
        req: GenRequest,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<GenResponse> {
        stream_chat_completions(&self.client, &self.model, req, on_delta).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hiddengems_core::contract::ChatMessage;

    #[test]
    fn request_bodies_honor_the_contract_fields() {
        let req = GenRequest {
            prompt: "the question".into(),
            system: Some("be terse".into()),
            history: vec![ChatMessage {
                role: ChatRole::Assistant,
                content: "earlier".into(),
            }],
            max_tokens: Some(256),
            temperature: Some(0.3),
            stop_sequences: vec!["STOP".into(), "END".into()],
            json_mode: true,
            enable_web_search: true,
        };
        let body = chat_completions_body("gpt-x", &req);
        assert_eq!(body["model"], "gpt-x");
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3, "system + history + user");
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[2]["content"], "the question");
        assert_eq!(body["max_tokens"], 256);
        let temperature = body["temperature"].as_f64().unwrap();
        assert!((temperature - 0.3).abs() < 1e-6, "{temperature}");
        assert_eq!(body["stop"], serde_json::json!(["STOP", "END"]));
        assert_eq!(body["response_format"]["type"], "json_object");
        // `enable_web_search` has no OpenAI mapping: no tools key is emitted.
        assert!(body.get("tools").is_none());
    }

    #[test]
    fn stop_sequences_are_clipped_to_the_api_limit() {
        let mut req = GenRequest::new("q");
        req.stop_sequences = (0..6).map(|i| format!("s{i}")).collect();
        let body = chat_completions_body("m", &req);
        assert_eq!(body["stop"].as_array().unwrap().len(), MAX_STOP_SEQUENCES);
    }
}
