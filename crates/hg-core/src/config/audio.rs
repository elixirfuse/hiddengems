//! The audio-track configuration section (`[audio]`, track 22): capture device
//! preference, the VAD segmenter thresholds and timings, and the ASR model selection.
//! Split out of [`super::settings`] like `[providers]` ([`super::chain`]) to keep both
//! files under the 400-line budget. Values are consumed by `hiddengems-audio`; nothing
//! there may hard-code them.
//!
//! The timings suit speech in meetings (AUD-2): 200 ms kept before an onset so that the first
//! sound is not cut, 800 ms of silence, longer than a pause for breath, closes a segment, and
//! 30 s is the most that whisper reads at once. They are only defaults: the live values
//! always come from the highest configuration layer.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

use super::{DEFAULT_ASR_PROVIDER, DEFAULT_VAD_END_THRESHOLD, DEFAULT_VAD_START_THRESHOLD};

/// Everything under `[audio]` in `hiddengems.toml`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    /// Preferred input device, matched as a case-insensitive substring of the device
    /// name; empty selects the OS default input device (AUD-1).
    pub device: String,
    /// VAD gating + segmenter (`[audio.vad]`).
    pub vad: VadConfig,
    /// ASR backend selection (`[audio.asr]`).
    pub asr: AsrConfig,
    /// What is worked out about who spoke, one of [`SPEAKERS`]. Empty means nobody was asked
    /// yet, and works like `meeting`: a fingerprint of a voice needs a yes.
    pub speakers: String,
}

/// The values of `audio.speakers`: tell voices apart within a meeting, also recognize them in
/// the next one by a stored fingerprint, or neither.
pub const SPEAKERS: [&str; 3] = ["meeting", "remember", "off"];

/// The VAD thresholds and segmenter timings (AUD-2).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VadConfig {
    /// Speech probability at or above which a segment opens (Silero default 0.5).
    pub start_threshold: f32,
    /// Probability below which audio counts as silence while a segment is open; kept
    /// strictly below `start_threshold` so hysteresis prevents chattering gates.
    pub end_threshold: f32,
    /// Audio kept before a detected onset, which the detector notices a little late.
    pub prefill_ms: u64,
    /// Continuous silence that closes an open segment.
    pub silence_close_ms: u64,
    /// Segment length that force-closes mid-speech; ASR joins the pieces again.
    pub max_segment_ms: u64,
}

/// The ASR backend selection (AUD-3). Credentials never live here (env/keyring only).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AsrConfig {
    /// Backend to build: `parakeet` (default; whisper.cpp where only that is installed, or
    /// for a language Parakeet does not know), `whisper` (local whisper.cpp), `external`
    /// (the OpenAI-compatible server in `[providers.external_speech]`) or `litertlm` (P6, AUD-11 stub today).
    pub provider: String,
    /// Model selector for the backend's models-dir discovery (whisper GGML tag such as
    /// `large-v3-turbo-q5_0`); empty means "use what discovery finds". `external` has its
    /// own model setting.
    pub model: String,
    /// Language hint passed to the backend (BCP-47); empty means auto-detect.
    pub language: String,
    /// Emit interim partials while a segment is still open (`enable_interim_results`,
    /// 08). Only backends reporting interim support honor it.
    pub interim: bool,
}

impl AudioConfig {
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
            "audio.vad.start_threshold",
            self.vad.start_threshold > 0.0 && self.vad.start_threshold <= 1.0,
            "must be in (0.0, 1.0]",
        )?;
        check(
            "audio.vad.end_threshold",
            self.vad.end_threshold > 0.0
                && self.vad.end_threshold <= 1.0
                && self.vad.end_threshold <= self.vad.start_threshold,
            "must be in (0.0, 1.0] and not above vad.start_threshold",
        )?;
        check(
            "audio.vad.prefill_ms",
            self.vad.prefill_ms <= MAX_VAD_TIMING_MS,
            "must be at most 10000",
        )?;
        check(
            "audio.vad.silence_close_ms",
            self.vad.silence_close_ms > 0 && self.vad.silence_close_ms <= MAX_VAD_TIMING_MS,
            "must be between 1 and 10000",
        )?;
        check(
            "audio.vad.max_segment_ms",
            self.vad.max_segment_ms > 0 && self.vad.max_segment_ms <= MAX_VAD_TIMING_MS * 10,
            "must be between 1 and 100000",
        )?;
        check(
            "audio.vad.prefill_ms",
            self.vad.prefill_ms < self.vad.max_segment_ms,
            "must be below vad.max_segment_ms",
        )?;
        check(
            "audio.asr.provider",
            !self.asr.provider.trim().is_empty(),
            "must name a backend",
        )?;
        check(
            "audio.speakers",
            self.speakers.is_empty() || SPEAKERS.contains(&&*self.speakers),
            "must be `meeting`, `remember` or `off`",
        )?;
        Ok(())
    }
}

/// Sanity bound for a VAD timing in milliseconds (10000 ms = 10 s; the defaults sit
/// far below it — 200/800 ms — and the 30 s maximum-segment default uses a 10x cap).
pub const MAX_VAD_TIMING_MS: u64 = 10_000;

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            start_threshold: DEFAULT_VAD_START_THRESHOLD,
            end_threshold: DEFAULT_VAD_END_THRESHOLD,
            prefill_ms: super::DEFAULT_VAD_PREFILL_MS,
            silence_close_ms: super::DEFAULT_VAD_SILENCE_CLOSE_MS,
            max_segment_ms: super::DEFAULT_VAD_MAX_SEGMENT_MS,
        }
    }
}

impl Default for AsrConfig {
    fn default() -> Self {
        Self {
            provider: DEFAULT_ASR_PROVIDER.to_owned(),
            model: String::new(),
            language: String::new(),
            interim: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_timings_for_meetings() {
        let audio = AudioConfig::default();
        assert_eq!(audio.device, "");
        assert_eq!(audio.vad.start_threshold, 0.5);
        assert_eq!(audio.vad.end_threshold, 0.35);
        assert_eq!(audio.vad.prefill_ms, 200);
        assert_eq!(audio.vad.silence_close_ms, 800);
        assert_eq!(audio.vad.max_segment_ms, 30_000);
        assert_eq!(audio.asr.provider, "parakeet");
        assert_eq!(audio.asr.model, "");
        assert_eq!(audio.asr.language, "");
        assert!(!audio.asr.interim);
        audio.validate().unwrap();
    }

    #[test]
    fn an_empty_table_deserializes_to_defaults() {
        let audio: AudioConfig = toml::from_str("").unwrap();
        assert_eq!(audio, AudioConfig::default());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(toml::from_str::<AudioConfig>("[vad]\nfoo = 1").is_err());
    }

    #[test]
    fn validation_names_the_offending_key() {
        let bad = |mutate: &dyn Fn(&mut AudioConfig)| {
            let mut audio = AudioConfig::default();
            mutate(&mut audio);
            let err = audio.validate().unwrap_err();
            (audio, err)
        };
        let (_, err) = bad(&|a: &mut AudioConfig| a.vad.start_threshold = 1.5);
        assert_eq!(
            err.to_string(),
            "config `audio.vad.start_threshold`: must be in (0.0, 1.0]"
        );
        let (_, err) = bad(&|a: &mut AudioConfig| a.vad.end_threshold = 0.6);
        assert!(
            err.to_string().contains("not above vad.start_threshold"),
            "{err}"
        );
        let (_, err) = bad(&|a: &mut AudioConfig| a.vad.silence_close_ms = 0);
        assert!(
            err.to_string().contains("audio.vad.silence_close_ms"),
            "{err}"
        );
        let (_, err) = bad(&|a: &mut AudioConfig| a.vad.max_segment_ms = a.vad.prefill_ms);
        assert!(
            err.to_string().contains("must be below vad.max_segment_ms"),
            "{err}"
        );
        let (audio, err) = bad(&|a: &mut AudioConfig| a.asr.provider = "  ".into());
        assert!(
            matches!(err, Error::Config { ref key, .. } if key == "audio.asr.provider"),
            "{audio:?}"
        );
        // A zero prefill (prefill disabled) is legal.
        let mut audio = AudioConfig::default();
        audio.vad.prefill_ms = 0;
        audio.validate().unwrap();
    }
}
