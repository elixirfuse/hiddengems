//! A search model on the user's own server (`[providers.external_embedding]`): any
//! OpenAI-compatible `/embeddings` endpoint, with or without a key.
//!
//! Unlike OpenAI itself, these servers promise nothing about vector length, so vectors are
//! always normalized here and the id says so (`+norm`, invariants 1 and 2). Task hints are
//! ignored like for every API provider (invariant 3).

use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use hiddengems_core::config::{EXTERNAL_PROVIDER, api_root, warn_if_key_is_readable};
use hiddengems_core::contract::{EmbedInput, EmbeddingModelId, EmbeddingProvider};
use hiddengems_core::error::{Error, Result};

use super::{openai, retry, texts_of, vectors};

/// Small enough for servers that cap a request (Hugging Face's allows 32), and for a slow
/// one to finish within the request timeout.
const MAX_BATCH: usize = 16;

pub struct ExternalEmbedder {
    http: reqwest::Client,
    endpoint: String,
    api_key: Option<String>,
    model: String,
    dims: u32,
    total_tokens: AtomicU64,
}

impl ExternalEmbedder {
    /// Without `dims`, sends one word to the server to learn the length of its vectors.
    pub async fn connect(
        base_url: &str,
        api_key: Option<String>,
        model: &str,
        dims: Option<u32>,
    ) -> Result<Self> {
        let root = api_root(base_url)
            .map_err(|message| Error::config("providers.external_embedding.base_url", message))?;
        if dims == Some(0) {
            return Err(Error::config(
                "providers.external_embedding.dimensions",
                "must be greater than 0",
            ));
        }
        if api_key.is_some() {
            warn_if_key_is_readable(&root);
        }
        let mut embedder = Self {
            http: retry::build_http_client(EXTERNAL_PROVIDER, &root)?,
            endpoint: format!("{root}/embeddings"),
            api_key,
            model: model.trim().to_owned(),
            dims: dims.unwrap_or(0),
            total_tokens: AtomicU64::new(0),
        };
        if dims.is_none() {
            let probe = embedder.request(&["test".to_owned()], None).await?;
            let length = probe.first().map_or(0, Vec::len);
            if length == 0 {
                return Err(hiddengems_core::error::ProviderError::new(
                    EXTERNAL_PROVIDER,
                    "probe returned an empty embedding vector",
                )
                .into());
            }
            embedder.dims = length as u32;
        }
        Ok(embedder)
    }

    /// Tokens the server reported; 0 for one that reports none.
    pub fn total_tokens(&self) -> u64 {
        self.total_tokens.load(Ordering::Relaxed)
    }

    async fn request(&self, texts: &[String], dims: Option<u32>) -> Result<Vec<Vec<f32>>> {
        let mut request = self
            .http
            .post(&self.endpoint)
            .json(&serde_json::json!({ "model": self.model, "input": texts }));
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let (mut rows, tokens) =
            openai::read_vectors(request, EXTERNAL_PROVIDER, texts.len(), dims).await?;
        self.total_tokens.fetch_add(tokens, Ordering::Relaxed);
        rows.iter_mut().for_each(|row| vectors::l2_normalize(row));
        Ok(rows)
    }
}

#[async_trait]
impl EmbeddingProvider for ExternalEmbedder {
    fn id(&self) -> EmbeddingModelId {
        format!("{EXTERNAL_PROVIDER}/{}@{}+norm", self.model, self.dims)
    }

    fn dimensions(&self) -> u32 {
        self.dims
    }

    fn max_batch(&self) -> usize {
        MAX_BATCH
    }

    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        let mut vectors = Vec::with_capacity(inputs.len());
        for batch in inputs.chunks(MAX_BATCH) {
            vectors.extend(self.request(&texts_of(batch)?, Some(self.dims)).await?);
        }
        Ok(vectors)
    }
}
