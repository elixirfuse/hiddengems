//! The A1 acceptance, exercised through the crate's public API only (the way the
//! A2 session manager and the A3 CLI consume it): a synthetic capture runs through
//! the fake VAD and a scripted ASR to produce segment transcripts — no hardware,
//! no models, fully deterministic.

use hiddengems_audio::asr::{AsrProvider, ScriptedAsr, TranscriptSegment};
use hiddengems_audio::capture::synthetic::{Span, SyntheticCapture};
use hiddengems_audio::capture::{CaptureSource, Channel, TARGET_SAMPLE_RATE};
use hiddengems_audio::error::Result;
use hiddengems_audio::session::{SegmentTranscript, transcribe_stream};
use hiddengems_audio::vad::{FakeVad, VAD_WINDOW_SAMPLES, VadEngine};
use hiddengems_core::config::{AudioConfig, VadConfig};

/// A minimal own-type `AsrProvider` impl, pinning that the trait is implementable
/// outside the crate (the A2 injection contract).
struct UppercaseAsr;

#[async_trait::async_trait]
impl AsrProvider for UppercaseAsr {
    fn id(&self) -> String {
        "uppercase/test".to_owned()
    }

    async fn transcribe(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        _lang_hint: Option<&str>,
    ) -> Result<Vec<TranscriptSegment>> {
        Ok(vec![TranscriptSegment {
            text: format!("saw {} samples at {}", pcm.len(), sample_rate),
            start_ms: 0,
            end_ms: pcm.len() as u64 * 1000 / u64::from(sample_rate.max(1)),
            confidence: None,
            words: Vec::new(),
        }])
    }
}

#[tokio::test]
async fn a_synthetic_meeting_transcribes_end_to_end_without_hardware() {
    // 400 ms silence | 960 ms speech (30 windows) | enough silence to close it.
    let mut source = Box::new(
        SyntheticCapture::new(0xC0FFEE)
            .with_channel(Channel::Remote)
            .with_frame_samples(VAD_WINDOW_SAMPLES)
            .with_script(vec![
                Span::silence(400),
                Span::tone(960, 220.0),
                Span::silence(1400),
            ]),
    );
    assert_eq!(source.sample_rate(), TARGET_SAMPLE_RATE);
    let mut vad = Box::new(FakeVad::scripted(
        [
            vec![0.05; 13], // 400 ms silence (12.5 windows -> one partial is padded)
            vec![0.9; 30],  // 960 ms speech
            vec![0.05; 44], // closes after 800 ms
        ]
        .concat(),
    ));
    let asr = ScriptedAsr::with_finals(vec![vec![TranscriptSegment {
        text: "the fixture spoke".into(),
        start_ms: 0,
        end_ms: 960,
        confidence: Some(0.75),
        words: Vec::new(),
    }]]);
    let config = AudioConfig::default();
    let transcripts = transcribe_stream(source.as_mut(), vad.as_mut(), &asr, &config.vad, None)
        .await
        .unwrap();

    assert_eq!(transcripts.len(), 1, "one closed segment");
    let result: &SegmentTranscript = &transcripts[0];
    assert_eq!(result.segment.channel, Channel::Remote);
    assert_eq!(result.segment.sample_rate, TARGET_SAMPLE_RATE);
    // Onset at the first voiced window (416 ms) minus the 200 ms prefill.
    assert_eq!(result.segment.start_ms, 216);
    assert_eq!(
        result.segment.end_ms, 1376,
        "last voiced frame ends the segment"
    );
    assert_eq!(result.transcripts[0].text, "the fixture spoke");
    assert_eq!(asr.requested_sizes(), vec![18_560]);
}

#[tokio::test]
async fn an_externally_implemented_provider_is_driven_the_same_way() {
    let mut source = Box::new(
        SyntheticCapture::new(3)
            .with_frame_samples(VAD_WINDOW_SAMPLES)
            .with_script(vec![Span::silence(256), Span::tone(512, 440.0)]),
    );
    let mut vad = Box::new(ThreshyVad);
    let transcripts = transcribe_stream(
        source.as_mut(),
        vad.as_mut(),
        &UppercaseAsr,
        &VadConfig::default(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(transcripts.len(), 1);
    assert!(
        transcripts[0].transcripts[0].text.starts_with("saw "),
        "the driver handed the closed segment PCM to the provider: {:?}",
        transcripts[0].transcripts
    );
    assert_eq!(
        transcripts[0].segment.end_ms, 768,
        "flush closes at the end"
    );
}

/// A threshold VAD written from OUTSIDE the crate: probabilities derived from the
/// window's own energy (loud tone windows score high), pinning the seam contract.
struct ThreshyVad;

impl VadEngine for ThreshyVad {
    fn probability(&mut self, window: &[f32]) -> Result<f32> {
        let energy = window.iter().map(|s| s * s).sum::<f32>() / window.len() as f32;
        Ok(if energy > 1e-4 { 0.9 } else { 0.02 })
    }

    fn reset(&mut self) {}
}
