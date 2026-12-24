//! The Google Gemini generation provider (IDX-14, feature `api-gemini`):
//! `POST /v1beta/models/{model}:streamGenerateContent?alt=sse`.
//!
//! Grounding: `GenRequest::enable_web_search` maps to the `google_search` tool
//! declaration — the tool is sent **only** when the flag is set, matching the prompt
//! rule (`prompts/rag.rs::WEB_SEARCH_RULE` tells the model the tool "is available";
//! declaring it unconditionally would invite calls the directive forbids).
//! `json_mode` maps to `generationConfig.responseMimeType = "application/json"`.

use async_trait::async_trait;
use hiddengems_core::contract::{
    ChatRole, GenRequest, GenResponse, GenUsage, GenerationProvider, OnDelta,
};
use hiddengems_core::error::{ProviderError, Result};

use super::finish::{self, Ending};
use super::sse::SseParser;
use crate::embed::retry;

pub const ENV_BASE_URL: &str = "HG_TEST_GEMINI_BASE";
pub const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";
/// The default chat model when the caller does not pin one.
pub const DEFAULT_MODEL: &str = "gemini-2.5-flash";

/// Gemini generator for one fixed chat model.
pub struct GeminiGenerator {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
}

impl GeminiGenerator {
    /// `base_url` overrides the default endpoint (tests point it at a mock server).
    /// Retry policy is NOT configured here: the [`crate::ProviderChain`] owns the single
    /// retry budget; this provider makes exactly one attempt per call.
    pub fn new(
        api_key: impl Into<String>,
        model: impl Into<String>,
        base_url: Option<&str>,
    ) -> Result<Self> {
        let base_url = match base_url {
            Some(url) => url.to_owned(),
            None => std::env::var(ENV_BASE_URL).unwrap_or_else(|_| DEFAULT_BASE_URL.to_owned()),
        };
        Ok(Self {
            http: retry::build_streaming_client("gemini", &base_url)?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key: api_key.into(),
            model: model.into(),
        })
    }

    /// [`DEFAULT_MODEL`] with the given key.
    pub fn with_default_model(api_key: impl Into<String>) -> Result<Self> {
        Self::new(api_key, DEFAULT_MODEL, None)
    }

    /// The `streamGenerateContent?alt=sse` request body for `req`.
    fn request_body(&self, req: &GenRequest) -> serde_json::Value {
        let mut contents: Vec<serde_json::Value> = Vec::new();
        for turn in &req.history {
            contents.push(serde_json::json!({
                "role": match turn.role {
                    ChatRole::Assistant => "model",
                    // Gemini has no system role in `contents`; stray system turns ride
                    // as user text (the structured `systemInstruction` covers the real
                    // system prompt).
                    _ => "user",
                },
                "parts": [{ "text": turn.content }],
            }));
        }
        contents.push(serde_json::json!({
            "role": "user",
            "parts": [{ "text": req.prompt }],
        }));

        let mut body = serde_json::json!({ "contents": contents });
        if let Some(system) = &req.system {
            body["systemInstruction"] = serde_json::json!({ "parts": [{ "text": system }] });
        }
        let mut config = serde_json::json!({});
        if let Some(max_tokens) = req.max_tokens {
            config["maxOutputTokens"] = serde_json::json!(max_tokens);
        }
        if let Some(temperature) = req.temperature {
            config["temperature"] = serde_json::json!(temperature);
        }
        if !req.stop_sequences.is_empty() {
            config["stopSequences"] = serde_json::json!(req.stop_sequences);
        }
        if req.json_mode {
            config["responseMimeType"] = serde_json::json!("application/json");
        }
        body["generationConfig"] = config;
        if req.enable_web_search {
            body["tools"] = serde_json::json!([{ "google_search": {} }]);
        }
        body
    }
}

#[async_trait]
impl GenerationProvider for GeminiGenerator {
    async fn generate_stream(
        &self,
        req: GenRequest,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<GenResponse> {
        let url = format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            self.base_url, self.model
        );
        let request = self
            .http
            .post(url)
            .header("x-goog-api-key", &self.api_key)
            .json(&self.request_body(&req));
        let response = retry::send_once(request, "gemini").await?;
        let mut response = retry::error_for_status(response, "gemini").await?;

        let mut sse = SseParser::new();
        let mut text = String::new();
        let mut usage = GenUsage::default();
        // Gemini's SSE contract: the last candidate event carries a `finishReason`
        // ("STOP", "MAX_TOKENS", ...). A stream that ends without one is truncated —
        // accepting a bare EOF would present a partial answer as a complete one.
        let mut finish_reason: Option<String> = None;
        loop {
            // Once text has reached the caller a retry would print it twice, so only a
            // stream that has emitted nothing is worth another attempt.
            let payload = match sse.next_data() {
                Some(payload) => payload,
                None => match response.chunk().await.map_err(|error| {
                    retry::transport_error("gemini", "stream", error, text.is_empty())
                })? {
                    Some(chunk) => {
                        sse.push(&chunk)
                            .map_err(|msg| ProviderError::new("gemini", msg))?;
                        continue;
                    }
                    None => match sse.finish() {
                        Some(payload) => payload,
                        None => break,
                    },
                },
            };
            let value: serde_json::Value = serde_json::from_str(&payload).map_err(|error| {
                ProviderError::new("gemini", format!("malformed SSE chunk: {error}"))
            })?;
            if let Some(problem) = value.get("error").filter(|v| !v.is_null()) {
                return Err(finish::stream_error("gemini", problem, text.is_empty()).into());
            }
            // A refused prompt gets no candidate, so no `finishReason` ever follows.
            if let Some(reason) = value["promptFeedback"]["blockReason"].as_str() {
                return Err(finish::blocked("gemini", "the prompt", reason).into());
            }
            if let Some(parts) = value["candidates"][0]["content"]["parts"].as_array() {
                for part in parts {
                    if part["thought"].as_bool() == Some(true) {
                        continue;
                    }
                    if let Some(piece) = part["text"].as_str()
                        && !piece.is_empty()
                    {
                        on_delta(piece)?;
                        text.push_str(piece);
                    }
                }
            }
            if let Some(reason) = value["candidates"][0]["finishReason"]
                .as_str()
                .filter(|r| !r.is_empty() && *r != "FINISH_REASON_UNSPECIFIED")
            {
                finish_reason = Some(reason.to_owned());
            }
            if let Some(tokens) = value.get("usageMetadata").filter(|v| v.is_object()) {
                if let Some(n) = tokens["promptTokenCount"].as_u64() {
                    usage.input_tokens = n;
                }
                let answer = tokens["candidatesTokenCount"].as_u64();
                // Thinking is billed as output, and is not part of the other count.
                let thoughts = tokens["thoughtsTokenCount"].as_u64();
                if answer.or(thoughts).is_some() {
                    usage.output_tokens = answer.unwrap_or(0) + thoughts.unwrap_or(0);
                }
            }
        }
        if finish_reason.is_none() {
            return Err(finish::incomplete(
                "gemini",
                "the connection closed without a `finishReason`",
                text.is_empty(),
            )
            .into());
        }
        let truncated = finish::check("gemini", finish_reason.as_deref(), ending, &text)?;
        Ok(GenResponse {
            text,
            usage,
            truncated,
            model: format!("gemini/{}", self.model),
        })
    }
}

/// What a Gemini `finishReason` says about the answer.
fn ending(reason: &str) -> Ending {
    match reason {
        "STOP" => Ending::Complete,
        "SAFETY" | "RECITATION" | "LANGUAGE" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" => {
            Ending::Blocked
        }
        // MAX_TOKENS, OTHER, MALFORMED_FUNCTION_CALL and whatever is added next: not a
        // block, but not a clean stop either.
        _ => Ending::Truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hiddengems_core::contract::ChatMessage;

    #[test]
    fn the_web_search_tool_is_declared_only_when_requested() {
        let generator = GeminiGenerator::with_default_model("key").unwrap();
        let mut req = GenRequest::new("who is X?");
        req.enable_web_search = true;
        let body = generator.request_body(&req);
        assert_eq!(
            body["tools"],
            serde_json::json!([{ "google_search": {} }]),
            "the google_search tool matches prompts/rag.rs WEB_SEARCH_RULE"
        );

        req.enable_web_search = false;
        let body = generator.request_body(&req);
        assert!(body.get("tools").is_none(), "no tool without the flag");
    }

    #[test]
    fn request_bodies_map_the_contract_fields() {
        let generator = GeminiGenerator::with_default_model("key").unwrap();
        let req = GenRequest {
            prompt: "the question".into(),
            system: Some("be terse".into()),
            history: vec![
                ChatMessage {
                    role: ChatRole::User,
                    content: "hi".into(),
                },
                ChatMessage {
                    role: ChatRole::Assistant,
                    content: "hello".into(),
                },
            ],
            max_tokens: Some(128),
            temperature: Some(0.7),
            stop_sequences: vec!["DONE".into()],
            json_mode: true,
            enable_web_search: false,
        };
        let body = generator.request_body(&req);
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "be terse");
        let contents = body["contents"].as_array().unwrap();
        assert_eq!(contents.len(), 3, "history + user turn");
        assert_eq!(contents[0]["role"], "user");
        assert_eq!(contents[1]["role"], "model", "assistant maps to model");
        assert_eq!(contents[2]["parts"][0]["text"], "the question");
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 128);
        let temperature = body["generationConfig"]["temperature"].as_f64().unwrap();
        assert!((temperature - 0.7).abs() < 1e-6, "{temperature}");
        assert_eq!(
            body["generationConfig"]["stopSequences"],
            serde_json::json!(["DONE"])
        );
        assert_eq!(
            body["generationConfig"]["responseMimeType"],
            "application/json"
        );
    }
}
