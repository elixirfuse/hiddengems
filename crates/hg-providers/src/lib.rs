//! `hiddengems-providers`: implementations of hg-core's `EmbeddingProvider` and
//! `GenerationProvider` traits.
//!
//! This crate implements core's traits and therefore depends on `hiddengems-core`,
//! never the other way around. Every provider is feature-gated; the default build is
//! empty (spec 20: "providers is optional — default = none built; CLI enables features").
//!
//! - `local-onnx` (IDX-4): `embed::LocalOnnxProvider`, the offline-first embedder.
//! - `api-openai` / `api-gemini` / `api-ollama` (IDX-5): the hosted embedders.
//! - `mock` (IDX-8): `MockEmbedder`, the deterministic offline embedder behind
//!   `HG_EMBED_DUMMY=1`.
//! - `api-openai` / `api-gemini` / `local-llama` (IDX-14): the generation providers in
//!   `gen` (`gen::OpenAiGenerator`, `gen::GeminiGenerator`, `gen::LocalLlamaProvider`).
//! - `chain` (IDX-14): `ProviderChain` with per-provider breakers, jittered backoff and
//!   the `kv` usage ledger; compiled whenever any API/mock/local-llama provider is.
//! - `keyring` (IDX-14): `secret`, API keys in the OS keyring.
//! - `local-llama` compiles llama.cpp through cmake: opt-in only, never a default.

pub mod embed;
#[cfg(feature = "mock")]
pub mod mock;

#[cfg(any(
    feature = "api-openai",
    feature = "api-gemini",
    feature = "api-ollama",
    feature = "local-llama",
    feature = "mock"
))]
pub mod chain;
// `gen` is a reserved keyword in edition 2024, so the module (directory `gen/`, per the
// roadmap layout) is declared with the raw identifier and re-exported under the legal
// name `generation` (both paths refer to the same module).
#[cfg(any(
    feature = "api-openai",
    feature = "api-gemini",
    feature = "local-llama"
))]
pub mod r#gen;
#[cfg(any(
    feature = "api-openai",
    feature = "api-gemini",
    feature = "local-llama"
))]
pub use r#gen as generation;
#[cfg(feature = "api-openai")]
pub mod model_list;
#[cfg(feature = "keyring")]
pub mod secret;

#[cfg(any(
    feature = "api-openai",
    feature = "api-gemini",
    feature = "api-ollama",
    feature = "local-llama",
    feature = "mock"
))]
pub use chain::ProviderChain;
#[cfg(feature = "mock")]
pub use mock::{MockEmbedder, MockGenerator};
