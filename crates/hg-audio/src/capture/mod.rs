//! The capture abstraction (AUD-1): one [`CaptureSource`] contract, real backends behind it.
//! Everything after it works on 16 kHz mono f32, because Silero VAD and whisper.cpp require
//! exactly that rate, and the device path resamples with `rubato` ([`resample`]).
//!
//! Backends:
//! * [`synthetic::SyntheticCapture`] — deterministic test double (tones/noise from a
//!   seed); the only source the offline suite drives.
//! * [`mic::open`] (feature `capture`) — `cpal` default/substring-selected input
//!   device, mixed down to mono and resampled to 16 kHz.
//! * [`open_loopback`] — what the computer plays (role "Remote"): a Core Audio
//!   process tap on macOS, WASAPI loopback on Windows, the output's monitor on Linux.

pub mod resample;
pub mod synthetic;

#[cfg(feature = "capture")]
mod device;
#[cfg(feature = "capture")]
mod lasting;
#[cfg(feature = "capture")]
pub mod mic;
#[cfg(feature = "capture")]
mod reader;

#[cfg(all(feature = "capture", target_os = "linux"))]
#[path = "loopback_linux.rs"]
mod loopback;
#[cfg(all(feature = "capture", target_os = "macos"))]
#[path = "loopback_mac.rs"]
mod loopback;
#[cfg(all(feature = "capture", target_os = "windows"))]
#[path = "loopback_win.rs"]
mod loopback;

use crate::Result;

/// Opens what the computer plays: the other people on a call. It follows the default output
/// device, and is silent while nothing plays.
///
/// `since` is when the recording started, usually right after the microphone was opened, so
/// that both sources share one timeline.
#[cfg(feature = "capture")]
pub fn open_loopback(since: std::time::Instant) -> Result<Box<dyn CaptureSource>> {
    let source = lasting::Lasting::new(Channel::Remote, loopback::open)?;
    Ok(Box::new(source.starting(since)))
}

/// The rate every frame in the transcription pipeline carries (Hz): Silero v5 and
/// whisper.cpp both require exactly 16 kHz mono.
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Which capture channel a frame belongs to: the local microphone or what the computer plays.
/// Diarization (AUD-4) attributes transcripts by channel first, embedding second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    /// Local microphone (role "Microphone").
    Microphone,
    /// System loopback / other participants (role "Remote").
    Remote,
}

impl Channel {
    /// The label that is stored, shown to people and used in prompts.
    pub fn label(self) -> &'static str {
        match self {
            Self::Microphone => "Microphone",
            Self::Remote => "Remote",
        }
    }
}

/// One chunk of mono `f32` PCM from a capture source. Sources may deliver frames of
/// any size (the cpal callback and the resampler chunking determine it); consumers
/// slice to their own window (the VAD pipeline slices 512-sample windows).
#[derive(Clone, PartialEq)]
pub struct AudioFrame {
    pub channel: Channel,
    /// Rate of `samples` — always [`TARGET_SAMPLE_RATE`] for the real backends.
    pub sample_rate: u32,
    /// Stream-relative start in milliseconds, derived from the sample count (never
    /// the wall clock, so tests stay deterministic).
    pub start_ms: u64,
    pub samples: Vec<f32>,
}

impl AudioFrame {
    /// Length of this frame in milliseconds.
    pub fn duration_ms(&self) -> u64 {
        self.samples.len() as u64 * 1000 / self.sample_rate.max(1) as u64
    }
}

// PCM payloads are megabytes-scale; the redacted-`Debug` convention (hg-core
// contract/debug.rs) keeps `{:?}` logs bounded.
impl std::fmt::Debug for AudioFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioFrame")
            .field("channel", &self.channel)
            .field("sample_rate", &self.sample_rate)
            .field("start_ms", &self.start_ms)
            .field("samples", &format_args!("<{} f32>", self.samples.len()))
            .finish()
    }
}

/// A live or scripted stream of PCM frames. Pull-based on purpose: the cpal backend
/// bridges its callback thread into an internal queue, and the synthetic source just
/// advances its script — so the whole pipeline below is ordinary blocking reads and
/// trivially testable.
pub trait CaptureSource: Send {
    /// The channel this source feeds.
    fn channel(&self) -> Channel;

    /// Rate of the frames [`CaptureSource::next_frame`] delivers.
    fn sample_rate(&self) -> u32;

    /// Reads the next buffered frame; blocking for live sources, which return an empty
    /// frame when the device delivers nothing for a moment. `None` ends the
    /// stream (script exhausted / device stream closed); `Some(Err)` reports a device
    /// failure after which the source is finished.
    fn next_frame(&mut self) -> Option<Result<AudioFrame>>;

    /// What was heard before the recording was stopped and not delivered yet, frame by
    /// frame until `None`. Never waits for more, and the source is spent afterwards. Without
    /// it the last word can be cut off: a live source is always a little behind.
    fn rest(&mut self) -> Option<Result<AudioFrame>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_labels_are_those_the_schema_admits() {
        assert_eq!(Channel::Microphone.label(), "Microphone");
        assert_eq!(Channel::Remote.label(), "Remote");
    }

    #[test]
    fn frame_duration_is_sample_derived() {
        let frame = AudioFrame {
            channel: Channel::Microphone,
            sample_rate: 16_000,
            start_ms: 0,
            samples: vec![0.0; 512],
        };
        assert_eq!(frame.duration_ms(), 32);
        let text = format!("{frame:?}");
        assert_eq!(
            text,
            "AudioFrame { channel: Microphone, sample_rate: 16000, start_ms: 0, samples: <512 f32> }"
        );
    }
}
