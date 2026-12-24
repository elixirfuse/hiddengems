//! Embedding providers. One file per provider keeps each under the 400-line budget.
//!
//! API providers (IDX-5) ignore task hints entirely (invariant 3): the hosted embedding
//! spaces are task-less, so hint mapping is a local-provider concern only.

#[cfg(feature = "api-openai")]
pub mod external;
#[cfg(feature = "api-gemini")]
pub mod gemini;
#[cfg(all(feature = "local-coreml", target_os = "macos", target_arch = "aarch64"))]
pub mod local_coreml;
#[cfg(feature = "local-onnx")]
pub mod local_onnx;
#[cfg(feature = "local-onnx")]
pub mod local_vision;
#[cfg(feature = "api-ollama")]
pub mod ollama;
#[cfg(feature = "api-openai")]
pub mod openai;
#[cfg(any(feature = "api-openai", feature = "api-gemini", feature = "api-ollama"))]
pub mod retry;
#[cfg(any(
    feature = "api-openai",
    feature = "api-gemini",
    feature = "api-ollama",
    feature = "local-onnx"
))]
pub(crate) mod vectors;

#[cfg(feature = "api-openai")]
pub use external::ExternalEmbedder;
#[cfg(feature = "api-gemini")]
pub use gemini::GeminiEmbedder;
#[cfg(all(feature = "local-coreml", target_os = "macos", target_arch = "aarch64"))]
pub use local_coreml::LocalCoreMlProvider;
#[cfg(feature = "local-onnx")]
pub use local_onnx::LocalOnnxProvider;
#[cfg(feature = "local-onnx")]
pub use local_vision::VisionEncoder;
#[cfg(feature = "api-ollama")]
pub use ollama::OllamaEmbedder;
#[cfg(feature = "api-openai")]
pub use openai::OpenAiEmbedder;

/// API embedders are text-only; anything else is a caller bug, not a silent skip.
#[cfg(any(feature = "api-openai", feature = "api-gemini", feature = "api-ollama"))]
pub(crate) fn texts_of(
    inputs: &[hiddengems_core::contract::EmbedInput],
) -> hiddengems_core::error::Result<Vec<String>> {
    inputs
        .iter()
        .map(|input| {
            input.text.clone().ok_or_else(|| {
                hiddengems_core::error::Error::Provider(hiddengems_core::error::ProviderError::new(
                    "api",
                    "multimodal input sent to a text-only API embedder",
                ))
            })
        })
        .collect()
}
