//! The Google Gemini embedding provider (IDX-5, feature `api-gemini`):
//! `models/{model}:batchEmbedContents` on the Generative Language API.
//!
//! Invariant notes: Gemini returns unnormalized float vectors, so this provider
//! L2-normalizes at write time and the model id records that with a `+norm` suffix so
//! rows from differently-normalized spaces are never mixed (invariants 1 + 2). Task
//! hints are ignored (invariant 3).

use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use hiddengems_core::contract::{EmbedInput, EmbeddingModelId, EmbeddingProvider};
use hiddengems_core::error::{ProviderError, Result};

use super::{retry, texts_of, vectors};

pub const ENV_BASE_URL: &str = "HG_TEST_GEMINI_BASE";
pub const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com";
/// Native dimension of `gemini-embedding-001`.
pub const GEMINI_EMBEDDING_001_DIMS: u32 = 3072;

/// Gemini embedder for one fixed model.
pub struct GeminiEmbedder {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
    dims: u32,
    /// Gemini reports no usage on this endpoint; the counter counts embedded inputs.
    total_inputs: AtomicU64,
}

impl GeminiEmbedder {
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
            http: retry::build_http_client("gemini", &base_url)?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key: api_key.into(),
            model: model.into(),
            dims,
            total_inputs: AtomicU64::new(0),
        })
    }

    /// `gemini-embedding-001` (3072-d native), the documented default. No retry policy
    /// here: the [`crate::ProviderChain`] owns the single retry budget.
    pub fn gemini_embedding_001(api_key: impl Into<String>) -> Result<Self> {
        Self::new(
            api_key,
            "gemini-embedding-001",
            GEMINI_EMBEDDING_001_DIMS,
            None,
        )
    }

    /// Inputs embedded through this instance (the usage proxy the ledger records).
    pub fn total_tokens(&self) -> u64 {
        self.total_inputs.load(Ordering::Relaxed)
    }

    async fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let requests: Vec<serde_json::Value> = texts
            .iter()
            .map(|text| {
                serde_json::json!({
                    "model": format!("models/{}", self.model),
                    "content": { "parts": [{ "text": text }] },
                })
            })
            .collect();
        let url = format!(
            "{}/v1beta/models/{}:batchEmbedContents",
            self.base_url, self.model
        );
        let request = self
            .http
            .post(url)
            .header("x-goog-api-key", &self.api_key)
            .json(&serde_json::json!({ "requests": requests }));
        let response = retry::send_once(request, "gemini").await?;
        let response = retry::error_for_status(response, "gemini").await?;
        let payload = retry::read_json(response, "gemini").await?;

        let embeddings = payload["embeddings"]
            .as_array()
            .ok_or_else(|| ProviderError::new("gemini", "response has no `embeddings` array"))?;
        if embeddings.len() != texts.len() {
            return Err(ProviderError::new(
                "gemini",
                format!(
                    "requested {} embeddings, got {}",
                    texts.len(),
                    embeddings.len()
                ),
            )
            .into());
        }

        let mut vectors_out = Vec::with_capacity(embeddings.len());
        for (i, row) in embeddings.iter().enumerate() {
            let mut vector: Vec<f32> = row["values"]
                .as_array()
                .ok_or_else(|| ProviderError::new("gemini", "row has no `values`"))?
                .iter()
                .map(|v| {
                    v.as_f64()
                        .map(|v| v as f32)
                        .filter(|v| v.is_finite())
                        .ok_or_else(|| {
                            ProviderError::new("gemini", "embedding contains non-finite value")
                        })
                })
                .collect::<std::result::Result<Vec<f32>, _>>()?;
            if vector.len() as u32 != self.dims {
                return Err(ProviderError::new(
                    "gemini",
                    format!(
                        "row {i} returned {} dims, expected {} (invariant 1)",
                        vector.len(),
                        self.dims
                    ),
                )
                .into());
            }
            // Unnormalized API: normalize here, at write time (invariant 2).
            vectors::l2_normalize(&mut vector);
            vectors_out.push(vector);
        }
        self.total_inputs
            .fetch_add(texts.len() as u64, Ordering::Relaxed);
        Ok(vectors_out)
    }
}

#[async_trait]
impl EmbeddingProvider for GeminiEmbedder {
    fn id(&self) -> EmbeddingModelId {
        // `+norm`: this provider normalizes client-side (invariant 2).
        format!("gemini/{}@{}+norm", self.model, self.dims)
    }

    fn dimensions(&self) -> u32 {
        self.dims
    }

    fn max_batch(&self) -> usize {
        // batchEmbedContents accepts up to 100 requests per call.
        100
    }

    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let mut vectors = Vec::with_capacity(inputs.len());
        for batch in inputs.chunks(self.max_batch()) {
            let texts = texts_of(batch)?;
            vectors.extend(self.embed_batch(&texts).await?);
        }
        Ok(vectors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_id_records_the_client_side_normalization() {
        let embedder = GeminiEmbedder::gemini_embedding_001("key").unwrap();
        assert_eq!(embedder.id(), "gemini/gemini-embedding-001@3072+norm");
        assert_eq!(embedder.dimensions(), 3072);
    }
}
