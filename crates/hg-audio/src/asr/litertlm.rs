//! A place for a transcriber on LiteRT-LM (AUD-11). It does not exist yet: whisper.cpp and
//! Parakeet run on every system we build for, and LiteRT-LM would add a second native library
//! to ship. The place is reserved so that the settings can name it, and every call fails with
//! an explanation.

use async_trait::async_trait;

use crate::asr::{AsrProvider, TranscriptSegment};
use crate::error::{AsrError, Result};

/// The placeholder. Making one is cheap and always works; every transcription returns
/// [`AsrError::Runtime`] naming the AUD-11 task.
pub struct LitertlmAsr;

impl LitertlmAsr {
    /// The provider identity the session layer sees.
    pub const ID: &'static str = "litertlm/cohere-transcribe-2.0 (stub)";
}

#[async_trait]
impl AsrProvider for LitertlmAsr {
    fn id(&self) -> String {
        Self::ID.to_owned()
    }

    async fn transcribe(
        &self,
        _pcm: &[f32],
        _sample_rate: u32,
        _lang_hint: Option<&str>,
    ) -> Result<Vec<TranscriptSegment>> {
        Err(AsrError::Runtime(
            "litertlm ASR lands with AUD-11 (P6): bindgen the LiteRT-LM C API behind the \
             asr-litertlm feature"
                .into(),
        )
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_stub_fails_explicitly_naming_the_landing_task() {
        let provider = LitertlmAsr;
        assert_eq!(provider.id(), "litertlm/cohere-transcribe-2.0 (stub)");
        let err = provider
            .transcribe(&[0.0; 512], 16_000, None)
            .await
            .unwrap_err();
        let text = err.to_string();
        assert!(text.contains("AUD-11"), "{text}");
        assert!(text.contains("asr-litertlm"), "{text}");
    }
}
