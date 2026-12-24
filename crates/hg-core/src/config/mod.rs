//! Configuration with the precedence fixed by spec 20:
//! CLI flags > env (`HG_*`) > project `hiddengems.toml` > user `hiddengems.toml` > defaults.
//!
//! The provider-chain numbers are the roadmap's backoff / circuit-breaker semantics; nothing
//! else may hard-code the defaults.
//!
//! Split into submodules (IDX-2; provider-chain section split out with IDX-14):
//! [`settings`] holds the core shape (structs, defaults, validation), [`chain`] the
//! `[providers]` section (chain lists, backoff, breaker, `local_llama`), [`external`] the
//! user's own model servers, [`layers`] and [`overrides`] the precedence machinery (files,
//! `HG_*`, CLI flags), and [`file`] writes a settings file.

mod audio;
mod chain;
mod discovery;
mod external;
mod file;
mod layers;
mod map;
mod overrides;
mod retired;
mod serve;
mod settings;

pub use audio::{AsrConfig, AudioConfig, MAX_VAD_TIMING_MS, SPEAKERS, VadConfig};
pub use chain::{
    BackoffConfig, ChainConfig, CircuitBreakerConfig, DEFAULT_LLM_CONTEXT_TOKENS,
    DEFAULT_LLM_N_GPU_LAYERS, DEFAULT_LLM_TIER, LocalLlamaConfig,
};
pub use external::{
    EXTERNAL_PROVIDER, ExternalAnswersConfig, ExternalEmbeddingConfig, ExternalSpeechConfig,
    api_root, is_loopback, warn_if_key_is_readable,
};
pub use file::{
    ConfigValue, edit_file, edit_file_and_undo, env_override, project_override, set_in_file,
};
pub use layers::ConfigSources;
pub use map::{DEFAULT_EDGE_MIN_SIMILARITY, DEFAULT_K_MAX, DEFAULT_K_MIN, DEFAULT_SEED, MapConfig};
pub use overrides::Overrides;
pub use serve::{DEFAULT_PORT as DEFAULT_SERVE_PORT, ServeConfig};
pub use settings::{
    ChunkingConfig, Config, DEFAULT_BATCHES_BEFORE_COOLDOWN, DEFAULT_COOLDOWN_MS,
    DEFAULT_OCR_LANGUAGE, DEFAULT_PDF_RENDER_DPI, DEFAULT_VISION_TOKENS_PER_IMAGE, IndexingConfig,
    MAX_PDF_RENDER_DPI, ProvidersConfig, RetrievalConfig,
};

pub const CONFIG_FILENAME: &str = "hiddengems.toml";
/// Name of the SQLite index file inside `data_dir`.
pub const DB_FILENAME: &str = "hiddengems.db";

// `HG_*` environment variables.
pub const ENV_DATA_DIR: &str = "HG_DATA_DIR";
pub const ENV_DB_PATH: &str = "HG_DB_PATH";
pub const ENV_MODELS_DIR: &str = "HG_MODELS_DIR";
pub const ENV_DIMENSIONS: &str = "HG_DIMENSIONS";
pub const ENV_EMBEDDING_PROVIDER: &str = "HG_EMBEDDING_PROVIDER";
pub const ENV_EMBEDDING_URL: &str = "HG_EMBEDDING_URL";
pub const ENV_EMBEDDING_MODEL: &str = "HG_EMBEDDING_MODEL";
pub const ENV_ANSWER_URL: &str = "HG_ANSWER_URL";
pub const ENV_ANSWER_MODEL: &str = "HG_ANSWER_MODEL";
pub const ENV_GENERATION_PROVIDER: &str = "HG_GENERATION_PROVIDER";
pub const ENV_OFFLINE: &str = "HG_OFFLINE";
pub const ENV_TOP_K: &str = "HG_TOP_K";
pub const ENV_MIN_SIMILARITY: &str = "HG_MIN_SIMILARITY";
pub const ENV_CHUNK_TOKENS: &str = "HG_CHUNK_TOKENS";
pub const ENV_CHUNK_OVERLAP: &str = "HG_CHUNK_OVERLAP";
pub const ENV_TRUST_PROJECT_CONFIG: &str = "HG_TRUST_PROJECT_CONFIG";

/// Every `HG_*` variable, in the order [`Config::load_from`] applies them.
pub const ENV_KEYS: [&str; 16] = [
    ENV_DATA_DIR,
    ENV_DB_PATH,
    ENV_MODELS_DIR,
    ENV_DIMENSIONS,
    ENV_EMBEDDING_URL,
    ENV_EMBEDDING_MODEL,
    ENV_EMBEDDING_PROVIDER,
    ENV_ANSWER_URL,
    ENV_ANSWER_MODEL,
    ENV_GENERATION_PROVIDER,
    ENV_OFFLINE,
    ENV_TOP_K,
    ENV_MIN_SIMILARITY,
    ENV_CHUNK_TOKENS,
    ENV_CHUNK_OVERLAP,
    ENV_TRUST_PROJECT_CONFIG,
];

// Search and indexing.
pub const DEFAULT_TOP_K: u32 = 5;
pub const DEFAULT_MIN_SIMILARITY: f32 = 0.0;
pub const DEFAULT_MAX_TOKENS_PER_CHUNK: usize = 480;
pub const DEFAULT_CHUNK_OVERLAP: usize = 5;
pub const DEFAULT_DIMENSIONS: u32 = 768;
pub const DEFAULT_EMBEDDING_PROVIDER: &str = "local-onnx";
pub const DEFAULT_GENERATION_PROVIDER: &str = "local-llama";

// Provider-chain defaults (roadmap, "ProviderChain semantics").
pub const DEFAULT_EMBEDDING_CHAIN: [&str; 4] = ["local-onnx", "ollama", "openai", "gemini"];
pub const DEFAULT_GENERATION_CHAIN: [&str; 3] = ["local-llama", "openai", "gemini"];
pub const DEFAULT_BACKOFF_BASE_MS: u64 = 500;
pub const DEFAULT_BACKOFF_MULTIPLIER: f64 = 2.0;
pub const DEFAULT_BACKOFF_CAP_MS: u64 = 30_000;
pub const DEFAULT_BACKOFF_MAX_ATTEMPTS: u32 = 5;
pub const DEFAULT_BREAKER_FAILURE_THRESHOLD: u32 = 3;
pub const DEFAULT_BREAKER_COOLDOWN_MS: u64 = 60_000;

// Audio defaults (track 22, AUD-2/AUD-3): segmenter timings and ASR backend. The start
// threshold is Silero's default 0.5, with a lower one to close, so that a voice that
// drops a little does not end the segment.
pub const DEFAULT_VAD_START_THRESHOLD: f32 = 0.5;
pub const DEFAULT_VAD_END_THRESHOLD: f32 = 0.35;
pub const DEFAULT_VAD_PREFILL_MS: u64 = 200;
pub const DEFAULT_VAD_SILENCE_CLOSE_MS: u64 = 800;
pub const DEFAULT_VAD_MAX_SEGMENT_MS: u64 = 30_000;
pub const DEFAULT_ASR_PROVIDER: &str = "parakeet";
