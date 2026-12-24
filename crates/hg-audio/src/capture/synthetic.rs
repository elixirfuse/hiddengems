//! The deterministic capture double (AUD-1): generates tones, noise and silence from
//! a seed and pushes frames through the same [`CaptureSource`] contract the device
//! backends use, so the whole pipeline below is testable without hardware. Output is
//! 16 kHz mono (the pipeline rate); the amplitude/frequency content is chosen for
//! RMS / zero-crossing sanity checks, not bit-exactness.

use super::{AudioFrame, CaptureSource, Channel, TARGET_SAMPLE_RATE};
use crate::Result;

/// One scripted stretch of audio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Span {
    /// Digital near-silence (a tiny dither so downstream never sees exact zeros).
    Silence { duration_ms: u64 },
    /// A sine tone at `frequency_hz`, amplitude 0.25.
    Tone { duration_ms: u64, frequency_hz: f32 },
    /// Uniform noise in `[-amplitude, amplitude]`, from the seed.
    Noise { duration_ms: u64, amplitude: f32 },
    /// Restart the script from its beginning once exhausted: the stream never ends,
    /// mimicking a live session for open-ended tests.
    Loop,
}

impl Span {
    pub fn silence(duration_ms: u64) -> Self {
        Self::Silence { duration_ms }
    }

    pub fn tone(duration_ms: u64, frequency_hz: f32) -> Self {
        Self::Tone {
            duration_ms,
            frequency_hz,
        }
    }

    pub fn noise(duration_ms: u64, amplitude: f32) -> Self {
        Self::Noise {
            duration_ms,
            amplitude,
        }
    }
}

/// Small-state LCG (Musl constants): deterministic on every platform, no external
/// crate. `wrapping_*` arithmetic keeps the sequence identical across targets.
#[derive(Debug)]
struct Lcg(u64);

impl Lcg {
    fn next_f32(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        // Top 24 bits -> [-1.0, 1.0).
        let bits = (self.0 >> 40) as u32;
        (bits as f32 / (1 << 24) as f32) * 2.0 - 1.0
    }
}

/// A scripted, hardware-free [`CaptureSource`].
#[derive(Debug)]
pub struct SyntheticCapture {
    channel: Channel,
    sample_rate: u32,
    frame_samples: usize,
    script: Vec<Span>,
    span_index: usize,
    /// Samples already emitted of the current span.
    span_consumed: u64,
    /// Samples emitted overall (drives `start_ms`).
    emitted: u64,
    /// Sine phase accumulator (radians) so tones are continuous across frames.
    phase: f64,
    rng: Lcg,
}

impl SyntheticCapture {
    /// A source with no script yet; add spans with [`SyntheticCapture::with_script`].
    pub fn new(seed: u64) -> Self {
        Self {
            channel: Channel::Microphone,
            sample_rate: TARGET_SAMPLE_RATE,
            frame_samples: 480, // 30 ms at 16 kHz
            script: Vec::new(),
            span_index: 0,
            span_consumed: 0,
            emitted: 0,
            phase: 0.0,
            rng: Lcg(seed),
        }
    }

    /// Sets the spans to play, in order. An empty script ends the stream at once; a
    /// [`Span::Loop`] restarts from the first span when reached, so the script must
    /// not begin (or consist solely) of one.
    pub fn with_script(mut self, script: Vec<Span>) -> Self {
        assert!(
            !matches!(script.first(), Some(Span::Loop)),
            "a Loop span must follow at least one sample span"
        );
        self.script = script;
        self
    }

    /// Selects the capture channel (default [`Channel::Microphone`]).
    pub fn with_channel(mut self, channel: Channel) -> Self {
        self.channel = channel;
        self
    }

    /// Frames are delivered in chunks of `samples` (default 480 = 30 ms at 16 kHz).
    /// Tests set 512 so one frame equals one Silero VAD window.
    pub fn with_frame_samples(mut self, samples: usize) -> Self {
        assert!(samples > 0, "frame size must be positive");
        self.frame_samples = samples;
        self
    }

    /// Overrides the declared frame rate (default 16 kHz). Only test plumbing — the
    /// session driver rejects anything but the pipeline rate, which is exactly what
    /// this lets tests pose as (an un-resampled device stream).
    pub fn with_sample_rate(mut self, sample_rate: u32) -> Self {
        assert!(sample_rate > 0, "sample rate must be positive");
        self.sample_rate = sample_rate;
        self
    }

    /// Total script length in milliseconds (a `Loop` span contributes 0).
    pub fn script_duration_ms(&self) -> u64 {
        self.script
            .iter()
            .map(|span| match span {
                Span::Silence { duration_ms }
                | Span::Tone { duration_ms, .. }
                | Span::Noise { duration_ms, .. } => *duration_ms,
                Span::Loop => 0,
            })
            .sum()
    }

    /// Fills `out` with the next `count` samples of the current span, advancing the
    /// script. Returns `false` when the script is exhausted (or empty).
    fn fill(&mut self, out: &mut Vec<f32>, count: usize) -> bool {
        let mut remaining = count;
        while remaining > 0 {
            let Some(span) = self.script.get(self.span_index) else {
                return count > remaining; // partial fill only if something was written
            };
            if matches!(span, Span::Loop) {
                self.span_index = 0;
                self.span_consumed = 0;
                continue;
            }
            let span_samples = match span {
                Span::Silence { duration_ms }
                | Span::Tone { duration_ms, .. }
                | Span::Noise { duration_ms, .. } => duration_ms * self.sample_rate as u64 / 1000,
                Span::Loop => unreachable!("Loop spans restart the script above"),
            };
            if self.span_consumed >= span_samples {
                self.span_index += 1;
                self.span_consumed = 0;
                continue;
            }
            let take = (span_samples - self.span_consumed).min(remaining as u64) as usize;
            match *span {
                Span::Silence { .. } => {
                    // -120 dBFS dither: keeps RMS checks meaningful without zeros.
                    out.extend(std::iter::repeat_n(1e-6, take));
                }
                Span::Tone { frequency_hz, .. } => {
                    let step = 2.0 * std::f64::consts::PI * f64::from(frequency_hz)
                        / f64::from(self.sample_rate);
                    for _ in 0..take {
                        out.push((0.25 * self.phase.sin()) as f32);
                        self.phase += step;
                    }
                }
                Span::Noise { amplitude, .. } => {
                    for _ in 0..take {
                        out.push(self.rng.next_f32() * amplitude);
                    }
                }
                Span::Loop => unreachable!("Loop is never a sample span"),
            }
            self.span_consumed += take as u64;
            remaining -= take;
        }
        true
    }
}

impl CaptureSource for SyntheticCapture {
    fn channel(&self) -> Channel {
        self.channel
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn next_frame(&mut self) -> Option<Result<AudioFrame>> {
        let mut samples = Vec::with_capacity(self.frame_samples);
        if !self.fill(&mut samples, self.frame_samples) {
            return None;
        }
        let frame = AudioFrame {
            channel: self.channel,
            sample_rate: self.sample_rate,
            start_ms: self.emitted * 1000 / self.sample_rate as u64,
            samples,
        };
        self.emitted += frame.samples.len() as u64;
        Some(Ok(frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_exhausts_to_none_and_timestamps_are_sample_derived() {
        let mut capture = SyntheticCapture::new(42)
            .with_frame_samples(160) // 10 ms
            .with_script(vec![Span::tone(30, 440.0), Span::silence(10)]);
        let mut starts = Vec::new();
        let mut total = 0usize;
        while let Some(frame) = capture.next_frame() {
            let frame = frame.unwrap();
            assert_eq!(frame.sample_rate, 16_000);
            starts.push(frame.start_ms);
            total += frame.samples.len();
        }
        assert_eq!(total, 4 * 160, "40 ms of audio in 10 ms frames");
        assert_eq!(starts, vec![0, 10, 20, 30]);
        assert!(capture.next_frame().is_none());
    }

    #[test]
    fn tones_keep_phase_across_frames_and_noise_respects_the_amplitude() {
        // 60 ms spans align with two default 30 ms frames each.
        let mut capture = SyntheticCapture::new(7)
            .with_script(vec![Span::tone(60, 1000.0), Span::noise(60, 0.5)]);
        let mut tone_peak = 0.0f32;
        let mut noise_peak = 0.0f32;
        while let Some(frame) = capture.next_frame() {
            let frame = frame.unwrap();
            let peak = frame.samples.iter().fold(0.0f32, |max, s| max.max(s.abs()));
            if frame.start_ms < 60 {
                tone_peak = tone_peak.max(peak);
            } else {
                noise_peak = noise_peak.max(peak);
            }
        }
        assert!((0.2..=0.26).contains(&tone_peak), "tone peak {tone_peak}");
        assert!((0.3..=0.5).contains(&noise_peak), "noise peak {noise_peak}");
    }

    #[test]
    fn loop_spans_never_end() {
        let mut capture = SyntheticCapture::new(1)
            .with_frame_samples(480)
            .with_script(vec![Span::silence(100), Span::Loop]);
        for _ in 0..100 {
            assert!(capture.next_frame().is_some(), "Loop keeps streaming");
        }
    }

    #[test]
    fn an_empty_script_ends_immediately() {
        let mut capture = SyntheticCapture::new(1);
        assert!(capture.next_frame().is_none());
    }

    #[test]
    fn the_seed_makes_noise_reproducible() {
        // 60 ms = two full default frames.
        let script = vec![Span::noise(60, 0.9)];
        let mut first = SyntheticCapture::new(0xAB).with_script(script.clone());
        let mut second = SyntheticCapture::new(0xAB).with_script(script);
        for _ in 0..2 {
            let a = first.next_frame().unwrap().unwrap();
            let b = second.next_frame().unwrap().unwrap();
            assert_eq!(a.samples, b.samples);
        }
        assert!(first.next_frame().is_none());
    }
}
