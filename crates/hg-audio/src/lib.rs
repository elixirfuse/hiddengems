//! `hiddengems-audio`: live meeting capture, VAD-gated segmentation and ASR
//! transcription (track 22, A1 = AUD-0..3). This crate depends on `hiddengems-core`
//! types only (no reverse dependency) and is pulled in by the `audio` feature of
//! `hg-cli`; CLI commands (`hgem record`, ...) land in AUD-10 with A3.
//!
//! With no feature enabled the crate is the pure-logic core — everything downstream
//! is testable device-free and offline:
//!
//! * [`capture`] — the [`capture::CaptureSource`] contract, the deterministic
//!   [`capture::SyntheticCapture`] double, the rubato resampler and WAV I/O.
//! * [`segmenter`] — the speech/silence state machine: 200 ms kept before an onset, 800 ms
//!   silence close, 30 s max segment, driven by a pure sample clock (no wall time).
//! * [`vad`] — the injectable [`vad::VadEngine`] seam plus [`vad::FakeVad`].
//! * [`asr`] — the [`asr::AsrProvider`] seam (finals + interim partials) plus the
//!   [`asr::ScriptedAsr`] double and the AUD-11 litertlm stub.
//! * [`diarize`] — channel-first speaker attribution (AUD-4): the "Microphone" /
//!   "Remote" role labels, the [`diarize::SpeakerEmbedder`] seam, cosine turn
//!   merging (threshold 0.75) and the consent-gated enrollment storage hooks.
//! * [`session`] — the A1 pipeline driver (`source -> VAD windows -> segmenter ->
//!   ASR`) plus A2's crash-safe session manager (AUD-6): incremental persistence
//!   through the `hg-core` audio store, a queue that never stalls capture, pause/resume
//!   and the `ledger/savings/local-asr` ledger.
//!
//! Opt-in features add the real backends (all load their native pieces at runtime
//! and degrade to explicit "unavailable" errors, never panics):
//!
//! * `capture` — the microphone ([`capture::mic`]) and what the computer plays
//!   (`capture::open_loopback`), resampled to 16 kHz mono.
//! * `vad` — Silero VAD v5 via `ort` ([`silero`]).
//! * `audio` — both of the above (what the hg-cli `audio` feature pulls).
//! * `diar-ecapa` — ECAPA-TDNN speaker embeddings via `ort` ([`ecapa`]); without it
//!   diarization degrades to channel-only labels.
//! * `asr-whisper` — local whisper.cpp via `whisper-rs` ([`asr::whisper`]; heavy
//!   native build, strictly opt-in like `local-llama`).
//! * `asr-external` — OpenAI-compatible `/v1/audio/transcriptions` client
//!   ([`asr::external`]).

pub mod asr;
pub mod capture;
pub mod diarize;
pub mod error;
#[cfg(any(feature = "asr-parakeet", feature = "speakers"))]
mod execution;
pub mod segmenter;
pub mod session;
pub mod vad;
pub mod wav;

/// Silero VAD v5 backend (`ort`, feature `vad`).
#[cfg(feature = "vad")]
pub mod silero;

/// ECAPA-TDNN speaker embeddings (`ort`, feature `diar-ecapa`).
#[cfg(feature = "diar-ecapa")]
pub mod ecapa;

pub mod speakers;

pub use error::{AsrError, CaptureError, DiarizeError, Error, Result, VadError};
