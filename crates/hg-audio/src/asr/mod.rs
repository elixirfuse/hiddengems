//! The ASR seam (AUD-3): [`AsrProvider`] transcribes closed segments into
//! [`TranscriptSegment`]s and, when the backend can, grows partials while a segment is still
//! open. Implementations:
//!
//! * [`ScriptedAsr`] — the deterministic double the offline suite and A2's session
//!   tests drive;
//! * [`parakeet::ParakeetAsr`] (feature `asr-parakeet`) — Parakeet on ONNX Runtime, the
//!   default backend, and the only one with word times;
//! * [`whisper::WhisperAsr`] (feature `asr-whisper`) — local whisper.cpp via
//!   `whisper-rs`, for the languages Parakeet does not know;
//! * [`external::ExternalAsr`] (feature `asr-external`) — OpenAI-compatible
//!   `/v1/audio/transcriptions` client;
//! * [`litertlm::LitertlmAsr`] — a placeholder (AUD-11).
//!
//! All backends are injectable so the session layer (A2) can be tested with a
//! scripted provider — the same pattern as the embedder/generation contracts.

#[cfg(feature = "asr-external")]
pub mod external;
mod gone;
pub mod litertlm;
#[cfg(feature = "asr-parakeet")]
pub mod parakeet;
#[cfg(feature = "asr-whisper")]
pub mod whisper;

pub use gone::UntilGone;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::Result;

/// One word and when it was said, relative to the transcribed audio (milliseconds).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Word {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// One transcribed stretch with stream-relative timestamps (milliseconds).
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptSegment {
    /// Transcript text, with punctuation: it is read by people and by a language model.
    pub text: String,
    /// Segment-relative bounds in milliseconds.
    pub start_ms: u64,
    pub end_ms: u64,
    /// Backend confidence when the backend reports one; `None` otherwise (whisper
    /// and the OpenAI-compatible endpoint do not surface a normalized confidence).
    pub confidence: Option<f32>,
    /// The words of `text`. Empty when the backend does not say when each was spoken.
    pub words: Vec<Word>,
}

impl TranscriptSegment {
    /// `None` without words.
    pub fn from_words(words: Vec<Word>) -> Option<Self> {
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        Some(Self {
            text: texts.join(" "),
            start_ms: words.first()?.start_ms,
            end_ms: words.last()?.end_ms,
            confidence: None,
            words,
        })
    }
}

/// The bare language code of a hint: `en` for `en-US`. Whisper and the endpoints modeled on
/// it know no regions and reject them. Blank means "not set".
#[cfg(any(
    feature = "asr-external",
    feature = "asr-parakeet",
    feature = "asr-whisper",
    test
))]
fn language_code(hint: &str) -> Option<String> {
    let code = hint.trim().split(['-', '_']).next().unwrap_or_default();
    (!code.is_empty()).then(|| code.to_ascii_lowercase())
}

/// Transcribes segmented PCM. PCM in, segments out — 16 kHz mono (the pipeline
/// rate). Backends must not print to stdout (CLI stdout stays parseable); logs go
/// through `tracing`.
#[async_trait]
pub trait AsrProvider: Send + Sync {
    /// The provider identity (model + backend), recorded on transcripts.
    fn id(&self) -> String;

    /// Whether [`AsrProvider::transcribe_interim`] produces useful partials.
    fn supports_interim(&self) -> bool {
        false
    }

    /// Whether audio stays on this machine. Only local work counts toward the savings
    /// ledger, so a backend that uploads audio must override this.
    fn is_local(&self) -> bool {
        true
    }

    /// Final transcription of a closed segment.
    async fn transcribe(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        lang_hint: Option<&str>,
    ) -> Result<Vec<TranscriptSegment>>;

    /// Interim partial for a still-open segment: the best text so far, to be
    /// superseded by the final result. `Ok(None)` without interim support.
    async fn transcribe_interim(
        &self,
        _pcm: &[f32],
        _sample_rate: u32,
        _lang_hint: Option<&str>,
    ) -> Result<Option<String>> {
        Ok(None)
    }
}

/// The scripted test double: hands out pre-arranged finals and partials in order and
/// records the PCM sizes it was asked about, so tests assert ordering and framing.
#[derive(Default)]
pub struct ScriptedAsr {
    finals: std::sync::Mutex<std::collections::VecDeque<Vec<TranscriptSegment>>>,
    partials: std::sync::Mutex<std::collections::VecDeque<String>>,
    requests: std::sync::Mutex<Vec<usize>>,
}

impl ScriptedAsr {
    /// Finals are popped front-to-back per `transcribe` call (empty responses stay
    /// legal); after the queue drains, calls return an empty transcript list.
    pub fn with_finals(finals: Vec<Vec<TranscriptSegment>>) -> Self {
        Self {
            finals: std::sync::Mutex::new(finals.into()),
            partials: std::sync::Mutex::new(std::collections::VecDeque::new()),
            requests: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Partials popped front-to-back per `transcribe_interim` call.
    pub fn with_partials(partials: Vec<String>) -> Self {
        Self {
            finals: std::sync::Mutex::new(std::collections::VecDeque::new()),
            partials: std::sync::Mutex::new(partials.into()),
            requests: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// PCM sizes of every transcription request so far (framing assertions).
    pub fn requested_sizes(&self) -> Vec<usize> {
        self.requests
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl AsrProvider for ScriptedAsr {
    fn id(&self) -> String {
        "scripted/test-double".to_owned()
    }

    fn supports_interim(&self) -> bool {
        true
    }

    async fn transcribe(
        &self,
        pcm: &[f32],
        _sample_rate: u32,
        _lang_hint: Option<&str>,
    ) -> Result<Vec<TranscriptSegment>> {
        if let Ok(mut requests) = self.requests.lock() {
            requests.push(pcm.len());
        }
        let final_response = self
            .finals
            .lock()
            .ok()
            .and_then(|mut queue| queue.pop_front())
            .unwrap_or_default();
        Ok(final_response)
    }

    async fn transcribe_interim(
        &self,
        pcm: &[f32],
        _sample_rate: u32,
        _lang_hint: Option<&str>,
    ) -> Result<Option<String>> {
        if let Ok(mut requests) = self.requests.lock() {
            requests.push(pcm.len());
        }
        Ok(self
            .partials
            .lock()
            .ok()
            .and_then(|mut queue| queue.pop_front()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scripted_provider_returns_finals_in_order() {
        let provider = ScriptedAsr::with_finals(vec![
            vec![
                TranscriptSegment {
                    text: "first".into(),
                    start_ms: 0,
                    end_ms: 500,
                    confidence: None,
                    words: Vec::new(),
                },
                TranscriptSegment {
                    text: "segment".into(),
                    start_ms: 500,
                    end_ms: 900,
                    confidence: Some(0.9),
                    words: Vec::new(),
                },
            ],
            vec![TranscriptSegment {
                text: "second call".into(),
                start_ms: 0,
                end_ms: 300,
                confidence: None,
                words: Vec::new(),
            }],
        ]);
        let first = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(provider.transcribe(&[0.0; 1600], 16_000, Some("en")))
            .unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].text, "first");
        let second = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(provider.transcribe(&[0.0; 800], 16_000, None))
            .unwrap();
        assert_eq!(second[0].text, "second call");
        let third = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(provider.transcribe(&[0.0; 100], 16_000, None))
            .unwrap();
        assert!(third.is_empty(), "drained scripts return empty finals");
        assert_eq!(provider.requested_sizes(), vec![1600, 800, 100]);
    }

    #[test]
    fn interim_partials_grow_in_order_until_drained() {
        let provider = ScriptedAsr::with_partials(vec!["hel".into(), "hello".into()]);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let first = rt
            .block_on(provider.transcribe_interim(&[0.0; 512], 16_000, None))
            .unwrap();
        let second = rt
            .block_on(provider.transcribe_interim(&[0.0; 1024], 16_000, None))
            .unwrap();
        let third = rt
            .block_on(provider.transcribe_interim(&[0.0; 2048], 16_000, None))
            .unwrap();
        assert_eq!(first.as_deref(), Some("hel"));
        assert_eq!(second.as_deref(), Some("hello"));
        assert_eq!(third, None, "drained partials end interim mode");
        assert!(provider.supports_interim());
    }

    #[test]
    fn the_default_interim_hook_reports_none() {
        struct Minimal;

        #[async_trait]
        impl AsrProvider for Minimal {
            fn id(&self) -> String {
                "minimal".into()
            }

            async fn transcribe(
                &self,
                _pcm: &[f32],
                _sample_rate: u32,
                _lang_hint: Option<&str>,
            ) -> Result<Vec<TranscriptSegment>> {
                Ok(Vec::new())
            }
        }

        assert!(!Minimal.supports_interim());
        let none = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(Minimal.transcribe_interim(&[0.0; 512], 16_000, None))
            .unwrap();
        assert_eq!(none, None);
    }

    #[test]
    fn language_hints_lose_their_region() {
        for (hint, code) in [
            ("en-US", Some("en")),
            (" pt_BR ", Some("pt")),
            ("DE", Some("de")),
            ("auto", Some("auto")),
            ("  ", None),
        ] {
            assert_eq!(super::language_code(hint).as_deref(), code, "{hint:?}");
        }
    }
}
