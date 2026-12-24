//! The A1 pipeline driver (AUD-0..3 seam): one [`CaptureSource`] -> VAD windows ->
//! [`crate::segmenter::Segmenter`] -> [`crate::asr::AsrProvider`], producing
//! transcripts for every closed speech segment. This is the seam A2's session
//! manager (AUD-4..6) extends with diarization, persistence, resume and the
//! savings ledger; A1 keeps it to the deterministic core so the acceptance
//! ("the pipeline works with no hardware") runs entirely offline.
//!
//! The driver is async (ASR is), while frame pulls and the Silero forward pass are
//! blocking calls: correct for the device-free driver and tests, and A2 moves the
//! capture pull onto its dedicated thread when it owns live sessions (AUD-6).

use hiddengems_core::config::VadConfig;

/// Making a meeting out of a sound file.
mod import;
/// Recorded speech on disk until it is transcribed.
pub(crate) mod kept;
/// The savings ledger (`ledger/savings/local-asr`), the AUD-6 kv counters.
pub mod ledger;
/// The A2 crash-safe session manager (AUD-6): `RecordingSession` drives one or more
/// capture channels through VAD -> segmenter -> ASR and persists transcripts and
/// segments incrementally via the AUD-5 store APIs, and keeps the savings ledger.
pub mod manager;
/// Whether a running recording is being written down.
mod progress;
/// The per-channel blocking capture pumps and their [`manager::Control`].
pub mod pump;
/// Transcribing what an earlier run left behind.
mod recover;

pub use import::{NewMeeting, import_wav};
pub use kept::{discard_audio, meetings_with_audio};
pub use manager::{
    BUSY_RETRY, Clock, FixedClock, MEETING_ENDED_HINT, PAUSE_RESUME_HINT, RecordingSession,
    STOP_PATIENCE, SessionConfig, SessionSummary, SystemClock,
};
pub use progress::{LATE_AFTER, Progress, Trouble};
pub use pump::ChannelInput;
pub use recover::{Recovered, recover};

use crate::asr::{AsrProvider, TranscriptSegment};
use crate::capture::{CaptureSource, TARGET_SAMPLE_RATE};
use crate::error::{Error, Result};
use crate::segmenter::{AudioSegment, Segmenter};
use crate::vad::{VAD_WINDOW_SAMPLES, VadEngine};

/// One closed segment and its transcripts — the unit A2 persists per channel.
#[derive(Clone, Debug, PartialEq)]
pub struct SegmentTranscript {
    pub segment: AudioSegment,
    pub transcripts: Vec<TranscriptSegment>,
}

/// Runs one capture stream to completion, transcribing each closed segment with
/// `asr` using `lang_hint` (the configured `audio.asr.language` or an explicit
/// override). Sources must deliver 16 kHz mono frames (the mic backend resamples;
/// the synthetic source emits natively).
///
/// The VAD slices frames into 512-sample windows (32 ms); the stream's final
/// partial window is zero-padded so its audio still gates, then the open segment
/// flushes at the last voiced sample.
pub async fn transcribe_stream(
    source: &mut dyn CaptureSource,
    vad: &mut dyn VadEngine,
    asr: &dyn AsrProvider,
    vad_config: &VadConfig,
    lang_hint: Option<&str>,
) -> Result<Vec<SegmentTranscript>> {
    let sample_rate = source.sample_rate();
    if sample_rate != TARGET_SAMPLE_RATE {
        return Err(Error::config(
            "audio.capture",
            format!(
                "capture sources must deliver {TARGET_SAMPLE_RATE} Hz mono frames; got \
                 {sample_rate} Hz (the mic path resamples before the session)"
            ),
        ));
    }
    let mut segmenter = Segmenter::from_config(source.channel(), sample_rate, vad_config);
    let mut transcripts = Vec::new();
    let mut window = Vec::with_capacity(VAD_WINDOW_SAMPLES);
    let mut pending = Vec::new();
    while let Some(frame) = source.next_frame() {
        let frame = frame?;
        for &sample in &frame.samples {
            window.push(sample);
            if window.len() == VAD_WINDOW_SAMPLES {
                let probability = vad.probability(&window)?;
                pending.extend(segmenter.push(probability, &window));
                window.clear();
            }
        }
        // Transcribe everything closed so far before the next blocking pull.
        for event in pending.drain(..) {
            if let crate::segmenter::SegmentEvent::Closed(segment) = event {
                let segments = asr
                    .transcribe(&segment.pcm, segment.sample_rate, lang_hint)
                    .await?;
                transcripts.push(SegmentTranscript {
                    segment,
                    transcripts: segments,
                });
            }
        }
    }
    // Flush the final partial window through the VAD (zero-padded), then the
    // segmenter itself.
    if !window.is_empty() {
        let real = window.len();
        window.resize(VAD_WINDOW_SAMPLES, 0.0);
        let probability = vad.probability(&window)?;
        pending.extend(segmenter.push(probability, &window[..real]));
    }
    pending.extend(segmenter.flush());
    for event in pending.drain(..) {
        if let crate::segmenter::SegmentEvent::Closed(segment) = event {
            let segments = asr
                .transcribe(&segment.pcm, segment.sample_rate, lang_hint)
                .await?;
            transcripts.push(SegmentTranscript {
                segment,
                transcripts: segments,
            });
        }
    }
    Ok(transcripts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::ScriptedAsr;
    use crate::capture::Channel;
    use crate::capture::synthetic::{Span, SyntheticCapture};
    use crate::vad::FakeVad;

    /// The A1 acceptance: SyntheticCapture -> fake VAD -> scripted ASR produces the
    /// expected segment transcripts with zero hardware and zero models.
    #[tokio::test]
    async fn the_synthetic_pipeline_transcribes_a_speech_burst() {
        // 512-sample frames (one VAD window per frame).
        let mut source = Box::new(
            SyntheticCapture::new(9)
                .with_frame_samples(VAD_WINDOW_SAMPLES)
                .with_script(vec![
                    Span::silence(512),     // 16 windows of quiet
                    Span::tone(640, 220.0), // 20 windows of speech
                    Span::silence(1440),    // 45 windows: closes at the 25th
                ]),
        );
        // Probabilities: silence, speech, silence (one value per 512-sample window).
        let mut vad = Box::new(FakeVad::scripted(
            [vec![0.05; 16], vec![0.9; 20], vec![0.05; 45]].concat(),
        ));
        let asr = ScriptedAsr::with_finals(vec![vec![TranscriptSegment {
            text: "hello from the fixture".into(),
            start_ms: 0,
            end_ms: 840,
            confidence: None,
            words: Vec::new(),
        }]]);
        let transcripts = transcribe_stream(
            source.as_mut(),
            vad.as_mut(),
            &asr,
            &VadConfig::default(),
            Some("en"),
        )
        .await
        .unwrap();
        assert_eq!(transcripts.len(), 1);
        let result = &transcripts[0];
        assert_eq!(result.segment.channel, Channel::Microphone);
        assert_eq!(result.segment.start_ms, 312, "onset backtracked by 200 ms");
        assert_eq!(
            result.segment.end_ms, 1152,
            "trimmed at the last voiced frame"
        );
        assert_eq!(result.segment.pcm.len(), 13_440);
        assert_eq!(result.transcripts.len(), 1);
        assert_eq!(result.transcripts[0].text, "hello from the fixture");
        // The scripted provider saw exactly the closed segment's audio.
        assert_eq!(asr.requested_sizes(), vec![13_440]);
    }

    #[tokio::test]
    async fn a_non_16khz_source_is_rejected_with_an_actionable_error() {
        // Pose as an un-resampled device stream delivering the capture rate.
        let mut raw = Box::new(
            SyntheticCapture::new(1)
                .with_sample_rate(48_000)
                .with_script(vec![Span::silence(100)]),
        );
        let mut vad = Box::new(FakeVad::constant(0.0));
        let asr = ScriptedAsr::default();
        let err = transcribe_stream(
            raw.as_mut(),
            vad.as_mut(),
            &asr,
            &VadConfig::default(),
            None,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("16"), "{err}");
        assert!(
            asr.requested_sizes().is_empty(),
            "nothing reaches ASR from a bad source"
        );
    }

    #[tokio::test]
    async fn a_silent_stream_yields_no_segments_and_no_asr_calls() {
        let mut source = Box::new(
            SyntheticCapture::new(3)
                .with_frame_samples(VAD_WINDOW_SAMPLES)
                .with_script(vec![Span::silence(2000)]),
        );
        let mut vad = Box::new(FakeVad::constant(0.05));
        let asr = ScriptedAsr::default();
        let transcripts = transcribe_stream(
            source.as_mut(),
            vad.as_mut(),
            &asr,
            &VadConfig::default(),
            None,
        )
        .await
        .unwrap();
        assert!(transcripts.is_empty());
        assert!(
            asr.requested_sizes().is_empty(),
            "never calls ASR on silence"
        );
    }

    #[tokio::test]
    async fn an_open_segment_flushes_at_end_of_stream() {
        // Speech runs to the very end of the script: no silence ever closes it.
        let mut source = Box::new(
            SyntheticCapture::new(5)
                .with_frame_samples(VAD_WINDOW_SAMPLES)
                .with_script(vec![Span::silence(320), Span::tone(512, 440.0)]),
        );
        let mut vad = Box::new(FakeVad::scripted([vec![0.05; 10], vec![0.9; 16]].concat()));
        let asr = ScriptedAsr::with_finals(vec![vec![TranscriptSegment {
            text: "flushed".into(),
            start_ms: 0,
            end_ms: 512,
            confidence: None,
            words: Vec::new(),
        }]]);
        let transcripts = transcribe_stream(
            source.as_mut(),
            vad.as_mut(),
            &asr,
            &VadConfig::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(transcripts.len(), 1);
        assert_eq!(transcripts[0].segment.end_ms, 512 + 320);
        assert_eq!(transcripts[0].transcripts[0].text, "flushed");
    }
}
