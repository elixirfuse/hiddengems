//! Generation providers (IDX-14): implementations of hg-core's
//! [`hiddengems_core::contract::GenerationProvider`] that stream tokens through the
//! [`hiddengems_core::contract::OnDelta`] callback.
//!
//! One file per backend, mirroring the embed module layout:
//! - `openai` (feature `api-openai`): `/v1/chat/completions` SSE. Also for a server
//!   of the user's own.
//! - `gemini` (feature `api-gemini`): `streamGenerateContent?alt=sse` with the optional
//!   `google_search` grounding tool.
//! - `local_llama` (feature `local-llama`): in-process GGUF Gemma through
//!   `llama-cpp-2`, with the RAM preflight in [`preflight`].
//!
//! The in-process runtime is strictly behind `local-llama`: that feature compiles llama.cpp through cmake and is never enabled by default builds.

#[cfg(any(
    feature = "api-openai",
    feature = "api-gemini",
    feature = "local-llama"
))]
mod finish;
#[cfg(any(feature = "api-openai", feature = "local-llama"))]
mod markers;
pub mod preflight;
#[cfg(any(feature = "api-openai", feature = "api-gemini"))]
pub mod sse;

#[cfg(feature = "api-gemini")]
pub mod gemini;
#[cfg(feature = "local-llama")]
pub mod gemma_prompt;
#[cfg(feature = "local-llama")]
pub mod llama_prompt;
#[cfg(feature = "local-llama")]
pub mod local_llama;
#[cfg(feature = "api-openai")]
pub mod openai;

#[cfg(feature = "api-gemini")]
pub use gemini::GeminiGenerator;
#[cfg(feature = "local-llama")]
pub use local_llama::LocalLlamaProvider;
#[cfg(feature = "api-openai")]
pub use openai::OpenAiGenerator;
