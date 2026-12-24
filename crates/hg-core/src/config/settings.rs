//! The configuration shape: structs, defaults and structural validation
//! (`hg-core/src/config`, part of the IDX-2 split of the former `config.rs`).
//!
//! No IO and no environment access here — [`super::layers`] feeds the layers in.
//! The provider-chain section (`ChainConfig`, backoff/breaker/`local_llama`
//! parameters) lives in [`super::chain`] and is re-exported from here.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::audio::AudioConfig;
use super::chain::{ChainConfig, LocalLlamaConfig};
use super::external::{ExternalAnswersConfig, ExternalEmbeddingConfig, ExternalSpeechConfig};
use super::map::MapConfig;
use super::serve::ServeConfig;
use super::{
    DB_FILENAME, DEFAULT_CHUNK_OVERLAP, DEFAULT_DIMENSIONS, DEFAULT_EMBEDDING_PROVIDER,
    DEFAULT_GENERATION_PROVIDER, DEFAULT_MAX_TOKENS_PER_CHUNK, DEFAULT_MIN_SIMILARITY,
    DEFAULT_TOP_K,
};
use crate::error::{Error, Result};

/// Everything hiddengems reads from configuration.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Directory holding `hiddengems.db` and, unless overridden, `models/`.
    pub data_dir: PathBuf,
    /// SQLite index file override; `None` means `<data_dir>/hiddengems.db` ([`Config::db_path`]).
    #[serde(rename = "db_path")]
    pub db_path_override: Option<PathBuf>,
    /// Models directory override; `None` means `<data_dir>/models` ([`Config::models_dir`]).
    #[serde(rename = "models_dir")]
    pub models_dir_override: Option<PathBuf>,
    /// Dimensions of the index's embedding space (EmbeddingGemma: 768).
    pub dimensions: u32,
    /// Embedding provider used for indexing and queries.
    pub embedding_provider: String,
    /// Generation provider used by `hgem ask`.
    pub generation_provider: String,
    /// Runtime selection from the highest layer naming a generator or chain.
    /// Credentials alone never authorize fallback to another provider.
    #[serde(skip)]
    pub use_generation_chain: bool,
    /// Pin the provider chain to local providers: nothing leaves the machine.
    pub offline: bool,
    pub retrieval: RetrievalConfig,
    pub chunking: ChunkingConfig,
    pub providers: ProvidersConfig,
    /// Pauses in bulk embedding, used by the pipeline (IDX-7).
    pub indexing: IndexingConfig,
    /// Audio track: capture device preference, VAD segmenter, ASR selection (track 22).
    pub audio: AudioConfig,
    /// Document-map projection, clustering and edge thresholds (IDX-16, feature `docmap`).
    pub map: MapConfig,
    /// The `hgem serve` gRPC surface (IDX-19, feature `serve`): bind address, port and
    /// the optional Unix domain socket path.
    pub serve: ServeConfig,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RetrievalConfig {
    /// Results returned per search.
    pub top_k: u32,
    /// Cosine similarity floor. 0.0 leaves it to `top_k`: a poor match is better than nothing.
    pub min_similarity: f32,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChunkingConfig {
    /// `maxTokensPerChunk` (agent_metadata.documents).
    pub max_tokens_per_chunk: usize,
    /// `chunkOverlap` (agent_metadata.documents).
    pub chunk_overlap: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProvidersConfig {
    pub chain: ChainConfig,
    /// The local GGUF generation runtime (IDX-14).
    pub local_llama: LocalLlamaConfig,
    pub external_embedding: ExternalEmbeddingConfig,
    pub external_answers: ExternalAnswersConfig,
    pub external_speech: ExternalSpeechConfig,
}

/// Bulk-embedding throttle (IDX-7): after N consecutive batches the pipeline pauses, so that
/// a large folder does not heat up the computer. Tests inject a no-op policy instead of
/// relying on these numbers.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct IndexingConfig {
    /// Completed embedding batches before a cooldown pause kicks in.
    pub batches_before_cooldown: u32,
    /// Length of the cooling pause.
    pub cooldown_ms: u64,
    /// Requested per-image vision-token budget for image embedding (IDX-9): more tokens show
    /// the model more detail and take longer. The pipeline clamps it to the configured
    /// provider's encoder capacity. Unused while no vision-capable provider is configured.
    pub vision_tokens_per_image: u32,
    /// DPI the visual-PDF render path draws text-less pages at (IDX-11), bounded to
    /// keep one rendered page comfortably under a few thousand pixels per side.
    pub pdf_render_dpi: u32,
    /// The tesseract language model the OCR fallback loads (IDX-11); passed as
    /// `tesseract ... -l <ocr_language>`.
    pub ocr_language: String,
}

/// 4 batches, then a 2.5 s pause.
pub const DEFAULT_BATCHES_BEFORE_COOLDOWN: u32 = 4;
pub const DEFAULT_COOLDOWN_MS: u64 = 2_500;
/// The largest vision budget the model card lists (768/512/256/128): full detail unless
/// the encoder takes less.
pub const DEFAULT_VISION_TOKENS_PER_IMAGE: u32 = 768;
/// Visual-PDF render resolution (IDX-11): 150 DPI is twice the PDF point size — OCR-
/// readable text without bitmap-sized payloads. Bounded to 600 DPI (8.5" letter page
/// stays ~5100 px wide).
pub const DEFAULT_PDF_RENDER_DPI: u32 = 150;
/// The visual-PDF OCR fallback's default language model (IDX-11): tesseract's own
/// default `eng`.
pub const DEFAULT_OCR_LANGUAGE: &str = "eng";
/// The render DPI cap (`indexing.pdf_render_dpi`), keeping a page render bounded.
pub const MAX_PDF_RENDER_DPI: u32 = 600;

impl Default for IndexingConfig {
    fn default() -> Self {
        Self {
            batches_before_cooldown: DEFAULT_BATCHES_BEFORE_COOLDOWN,
            cooldown_ms: DEFAULT_COOLDOWN_MS,
            vision_tokens_per_image: DEFAULT_VISION_TOKENS_PER_IMAGE,
            pdf_render_dpi: DEFAULT_PDF_RENDER_DPI,
            ocr_language: DEFAULT_OCR_LANGUAGE.to_owned(),
        }
    }
}

impl Default for RetrievalConfig {
    fn default() -> Self {
        Self {
            top_k: DEFAULT_TOP_K,
            min_similarity: DEFAULT_MIN_SIMILARITY,
        }
    }
}

impl Default for ChunkingConfig {
    fn default() -> Self {
        Self {
            max_tokens_per_chunk: DEFAULT_MAX_TOKENS_PER_CHUNK,
            chunk_overlap: DEFAULT_CHUNK_OVERLAP,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            data_dir: super::layers::default_data_dir(),
            db_path_override: None,
            models_dir_override: None,
            dimensions: DEFAULT_DIMENSIONS,
            embedding_provider: DEFAULT_EMBEDDING_PROVIDER.to_owned(),
            generation_provider: DEFAULT_GENERATION_PROVIDER.to_owned(),
            use_generation_chain: false,
            offline: false,
            retrieval: RetrievalConfig::default(),
            chunking: ChunkingConfig::default(),
            providers: ProvidersConfig::default(),
            indexing: IndexingConfig::default(),
            audio: AudioConfig::default(),
            map: MapConfig::default(),
            serve: ServeConfig::default(),
        }
    }
}

impl Config {
    /// Only an explicit chain may fail over beyond the selected generator.
    pub fn generation_order(&self) -> &[String] {
        if self.use_generation_chain {
            &self.providers.chain.generation
        } else {
            std::slice::from_ref(&self.generation_provider)
        }
    }

    /// Models directory: the override if one is configured, else `<data_dir>/models`.
    pub fn models_dir(&self) -> PathBuf {
        self.models_dir_override
            .clone()
            .unwrap_or_else(|| self.data_dir.join("models"))
    }

    /// The SQLite index: `db_path` if configured, else `<data_dir>/hiddengems.db`.
    pub fn db_path(&self) -> PathBuf {
        self.db_path_override
            .clone()
            .unwrap_or_else(|| self.data_dir.join(DB_FILENAME))
    }

    /// Structural sanity checks, independent of which layer supplied a value.
    pub fn validate(&self) -> Result<()> {
        let check = |key: &str, ok: bool, message: &str| {
            if ok {
                Ok(())
            } else {
                Err(Error::config(key, message))
            }
        };
        check(
            "data_dir",
            !is_blank_path(&self.data_dir),
            "must not be empty",
        )?;
        if let Some(path) = &self.db_path_override {
            check("db_path", !is_blank_path(path), "must not be empty")?;
        }
        if let Some(dir) = &self.models_dir_override {
            check("models_dir", !is_blank_path(dir), "must not be empty")?;
        }
        check(
            "retrieval.top_k",
            self.retrieval.top_k > 0,
            "must be greater than 0",
        )?;
        check(
            "retrieval.min_similarity",
            (-1.0..=1.0).contains(&self.retrieval.min_similarity),
            "must be between -1.0 and 1.0",
        )?;
        check(
            "chunking.max_tokens_per_chunk",
            self.chunking.max_tokens_per_chunk > 0
                && u32::try_from(self.chunking.max_tokens_per_chunk).is_ok(),
            "must be between 1 and u32::MAX",
        )?;
        check(
            "chunking.chunk_overlap",
            self.chunking.chunk_overlap < self.chunking.max_tokens_per_chunk,
            "must be smaller than chunking.max_tokens_per_chunk",
        )?;
        check("dimensions", self.dimensions > 0, "must be greater than 0")?;
        check(
            "embedding_provider",
            !self.embedding_provider.trim().is_empty(),
            "must name a provider",
        )?;
        super::chain::check_generation_provider(&self.generation_provider)?;
        self.providers.validate()?;
        check(
            "indexing.batches_before_cooldown",
            self.indexing.batches_before_cooldown > 0,
            "must be at least 1",
        )?;
        check(
            "indexing.cooldown_ms",
            self.indexing.cooldown_ms > 0,
            "must be greater than 0",
        )?;
        check(
            "indexing.vision_tokens_per_image",
            self.indexing.vision_tokens_per_image > 0,
            "must be greater than 0",
        )?;
        check(
            "indexing.pdf_render_dpi",
            self.indexing.pdf_render_dpi > 0 && self.indexing.pdf_render_dpi <= MAX_PDF_RENDER_DPI,
            "must be between 1 and 600",
        )?;
        check(
            "indexing.ocr_language",
            !self.indexing.ocr_language.trim().is_empty(),
            "must name a tesseract language model",
        )?;
        self.map.validate()?;
        self.serve.validate()?;
        self.audio.validate()
    }
}

pub(super) fn is_blank_path(path: &std::path::Path) -> bool {
    path.as_os_str().is_empty() || path.to_str().is_some_and(|s| s.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_those_of_the_roadmap() {
        let config = Config::default();
        assert_eq!(config.retrieval.top_k, 5);
        assert_eq!(config.retrieval.min_similarity, 0.0);
        assert_eq!(config.chunking.max_tokens_per_chunk, 480);
        assert_eq!(config.chunking.chunk_overlap, 5);
        assert_eq!(config.dimensions, 768);
        assert_eq!(config.embedding_provider, "local-onnx");
        assert_eq!(config.generation_provider, "local-llama");
        assert!(!config.offline);
        assert_eq!(config.models_dir(), config.data_dir.join("models"));

        let chain = &config.providers.chain;
        assert_eq!(
            chain.embedding,
            ["local-onnx", "ollama", "openai", "gemini"]
        );
        assert_eq!(chain.generation, ["local-llama", "openai", "gemini"]);

        let llama = &config.providers.local_llama;
        assert_eq!(llama.tier, "auto");
        assert_eq!(llama.context_tokens, 4096);

        // IDX-9: the largest vision budget the model card lists.
        assert_eq!(config.indexing.vision_tokens_per_image, 768);
        // IDX-11: the render resolution and the OCR fallback language.
        assert_eq!(config.indexing.pdf_render_dpi, 150);
        assert_eq!(config.indexing.ocr_language, "eng");
        // IDX-16: the document-map thresholds and cluster bounds.
        assert_eq!(config.map.edge_min_similarity, 0.5);
        assert_eq!(config.map.k_min, 2);
        assert_eq!(config.map.k_max, 8);

        // Track 22: the segmenter timings (AUD-0).
        assert_eq!(config.audio.vad.prefill_ms, 200);
        assert_eq!(config.audio.vad.silence_close_ms, 800);

        config.validate().unwrap();
        assert!(
            config.data_dir.is_absolute(),
            "{}",
            config.data_dir.display()
        );
    }

    #[test]
    fn defaults_deserialize_from_an_empty_table() {
        // The serde defaults are what make file layering work: a missing key must keep
        // the lower layer's value rather than reset it.
        let from_empty: Config = toml::from_str("").unwrap();
        assert_eq!(from_empty, Config::default());
    }

    #[test]
    fn validation_names_the_offending_key() {
        let mut config = Config::default();
        config.chunking.chunk_overlap = 480;
        let err = config.validate().unwrap_err();
        assert!(
            matches!(err, Error::Config { ref key, .. } if key == "chunking.chunk_overlap"),
            "{err:?}"
        );

        let mut config = Config::default();
        config.providers.chain.embedding.clear();
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config { ref key, .. } if key == "providers.chain.embedding"
        ));

        // The helper rejects non-positive budgets too ("vision_tokens_per_image must
        // be positive", 04).
        let mut config = Config::default();
        config.indexing.vision_tokens_per_image = 0;
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config { ref key, .. } if key == "indexing.vision_tokens_per_image"
        ));

        // IDX-11 keys: the render DPI is bounded, the OCR language non-empty.
        let mut config = Config::default();
        config.indexing.pdf_render_dpi = 0;
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config { ref key, .. } if key == "indexing.pdf_render_dpi"
        ));
        let mut config = Config::default();
        config.indexing.pdf_render_dpi = super::MAX_PDF_RENDER_DPI + 1;
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config { ref key, .. } if key == "indexing.pdf_render_dpi"
        ));
        let mut config = Config::default();
        config.indexing.ocr_language = "  ".into();
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config { ref key, .. } if key == "indexing.ocr_language"
        ));
    }
}
