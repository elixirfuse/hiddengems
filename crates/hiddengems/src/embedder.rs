//! The search model (IDX-8): resolves `config.embedding_provider` to a concrete provider,
//! honoring `config.offline` (invariant 9: local-first, nothing leaves the machine unless
//! configured).
//!
//! When the local ONNX model is absent, the error names the fix (`hgem models download`)
//! instead of panicking.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hiddengems_core::config::{Config, EXTERNAL_PROVIDER};
use hiddengems_core::contract::EmbeddingProvider;
use hiddengems_core::error::{Error, ProviderError, Result};
use hiddengems_core::models::{self, LOCAL_MODEL_NAME};
use hiddengems_core::store::Store;
use hiddengems_providers::MockEmbedder;
use hiddengems_providers::ProviderChain;
use hiddengems_providers::chain::ledger::UsageLedger;
use hiddengems_providers::embed::local_onnx::DEFAULT_MAX_BATCH;
use hiddengems_providers::embed::{
    ExternalEmbedder, GeminiEmbedder, LocalOnnxProvider, OllamaEmbedder, OpenAiEmbedder,
};

use crate::options::{ENV_MODEL_DIR, EngineOptions};
use crate::servers::{self, Server};
use crate::{blocking, keys, vision};

mod core_ml;
pub use core_ml::supported as core_ml_supported;
pub(crate) use core_ml::{prepare as prepare_core_ml, prepared as core_ml_prepared};

/// The concrete embedder, so usage counters stay reachable for the
/// `kv` cost ledger (`stats` reads them back).
pub enum Embedder {
    Mock(Arc<MockEmbedder>),
    /// The local model on whichever runtime this build and computer offer.
    LocalOnnx(Arc<dyn EmbeddingProvider>),
    OpenAi(Arc<OpenAiEmbedder>),
    Gemini(Arc<GeminiEmbedder>),
    Ollama(Arc<OllamaEmbedder>),
    /// The user's own server.
    External(Arc<ExternalEmbedder>),
}

impl Embedder {
    /// The provider behind the choice, for the pipeline and query embedding. The bare
    /// provider is wrapped in a one-slot [`ProviderChain`]: the chain owns the single
    /// retry budget (backoff + breaker), so every call path — ingest, search, ask —
    /// gets the same retry semantics as generation failover and no provider retries
    /// internally (review finding 2).
    pub fn provider(&self, config: &Config) -> Arc<dyn EmbeddingProvider> {
        Arc::new(
            ProviderChain::new()
                .with_backoff(config.providers.chain.backoff.clone())
                .with_breaker_config(config.providers.chain.circuit_breaker.clone())
                .embedder(self.name(), self.concrete()),
        ) as Arc<dyn EmbeddingProvider>
    }

    /// The bare provider behind the choice (the usage counter reads the concrete type's
    /// counter; call paths go through [`Self::provider`] so the chain owns retries).
    fn concrete(&self) -> Arc<dyn EmbeddingProvider> {
        match self {
            Embedder::Mock(embedder) => Arc::clone(embedder) as Arc<dyn EmbeddingProvider>,
            Embedder::LocalOnnx(embedder) => Arc::clone(embedder),
            Embedder::OpenAi(embedder) => Arc::clone(embedder) as Arc<dyn EmbeddingProvider>,
            Embedder::Gemini(embedder) => Arc::clone(embedder) as Arc<dyn EmbeddingProvider>,
            Embedder::Ollama(embedder) => Arc::clone(embedder) as Arc<dyn EmbeddingProvider>,
            Embedder::External(embedder) => Arc::clone(embedder) as Arc<dyn EmbeddingProvider>,
        }
    }

    /// Tokens (or embedded inputs, for the endpoints that do not report usage) spent in
    /// this process, for the `kv` ledger.
    pub fn usage_tokens(&self) -> u64 {
        match self {
            Embedder::Mock(_) | Embedder::LocalOnnx(_) => 0,
            Embedder::OpenAi(embedder) => embedder.total_tokens(),
            Embedder::Gemini(embedder) => embedder.total_tokens(),
            Embedder::Ollama(embedder) => embedder.total_tokens(),
            Embedder::External(embedder) => embedder.total_tokens(),
        }
    }

    /// The provider name as config spells it (the ledger key's tail).
    pub fn name(&self) -> &'static str {
        match self {
            Embedder::Mock(_) => "mock",
            Embedder::LocalOnnx(_) => "local-onnx",
            Embedder::OpenAi(_) => "openai",
            Embedder::Gemini(_) => "gemini",
            Embedder::Ollama(_) => "ollama",
            Embedder::External(_) => EXTERNAL_PROVIDER,
        }
    }
}

/// Adds what `embedder` used since the last call to the cost ledger. `recorded` is how much of
/// it the ledger already holds.
///
/// Only warns on failure: the paid work is done and its result must still reach the user.
pub async fn record_usage(store: &Arc<Store>, embedder: &Embedder, recorded: &AtomicU64) {
    let total = embedder.usage_tokens();
    // Not `swap`: a slower call with an older total must not lower the mark.
    let tokens = total.saturating_sub(recorded.fetch_max(total, Ordering::Relaxed));
    if tokens == 0 {
        return;
    }
    let (store, name) = (Arc::clone(store), embedder.name());
    let result = blocking(move || UsageLedger::new(store).record_embed(name, tokens)).await;
    if let Err(error) = result {
        tracing::warn!("could not record embedding usage of `{name}`: {error}");
    }
}

/// Resolves the configured embedding provider. An external server is asked for the length of
/// its vectors, unless the configuration has it.
pub async fn build(config: &Config, options: &EngineOptions) -> Result<Embedder> {
    if config.embedding_provider.trim() == EXTERNAL_PROVIDER && !options.fake_search_model {
        return external(config, options).await;
    }
    // The others read a model file.
    let (config, options) = (config.clone(), options.clone());
    blocking(move || build_blocking(&config, &options)).await
}

async fn external(config: &Config, options: &EngineOptions) -> Result<Embedder> {
    if config.offline {
        return Err(Error::config(
            "embedding_provider",
            "--offline excludes HTTP providers including external servers",
        ));
    }
    let server = &config.providers.external_embedding;
    let Server { base_url, model } = servers::for_search(config)?;
    let key = servers::key_for(&base_url, &options.embedding_api_key).await;
    let embedder = ExternalEmbedder::connect(&base_url, key, &model, server.dimensions).await?;
    Ok(Embedder::External(Arc::new(embedder)))
}

fn build_blocking(config: &Config, options: &EngineOptions) -> Result<Embedder> {
    let offline = config.offline;
    if options.fake_search_model {
        return Ok(Embedder::Mock(Arc::new(MockEmbedder::new())));
    }

    let provider = config.embedding_provider.trim();
    match provider {
        "local-onnx" => local_onnx(config, options).map(Embedder::LocalOnnx),
        "openai" => cloud_gate(offline, "openai", || {
            let key = keys::openai(options)?;
            OpenAiEmbedder::text_embedding_3_small(key)
                .map(|embedder| Embedder::OpenAi(Arc::new(embedder)))
        }),
        "gemini" => cloud_gate(offline, "gemini", || {
            let key = keys::gemini(options)?;
            GeminiEmbedder::gemini_embedding_001(key)
                .map(|embedder| Embedder::Gemini(Arc::new(embedder)))
        }),
        "ollama" if offline => Err(Error::config(
            "embedding_provider",
            "--offline excludes HTTP providers including ollama",
        )),
        "ollama" => Ok(Embedder::Ollama(Arc::new(
            OllamaEmbedder::nomic_embed_text()?,
        ))),
        other => Err(Error::config(
            "embedding_provider",
            format!(
                "`{other}` has no provider in this build; known: local-onnx, openai, gemini, \
                 ollama, external (features gate the API ones)"
            ),
        )),
    }
}

/// Cloud providers refuse under `--offline`, then build through `make`.
fn cloud_gate(
    offline: bool,
    name: &str,
    make: impl FnOnce() -> Result<Embedder>,
) -> Result<Embedder> {
    if offline {
        return Err(Error::config(
            "embedding_provider",
            format!("{name} is a cloud provider; --offline pins local providers only"),
        ));
    }
    make()
}

/// The local ONNX provider, or a failure that tells the user how to get the model.
fn local_onnx(config: &Config, options: &EngineOptions) -> Result<Arc<dyn EmbeddingProvider>> {
    // An explicit folder wins (tests, pre-seeded machines); otherwise the models-dir
    // layout the model manager (IDX-17) produces.
    let managed = options.search_model_dir.is_none();
    let model_dir = options
        .search_model_dir
        .clone()
        .unwrap_or_else(|| config.models_dir().join(LOCAL_MODEL_NAME));
    let dylib = options.onnx_runtime.as_deref();
    if !model_dir.join("model.onnx").is_file() {
        return Err(Error::Provider(ProviderError::new(
            "local-onnx",
            format!(
                "no local embedding model at {} - run `hgem setup` to download \
                 {LOCAL_MODEL_NAME} (or point {ENV_MODEL_DIR} at a directory holding \
                 model.onnx + tokenizer.model)",
                model_dir.display()
            ),
        )));
    }
    // IDX-17 refcounting, check + reserve in one locked step (hardening fix found
    // during IDX-17 implementation): the reservation lands before the model is opened,
    // so an interleaved `hgem models gc` sees the refcount and leaves the directory
    // alone. Only the manager-managed layout registers.
    let newly_reserved = managed
        && models::reserve(&config.models_dir(), LOCAL_MODEL_NAME, "index").unwrap_or_else(
            |error| {
                // Best-effort: bookkeeping trouble must not fail an embedding run; the
                // model itself was verified above.
                tracing::warn!("could not register the model reference: {error}");
                false
            },
        );
    let vision = vision::encoder(config, dylib);
    if managed && let Some(provider) = core_ml::open(config, options, &model_dir, vision.clone()) {
        return Ok(provider);
    }
    match LocalOnnxProvider::open(&model_dir, dylib, DEFAULT_MAX_BATCH, vision) {
        Ok(provider) => Ok(Arc::new(provider)),
        // The load failed (corrupt files, bad dylib): undo our own reservation so `gc`
        // keeps the model reclaimable, but keep one an earlier run registered.
        Err(error) => {
            if newly_reserved
                && let Err(release_error) =
                    models::release(&config.models_dir(), LOCAL_MODEL_NAME, "index")
            {
                tracing::warn!("could not release the model reference: {release_error}");
            }
            Err(error)
        }
    }
}
