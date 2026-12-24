//! Session configuration types for the manager: the prompt-string constants the A3
//! CLI prints, the injectable [`Clock`] (spec-20 ms epoch wall time; audio timing
//! stays sample-derived), [`SessionConfig`], and [`SessionSummary`].

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hiddengems_core::config::VadConfig;

use crate::capture::TARGET_SAMPLE_RATE;
use crate::diarize::Diarizer;
use crate::error::Error;
use crate::session::pump::ChannelInput;

/// Printed after a pause (the resume prompt; the CLI keeps the event open).
pub const PAUSE_RESUME_HINT: &str =
    "Recording paused. Resume when ready - the session keeps appending to the same event.";
/// Printed when a session ends (the summarization offer; enrichment is AUD-8).
pub const MEETING_ENDED_HINT: &str =
    "Meeting ended - the transcript is saved. Enrich it or ask insights questions next.";

/// How long a session waits for another process to release the index. A large ingest may
/// hold it for a while, and giving up ends the recording.
pub const BUSY_RETRY: Duration = Duration::from_secs(60);

/// How long a server gets for a segment once the recording was stopped. Someone is waiting
/// then, and the audio is on disk.
pub const STOP_PATIENCE: Duration = Duration::from_secs(30);

/// Wall-clock source for event timestamps (ms epoch; spec 20). Injectable so tests
/// are deterministic.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

/// The real clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as i64)
            .unwrap_or(0)
    }
}

/// A controllable clock for tests (and future replay tooling).
#[derive(Debug, Default)]
pub struct FixedClock {
    current: std::sync::Mutex<i64>,
}

impl FixedClock {
    pub fn new(start_ms: i64) -> Self {
        Self {
            current: std::sync::Mutex::new(start_ms),
        }
    }

    /// Moves the clock forward (never backward; the schema CHECK requires
    /// `ended_at >= started_at`).
    pub fn advance(&self, ms: i64) {
        if let Ok(mut current) = self.current.lock() {
            *current += ms.max(0);
        }
    }
}

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        *self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Session configuration. The defaults are channel-only diarization, the `[audio.vad]`
/// config and the system clock.
pub struct SessionConfig {
    /// The event this session records into (`events.event_id`; the resume key).
    pub event_id: String,
    /// Event display name (used when the event is created).
    pub event_name: String,
    /// ASR language hint (`audio.asr.language` or an explicit override).
    pub lang_hint: Option<String>,
    /// Segmenter thresholds/timings.
    pub vad_config: VadConfig,
    /// How long a write waits for a locked index before the session fails.
    pub busy_retry: Duration,
    /// [`STOP_PATIENCE`]. Only for audio that is kept, and not for a local model.
    pub stop_patience: Duration,
    /// Wall-clock source.
    pub clock: Arc<dyn Clock>,
    /// Speaker attribution (channel-only by default; attach an embedder for the
    /// `diar-ecapa` path).
    pub diarizer: Arc<Diarizer>,
    /// The folder where closed segments wait for their text, so that
    /// [`recover`](crate::session::recover) can transcribe them after a crash or a failure.
    /// `None` (the default) keeps them in memory only.
    pub keep_audio_in: Option<PathBuf>,
    /// Keeps the audio in `keep_audio_in` after its text is stored, for
    /// [`crate::speakers::identify`], which deletes it.
    pub keep_for_speakers: bool,
}

impl SessionConfig {
    /// A config for `event_id` with defaults everywhere else.
    pub fn new(event_id: impl Into<String>) -> Self {
        Self {
            event_id: event_id.into(),
            event_name: "Recording".to_owned(),
            lang_hint: None,
            vad_config: VadConfig::default(),
            busy_retry: BUSY_RETRY,
            stop_patience: STOP_PATIENCE,
            clock: Arc::new(SystemClock),
            diarizer: Arc::new(Diarizer::channel_only()),
            keep_audio_in: None,
            keep_for_speakers: false,
        }
    }

    pub(super) fn validate(&self) -> Result<(), Error> {
        if self.event_id.trim().is_empty() {
            return Err(Error::config("audio.session", "event_id must not be empty"));
        }
        let audio = hiddengems_core::config::AudioConfig {
            vad: self.vad_config.clone(),
            ..hiddengems_core::config::AudioConfig::default()
        };
        audio.validate()?;
        Ok(())
    }
}

/// Caller-bug checks on the channel list: at least one capture source, no channel twice
/// (a duplicated channel would double-persist one device's audio), and the only sample
/// rate the VAD and the ASR backends understand.
pub(super) fn validate_inputs(inputs: &[ChannelInput]) -> Result<(), Error> {
    if inputs.is_empty() {
        return Err(Error::config(
            "audio.session",
            "a session needs at least one capture channel",
        ));
    }
    for input in inputs {
        let rate = input.source.sample_rate();
        if rate != TARGET_SAMPLE_RATE {
            return Err(Error::config(
                "audio.session",
                format!(
                    "channel `{}` delivers {rate} Hz, expected {TARGET_SAMPLE_RATE} Hz",
                    input.source.channel().label()
                ),
            ));
        }
    }
    let channels: Vec<_> = inputs.iter().map(|input| input.source.channel()).collect();
    for (index, channel) in channels.iter().enumerate() {
        if channels[index + 1..].contains(channel) {
            return Err(Error::config(
                "audio.session",
                format!("duplicate capture channel `{}`", channel.label()),
            ));
        }
    }
    Ok(())
}

/// What one session recorded.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSummary {
    pub event_id: String,
    /// ms epoch (injectable clock).
    pub started_at: i64,
    pub ended_at: i64,
    /// Closed segments persisted (each durable before the next was processed).
    pub segments_persisted: usize,
    /// The final accumulated transcript snapshot.
    pub transcript: String,
    /// Speech audio processed, in milliseconds.
    pub audio_ms: u64,
    /// Channels whose streams ended (ended, stopped, or failed).
    pub channels_ended: usize,
    /// Segments that could not be transcribed, or were not tried after a server failed when
    /// the recording had been stopped. Their audio is in
    /// [`SessionConfig::keep_audio_in`], and they have no segment in the store.
    pub segments_waiting: usize,
    /// Per-channel capture/VAD failures and ASR failures (the session keeps going;
    /// only store errors abort).
    pub errors: Vec<String>,
}
