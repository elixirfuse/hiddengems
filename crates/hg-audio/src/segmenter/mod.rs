//! The VAD-gated segmenter (AUD-2): turns a stream of (speech probability, samples)
//! pushes into [`AudioSegment`]s:
//!
//! * a segment opens when the probability reaches `start_threshold`; up to
//!   `prefill_ms` (default 200 ms, the `decoder_prefill_backoff`) of audio before the
//!   onset is kept in the segment;
//! * while open, frames below `end_threshold` accumulate silence; `silence_close_ms`
//!   (default 800 ms) closes the segment at its last voiced sample;
//! * `max_segment_ms` (default 30 s) force-closes mid-speech, immediately reopening a
//!   continuation segment when the stream is still voiced (ASR-side splitting
//!   re-joins the pieces).
//!
//! The clock is the sample count: `push` takes no timestamps at all, so every timing
//! is a pure function of the frames fed in — deterministic tests inject synthetic
//! frames (or a scripted [`crate::vad::FakeVad`]) instead of an injected wall clock.
//! Onset needs `start_threshold`; a segment survives anything at or above
//! `end_threshold` (hysteresis), so the two thresholds must satisfy
//! `end_threshold <= start_threshold` (validated in the `[audio.vad]` config).

use hiddengems_core::config::VadConfig;

use crate::capture::Channel;

/// One closed stretch of speech, ready for ASR.
#[derive(Clone, PartialEq)]
pub struct AudioSegment {
    pub channel: Channel,
    pub sample_rate: u32,
    /// Segment bounds in milliseconds from the stream start (sample-derived).
    pub start_ms: u64,
    pub end_ms: u64,
    /// Mono PCM of exactly `end_ms - start_ms` of audio at `sample_rate`.
    pub pcm: Vec<f32>,
}

impl AudioSegment {
    /// Length in milliseconds (`end_ms - start_ms`).
    pub fn duration_ms(&self) -> u64 {
        self.end_ms - self.start_ms
    }

    /// Wraps a closed span of samples. `start_sample`/`end_sample` are absolute
    /// stream sample offsets.
    fn from_samples(
        channel: Channel,
        sample_rate: u32,
        start_sample: u64,
        end_sample: u64,
        pcm: Vec<f32>,
    ) -> Self {
        let rate = u64::from(sample_rate.max(1));
        Self {
            channel,
            sample_rate,
            start_ms: start_sample * 1000 / rate,
            end_ms: end_sample * 1000 / rate,
            pcm,
        }
    }
}

// PCM is megabytes-scale; the redacted-`Debug` convention (hg-core contract/debug.rs)
// keeps `{:?}` logs bounded.
impl std::fmt::Debug for AudioSegment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioSegment")
            .field("channel", &self.channel)
            .field("sample_rate", &self.sample_rate)
            .field("start_ms", &self.start_ms)
            .field("end_ms", &self.end_ms)
            .field("pcm", &format_args!("<{} f32>", self.pcm.len()))
            .finish()
    }
}

/// What the segmenter decided after a push.
#[derive(Clone, Debug, PartialEq)]
pub enum SegmentEvent {
    /// A segment opened at `start_ms` (already including the prefill backoff).
    Started { start_ms: u64 },
    /// A segment closed; the audio is ready for ASR.
    Closed(AudioSegment),
}

/// The thresholds and timings in samples, from `[audio.vad]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmenterParams {
    pub start_threshold: f32,
    pub end_threshold: f32,
    pub prefill_samples: u64,
    pub silence_close_samples: u64,
    pub max_segment_samples: u64,
}

impl SegmenterParams {
    /// Converts the config timings (ms) to samples at `sample_rate`.
    pub fn from_config(config: &VadConfig, sample_rate: u32) -> Self {
        let ms_to_samples = |ms: u64| ms * u64::from(sample_rate) / 1000;
        Self {
            start_threshold: config.start_threshold,
            end_threshold: config.end_threshold,
            prefill_samples: ms_to_samples(config.prefill_ms),
            silence_close_samples: ms_to_samples(config.silence_close_ms),
            max_segment_samples: ms_to_samples(config.max_segment_ms),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// No segment open; the recent past is kept for the prefill backoff.
    Idle,
    /// A segment is open; silence is accumulating toward the close threshold.
    Speech,
}

/// The pure speech/silence state machine over one capture channel.
pub struct Segmenter {
    channel: Channel,
    sample_rate: u32,
    params: SegmenterParams,
    state: State,
    /// Absolute sample position of the stream (samples pushed so far).
    position: u64,
    /// Prefill ring while idle (at most `prefill_samples`, plus the onset frame).
    prefill: Vec<f32>,
    segment: Vec<f32>,
    segment_start: u64,
    /// Absolute end sample of the last voiced frame in the open segment.
    last_voiced_end: u64,
    /// Consecutive silence samples in the open segment.
    silence: u64,
}

impl Segmenter {
    /// A fresh segmenter for `channel` at `sample_rate` (the pipeline rate).
    pub fn new(channel: Channel, sample_rate: u32, params: SegmenterParams) -> Self {
        Self {
            channel,
            sample_rate,
            params,
            state: State::Idle,
            position: 0,
            prefill: Vec::new(),
            segment: Vec::new(),
            segment_start: 0,
            last_voiced_end: 0,
            silence: 0,
        }
    }

    /// Builds from the `[audio.vad]` config section.
    pub fn from_config(channel: Channel, sample_rate: u32, config: &VadConfig) -> Self {
        Self::new(
            channel,
            sample_rate,
            SegmenterParams::from_config(config, sample_rate),
        )
    }

    /// Whether a segment is currently open.
    pub fn is_open(&self) -> bool {
        self.state == State::Speech
    }

    /// Feeds one frame of audio with its VAD probability, returning the events it
    /// triggered (a close, a close+reopen split, or an open). The caller passes every
    /// frame — silent ones included — in stream order.
    pub fn push(&mut self, probability: f32, samples: &[f32]) -> Vec<SegmentEvent> {
        let mut events = Vec::new();
        if samples.is_empty() {
            return events;
        }
        let frame_start = self.position;
        let frame_end = frame_start + samples.len() as u64;
        self.position = frame_end;

        match self.state {
            State::Idle => {
                if probability >= self.params.start_threshold {
                    // Open at the onset frame minus whatever prefill the ring still
                    // holds (at most `prefill_samples` of audio before this frame).
                    let start = frame_start.saturating_sub(self.prefill.len() as u64);
                    self.segment_start = start;
                    self.last_voiced_end = frame_end;
                    self.silence = 0;
                    self.segment = std::mem::take(&mut self.prefill);
                    self.segment.extend_from_slice(samples);
                    self.state = State::Speech;
                    events.push(SegmentEvent::Started {
                        start_ms: start * 1000 / u64::from(self.sample_rate),
                    });
                    // A prefill close to the maximum can overrun it right away.
                    self.split_overlong(probability, &mut events);
                } else {
                    self.remember(samples);
                }
            }
            State::Speech => {
                self.segment.extend_from_slice(samples);
                if probability >= self.params.end_threshold {
                    self.last_voiced_end = frame_end;
                    self.silence = 0;
                } else {
                    self.silence += samples.len() as u64;
                }
                self.split_overlong(probability, &mut events);
                if self.is_open() && self.silence >= self.params.silence_close_samples {
                    // 800 ms of quiet: trim at the last voiced frame and close. The quiet
                    // part is the lead-in should speech start again right away.
                    let voiced = (self.last_voiced_end - self.segment_start) as usize;
                    let quiet = self.segment.split_off(voiced);
                    events.extend(self.close_at(self.last_voiced_end));
                    self.remember(&quiet);
                }
            }
        }
        events
    }

    /// Keeps the most recent `prefill_samples` of unvoiced audio for the next onset.
    fn remember(&mut self, samples: &[f32]) {
        self.prefill.extend_from_slice(samples);
        let excess = self
            .prefill
            .len()
            .saturating_sub(self.params.prefill_samples as usize);
        self.prefill.drain(..excess);
    }

    /// Force-closes the open segment exactly at the maximum length, mid-frame if needed,
    /// as often as it takes to fit. What lies past the split opens the continuation while
    /// the frame still counts as speech for an open segment (`end_threshold`, no prefill:
    /// the audio is continuous); a silent rest becomes prefill for the next onset.
    fn split_overlong(&mut self, probability: f32, events: &mut Vec<SegmentEvent>) {
        let max = self.params.max_segment_samples.max(1);
        while self.is_open() && self.segment.len() as u64 >= max {
            let rest = self.segment.split_off(max as usize);
            let split = self.segment_start + max;
            events.extend(self.close_at(split));
            if !rest.is_empty() && probability >= self.params.end_threshold {
                self.segment_start = split;
                self.last_voiced_end = self.position;
                self.segment = rest;
                self.state = State::Speech;
                events.push(SegmentEvent::Started {
                    start_ms: split * 1000 / u64::from(self.sample_rate.max(1)),
                });
            } else {
                self.remember(&rest);
            }
        }
    }

    /// Ends the stream: closes an open segment at its last voiced sample. A segment
    /// with no voiced audio is dropped (zero-length, nothing to transcribe).
    pub fn flush(&mut self) -> Vec<SegmentEvent> {
        if self.state != State::Speech {
            return Vec::new();
        }
        let voiced = (self.last_voiced_end - self.segment_start) as usize;
        self.segment.truncate(voiced);
        let end = self.last_voiced_end;
        self.close_at(end)
    }

    /// Emits the open segment as `Closed` over `[segment_start, end_sample)` (the
    /// caller trims `segment` to match), returns to idle.
    fn close_at(&mut self, end_sample: u64) -> Vec<SegmentEvent> {
        let segment = std::mem::take(&mut self.segment);
        self.state = State::Idle;
        self.prefill.clear();
        self.silence = 0;
        if segment.is_empty() {
            // Nothing voiced at all: no segment, no event.
            return Vec::new();
        }
        vec![SegmentEvent::Closed(AudioSegment::from_samples(
            self.channel,
            self.sample_rate,
            self.segment_start,
            end_sample,
            segment,
        ))]
    }
}

#[cfg(test)]
mod tests;
