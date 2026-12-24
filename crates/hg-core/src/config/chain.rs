//! The provider-chain configuration section (`[providers]`, split out of `settings`
//! to keep both under the 400-line budget): ordered failover lists per kind plus the
//! backoff and circuit-breaker parameters, and the local GGUF generation settings
//! (`[providers.local_llama]`, IDX-14). Numbers are consumed by
//! `hg-providers/src/chain` and `hg-providers/src/gen`; nothing may hard-code them.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::retired;
use super::settings::ProvidersConfig;
use super::{
    DEFAULT_BACKOFF_BASE_MS, DEFAULT_BACKOFF_CAP_MS, DEFAULT_BACKOFF_MAX_ATTEMPTS,
    DEFAULT_BACKOFF_MULTIPLIER, DEFAULT_BREAKER_COOLDOWN_MS, DEFAULT_BREAKER_FAILURE_THRESHOLD,
    DEFAULT_EMBEDDING_CHAIN, DEFAULT_GENERATION_CHAIN,
};

/// Provider chain semantics (`hg-providers/src/chain.rs`): an ordered list per kind,
/// with the backoff and circuit-breaker parameters that govern failover.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChainConfig {
    /// Embedding failover order, constrained by invariant 1 (identical dimensions).
    pub embedding: Vec<String>,
    /// Generation failover order (unconstrained).
    pub generation: Vec<String>,
    pub backoff: BackoffConfig,
    pub circuit_breaker: CircuitBreakerConfig,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackoffConfig {
    /// Delay before the first retry.
    pub base_ms: u64,
    /// Growth per attempt.
    pub multiplier: f64,
    /// Upper bound on the delay between attempts.
    pub cap_ms: u64,
    /// Attempts on one provider per call. Using them all up counts as one failed call.
    pub max_attempts: u32,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CircuitBreakerConfig {
    /// Consecutive failed calls that open the breaker.
    pub failure_threshold: u32,
    /// Time spent open before a half-open probe is allowed.
    pub cooldown_ms: u64,
}

/// Local GGUF generation settings (`[providers.local_llama]`, IDX-14). Model tiers and
/// the RAM-preflight ladder follow the roadmap's model catalog: `12b` (default when RAM
/// allows), `4b` (laptop), `1b` (smoke test / low RAM).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LocalLlamaConfig {
    /// `auto` picks the largest tier whose GGUF is present in the models dir (RAM
    /// preflight may step down further); or pin one of `12b` / `4b` / `1b`.
    pub tier: String,
    /// Explicit GGUF path override; wins over `tier` resolution.
    pub model_path: Option<PathBuf>,
    /// Context window for the decoded prompt (tokens).
    pub context_tokens: u32,
    /// GPU layers to offload (`-1` = all; ignored on CPU-only builds).
    pub n_gpu_layers: i32,
}

/// `auto` tier resolution (model catalog, roadmap §2 "Local Generation LLMs").
pub const DEFAULT_LLM_TIER: &str = "auto";
/// Context window default for `hgem ask`-style grounded prompts.
pub const DEFAULT_LLM_CONTEXT_TOKENS: u32 = 4096;
/// Offload everything possible; CPU-only builds ignore it.
pub const DEFAULT_LLM_N_GPU_LAYERS: i32 = -1;

impl Default for BackoffConfig {
    fn default() -> Self {
        Self {
            base_ms: DEFAULT_BACKOFF_BASE_MS,
            multiplier: DEFAULT_BACKOFF_MULTIPLIER,
            cap_ms: DEFAULT_BACKOFF_CAP_MS,
            max_attempts: DEFAULT_BACKOFF_MAX_ATTEMPTS,
        }
    }
}

impl Default for CircuitBreakerConfig {
    fn default() -> Self {
        Self {
            failure_threshold: DEFAULT_BREAKER_FAILURE_THRESHOLD,
            cooldown_ms: DEFAULT_BREAKER_COOLDOWN_MS,
        }
    }
}

impl Default for ChainConfig {
    fn default() -> Self {
        Self {
            embedding: DEFAULT_EMBEDDING_CHAIN
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            generation: DEFAULT_GENERATION_CHAIN
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            backoff: BackoffConfig::default(),
            circuit_breaker: CircuitBreakerConfig::default(),
        }
    }
}

impl Default for LocalLlamaConfig {
    fn default() -> Self {
        Self {
            tier: DEFAULT_LLM_TIER.to_owned(),
            model_path: None,
            context_tokens: DEFAULT_LLM_CONTEXT_TOKENS,
            n_gpu_layers: DEFAULT_LLM_N_GPU_LAYERS,
        }
    }
}

impl LocalLlamaConfig {
    /// The tier names the model catalog pins, smallest last.
    pub fn is_valid_tier(tier: &str) -> bool {
        matches!(tier, "auto" | "12b" | "4b" | "1b")
    }
}

pub(super) fn check_generation_provider(name: &str) -> Result<(), crate::error::Error> {
    let key = "generation_provider";
    if name.trim().is_empty() {
        return Err(crate::error::Error::config(key, "must name a provider"));
    }
    retired::check_provider(key, name)
}

impl ProvidersConfig {
    /// Structural sanity checks for the `[providers]` section; `key` names the setting
    /// an error is reported against.
    pub(crate) fn validate(&self) -> Result<(), crate::error::Error> {
        let check = |key: &str, ok: bool, message: &str| {
            if ok {
                Ok(())
            } else {
                Err(crate::error::Error::config(key, message))
            }
        };
        let chain = &self.chain;
        check(
            "providers.chain.embedding",
            !chain.embedding.is_empty() && chain.embedding.iter().all(|p| !p.trim().is_empty()),
            "must list at least one non-empty provider",
        )?;
        check(
            "providers.chain.generation",
            !chain.generation.is_empty() && chain.generation.iter().all(|p| !p.trim().is_empty()),
            "must list at least one non-empty provider",
        )?;
        for name in &chain.generation {
            retired::check_provider("providers.chain.generation", name)?;
        }
        check(
            "providers.chain.backoff.base_ms",
            chain.backoff.base_ms > 0,
            "must be greater than 0",
        )?;
        check(
            "providers.chain.backoff.cap_ms",
            chain.backoff.cap_ms >= chain.backoff.base_ms,
            "must be at least providers.chain.backoff.base_ms",
        )?;
        check(
            "providers.chain.backoff.multiplier",
            chain.backoff.multiplier.is_finite() && chain.backoff.multiplier >= 1.0,
            "must be a finite number at least 1.0",
        )?;
        check(
            "providers.chain.backoff.max_attempts",
            chain.backoff.max_attempts > 0,
            "must be at least 1",
        )?;
        check(
            "providers.chain.circuit_breaker.failure_threshold",
            chain.circuit_breaker.failure_threshold > 0,
            "must be at least 1",
        )?;
        check(
            "providers.chain.circuit_breaker.cooldown_ms",
            chain.circuit_breaker.cooldown_ms > 0,
            "must be greater than 0",
        )?;
        check(
            "providers.local_llama.tier",
            LocalLlamaConfig::is_valid_tier(&self.local_llama.tier),
            "must be one of: auto, 12b, 4b, 1b",
        )?;
        check(
            "providers.local_llama.context_tokens",
            self.local_llama.context_tokens > 0,
            "must be greater than 0",
        )?;
        check(
            "providers.local_llama.model_path",
            !self
                .local_llama
                .model_path
                .as_deref()
                .is_some_and(super::settings::is_blank_path),
            "must not be empty",
        )?;
        self.external_embedding.validate()?;
        self.external_answers.validate()?;
        self.external_speech.validate()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_defaults_match_the_roadmap_semantics() {
        let chain = ChainConfig::default();
        assert_eq!(
            chain.embedding,
            ["local-onnx", "ollama", "openai", "gemini"]
        );
        assert_eq!(chain.generation, ["local-llama", "openai", "gemini"]);
        assert_eq!(chain.backoff.base_ms, 500);
        assert_eq!(chain.backoff.multiplier, 2.0);
        assert_eq!(chain.backoff.cap_ms, 30_000);
        assert_eq!(chain.backoff.max_attempts, 5);
        assert_eq!(chain.circuit_breaker.failure_threshold, 3);
        assert_eq!(chain.circuit_breaker.cooldown_ms, 60_000);

        let llama = LocalLlamaConfig::default();
        assert_eq!(llama.tier, "auto");
        assert_eq!(llama.context_tokens, 4096);
        assert_eq!(llama.n_gpu_layers, -1);
        assert!(llama.model_path.is_none());
    }

    #[test]
    fn validate_names_the_offending_providers_key() {
        let mut config = ProvidersConfig::default();
        config.chain.embedding.clear();
        assert!(matches!(
            config.validate().unwrap_err(),
            crate::error::Error::Config { ref key, .. } if key == "providers.chain.embedding"
        ));

        let mut config = ProvidersConfig::default();
        config.local_llama.tier = "99b".into();
        assert!(matches!(
            config.validate().unwrap_err(),
            crate::error::Error::Config { ref key, .. } if key == "providers.local_llama.tier"
        ));

        let mut config = ProvidersConfig::default();
        config.local_llama.context_tokens = 0;
        assert!(matches!(
            config.validate().unwrap_err(),
            crate::error::Error::Config { ref key, .. } if key == "providers.local_llama.context_tokens"
        ));
        config.local_llama.context_tokens = 4096;
        config.validate().unwrap();
    }

    #[test]
    fn validate_checks_the_local_llama_path() {
        let mut config = ProvidersConfig::default();
        config.local_llama.model_path = Some("   ".into());
        assert!(matches!(
            config.validate().unwrap_err(),
            crate::error::Error::Config { ref key, .. } if key == "providers.local_llama.model_path"
        ));
    }
}
