//! The Ollama embedding provider (IDX-5, feature `api-ollama`): `/api/embed` against a
//! local or self-hosted Ollama server.
//!
//! Invariant notes: Ollama returns raw (unnormalized) embeddings, so this provider
//! L2-normalizes at write time and records that in the model id (`+norm`, invariants 1
//! and 2). Task hints are ignored (invariant 3). No API key: the server is trusted
//! local infrastructure, which is why the default chain puts ollama right after
//! local-onnx.

use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use hiddengems_core::contract::{EmbedInput, EmbeddingModelId, EmbeddingProvider};
use hiddengems_core::error::{ProviderError, Result};

use super::{retry, texts_of, vectors};

pub const ENV_BASE_URL: &str = "HG_TEST_OLLAMA_BASE";
pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:11434";
/// Native dimension of `nomic-embed-text`, the commonly served 768-d model.
pub const NOMIC_EMBED_TEXT_DIMS: u32 = 768;

/// Ollama embedder for one fixed model.
pub struct OllamaEmbedder {
    http: reqwest::Client,
    base_url: String,
    model: String,
    dims: u32,
    total_inputs: AtomicU64,
}

impl OllamaEmbedder {
    pub fn new(model: impl Into<String>, dims: u32, base_url: Option<&str>) -> Result<Self> {
        let base_url = match base_url {
            Some(url) => url.to_owned(),
            None => std::env::var(ENV_BASE_URL).unwrap_or_else(|_| DEFAULT_BASE_URL.to_owned()),
        };
        Ok(Self {
            http: retry::build_http_client("ollama", &base_url)?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            model: model.into(),
            dims,
            total_inputs: AtomicU64::new(0),
        })
    }

    /// `nomic-embed-text` (768-d), matching the local index dimensions. No retry
    /// policy here: the [`crate::ProviderChain`] owns the single retry budget.
    pub fn nomic_embed_text() -> Result<Self> {
        Self::new("nomic-embed-text", NOMIC_EMBED_TEXT_DIMS, None)
    }

    /// Inputs embedded through this instance (the usage proxy the ledger records).
    pub fn total_tokens(&self) -> u64 {
        self.total_inputs.load(Ordering::Relaxed)
    }

    async fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let url = format!("{}/api/embed", self.base_url);
        let request = self
            .http
            .post(url)
            .json(&serde_json::json!({ "model": self.model, "input": texts }));
        let response = retry::send_once(request, "ollama").await?;
        let response = retry::error_for_status(response, "ollama").await?;
        let payload = retry::read_json(response, "ollama").await?;

        let embeddings = payload["embeddings"]
            .as_array()
            .ok_or_else(|| ProviderError::new("ollama", "response has no `embeddings` array"))?;
        if embeddings.len() != texts.len() {
            return Err(ProviderError::new(
                "ollama",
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
            let mut vector: Vec<f32> = row
                .as_array()
                .ok_or_else(|| ProviderError::new("ollama", "row is not an array"))?
                .iter()
                .map(|v| {
                    v.as_f64()
                        .map(|v| v as f32)
                        .filter(|v| v.is_finite())
                        .ok_or_else(|| {
                            ProviderError::new("ollama", "embedding contains non-finite value")
                        })
                })
                .collect::<std::result::Result<Vec<f32>, _>>()?;
            if vector.len() as u32 != self.dims {
                return Err(ProviderError::new(
                    "ollama",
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
impl EmbeddingProvider for OllamaEmbedder {
    fn id(&self) -> EmbeddingModelId {
        // `+norm`: this provider normalizes client-side (invariant 2).
        format!("ollama/{}@{}+norm", self.model, self.dims)
    }

    fn dimensions(&self) -> u32 {
        self.dims
    }

    fn max_batch(&self) -> usize {
        // /api/embed has no documented cap; keep requests a sane size.
        64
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
        let embedder = OllamaEmbedder::nomic_embed_text().unwrap();
        assert_eq!(embedder.id(), "ollama/nomic-embed-text@768+norm");
        assert_eq!(embedder.dimensions(), 768);
        assert_eq!(embedder.max_batch(), 64);
    }
}
