//! The OpenAI embedding provider (IDX-5, feature `api-openai`): `/v1/embeddings` with
//! batch input.
//!
//! Invariant notes: OpenAI v3 embeddings arrive already L2-normalized, so this provider
//! does **not** re-normalize (invariant 2: never double-normalize); the model id carries
//! no normalization suffix because the API side owns it. Task hints are ignored
//! (invariant 3). The response's `total_tokens` feeds the usage counter the caller
//! records into the `kv` cost ledger (key `ledger/embed/openai`).

use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use hiddengems_core::contract::{EmbedInput, EmbeddingModelId, EmbeddingProvider};
use hiddengems_core::error::{ProviderError, Result};

use super::retry;

/// The `HG_*`-style env override for the endpoint (tests point it at a mock server).
pub const ENV_BASE_URL: &str = "HG_TEST_OPENAI_BASE";
pub const DEFAULT_BASE_URL: &str = "https://api.openai.com";
/// Native dimensions of the default models (recorded in the model id, invariant 1).
pub const TEXT_EMBEDDING_3_SMALL_DIMS: u32 = 1536;
pub const TEXT_EMBEDDING_3_LARGE_DIMS: u32 = 3072;

/// OpenAI embedder for one fixed model.
pub struct OpenAiEmbedder {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
    dims: u32,
    total_tokens: AtomicU64,
}

impl OpenAiEmbedder {
    /// `base_url` overrides the default endpoint (tests use the mock server's URL).
    pub fn new(
        api_key: impl Into<String>,
        model: impl Into<String>,
        dims: u32,
        base_url: Option<&str>,
    ) -> Result<Self> {
        let base_url = match base_url {
            Some(url) => url.to_owned(),
            None => std::env::var(ENV_BASE_URL).unwrap_or_else(|_| DEFAULT_BASE_URL.to_owned()),
        };
        Ok(Self {
            http: retry::build_http_client("openai", &base_url)?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key: api_key.into(),
            model: model.into(),
            dims,
            total_tokens: AtomicU64::new(0),
        })
    }

    /// `text-embedding-3-small` (1536-d), the cheap default. No retry policy here:
    /// the [`crate::ProviderChain`] owns the single retry budget.
    pub fn text_embedding_3_small(api_key: impl Into<String>) -> Result<Self> {
        Self::new(
            api_key,
            "text-embedding-3-small",
            TEXT_EMBEDDING_3_SMALL_DIMS,
            None,
        )
    }

    /// Tokens spent through this instance; the caller persists the ledger to `kv`.
    pub fn total_tokens(&self) -> u64 {
        self.total_tokens.load(Ordering::Relaxed)
    }

    async fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let body = serde_json::json!({ "model": self.model, "input": texts });
        let request = self
            .http
            .post(format!("{}/v1/embeddings", self.base_url))
            .bearer_auth(&self.api_key)
            .json(&body);
        let (vectors, tokens) =
            read_vectors(request, "openai", texts.len(), Some(self.dims)).await?;
        self.total_tokens.fetch_add(tokens, Ordering::Relaxed);
        Ok(vectors)
    }
}

/// Sends an `/embeddings` request and returns its vectors in input order, with the tokens it
/// used. Without `dims`, any length is accepted as long as all agree.
pub(super) async fn read_vectors(
    request: reqwest::RequestBuilder,
    provider: &str,
    count: usize,
    dims: Option<u32>,
) -> Result<(Vec<Vec<f32>>, u64)> {
    let response = retry::send_once(request, provider).await?;
    let response = retry::error_for_status(response, provider).await?;
    let payload = retry::read_json(response, provider).await?;

    // `data` is ordered by `index`; sort defensively in case the API reorders.
    let mut rows: Vec<(u64, Vec<f32>)> = payload["data"]
        .as_array()
        .ok_or_else(|| ProviderError::new(provider, "response has no `data` array"))?
        .iter()
        .map(|row| {
            let index = row["index"]
                .as_u64()
                .ok_or_else(|| ProviderError::new(provider, "row has no numeric `index`"))?;
            let embedding = row["embedding"]
                .as_array()
                .ok_or_else(|| ProviderError::new(provider, "row has no `embedding`"))?
                .iter()
                .map(|v| {
                    v.as_f64()
                        .map(|v| v as f32)
                        .filter(|v| v.is_finite())
                        .ok_or_else(|| {
                            ProviderError::new(provider, "embedding contains non-finite value")
                        })
                })
                .collect::<std::result::Result<Vec<f32>, _>>()?;
            Ok((index, embedding))
        })
        .collect::<std::result::Result<Vec<_>, ProviderError>>()?;
    if rows.len() != count {
        return Err(ProviderError::new(
            provider,
            format!("requested {count} embeddings, got {}", rows.len()),
        )
        .into());
    }
    rows.sort_by_key(|(index, _)| *index);
    if !rows
        .iter()
        .enumerate()
        .all(|(expected, (got, _))| *got == expected as u64)
    {
        return Err(ProviderError::new(
            provider,
            "response `data` indices must be unique and cover 0..count",
        )
        .into());
    }

    let expected = dims.unwrap_or_else(|| rows.first().map_or(0, |(_, row)| row.len() as u32));
    for (index, embedding) in &rows {
        if embedding.is_empty() || embedding.len() as u32 != expected {
            return Err(ProviderError::new(
                provider,
                format!(
                    "row {index} returned {} dims, expected {expected} (invariant 1)",
                    embedding.len(),
                ),
            )
            .into());
        }
    }
    let tokens = payload["usage"]["total_tokens"].as_u64().unwrap_or(0);
    Ok((rows.into_iter().map(|(_, row)| row).collect(), tokens))
}

#[async_trait]
impl EmbeddingProvider for OpenAiEmbedder {
    fn id(&self) -> EmbeddingModelId {
        format!("openai/{}@{}", self.model, self.dims)
    }

    fn dimensions(&self) -> u32 {
        self.dims
    }

    fn max_batch(&self) -> usize {
        // OpenAI caps an embeddings request (inputs *and* tokens); stay conservative.
        128
    }

    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let mut vectors = Vec::with_capacity(inputs.len());
        for batch in inputs.chunks(self.max_batch()) {
            let texts = super::texts_of(batch)?;
            vectors.extend(self.embed_batch(&texts).await?);
        }
        Ok(vectors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ids_carry_provider_model_and_native_dims() {
        let embedder = OpenAiEmbedder::text_embedding_3_small("key").unwrap();
        assert_eq!(embedder.id(), "openai/text-embedding-3-small@1536");
        assert_eq!(embedder.dimensions(), 1536);
        // The env override wins over the default endpoint.
        let embedder = OpenAiEmbedder::new(
            "key",
            "text-embedding-3-large",
            TEXT_EMBEDDING_3_LARGE_DIMS,
            Some("http://127.0.0.1:9/"),
        )
        .unwrap();
        assert_eq!(embedder.id(), "openai/text-embedding-3-large@3072");
    }

    #[test]
    fn api_inputs_must_be_text() {
        let input = EmbedInput {
            text: None,
            image: Some(vec![1]),
            audio: None,
            hint: hiddengems_core::contract::TaskHint::Document,
            is_query: false,
        };
        assert!(super::super::texts_of(&[input]).is_err());
    }
}
