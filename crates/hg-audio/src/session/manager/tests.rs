use super::*;

use std::sync::mpsc as std_mpsc;

use async_trait::async_trait;

use crate::asr::{ScriptedAsr, TranscriptSegment};
use crate::capture::synthetic::{Span, SyntheticCapture};
use crate::capture::{AudioFrame, CaptureSource, Channel, TARGET_SAMPLE_RATE};
use crate::vad::FakeVad;
use hiddengems_core::store::{CHANNEL_MICROPHONE, CHANNEL_REMOTE};

const EVENT: &str = "ev-test";

/// Audio on disk until it has text: crashes, failures, recovery.
mod kept_audio;
/// Stop does not cut off the last word.
mod last_words;
/// The restart/stop/control scenarios live in [`lifecycle`].
mod lifecycle;
/// Bad input from the ASR, diarizer, clock and capture side, and what resume keeps.
mod robustness;

fn piece(text: &str) -> TranscriptSegment {
    TranscriptSegment {
        text: text.to_owned(),
        start_ms: 0,
        end_ms: 0,
        confidence: None,
        words: Vec::new(),
    }
}

/// `bursts` speech bursts on `channel`: each burst (silence 512 ms, tone 640 ms,
/// silence 1440 ms) closes exactly one segment over [base + 312, base + 1152].
fn channel_input(bursts: usize, channel: Channel) -> ChannelInput {
    let mut script = Vec::new();
    let mut probabilities = Vec::new();
    for _ in 0..bursts {
        script.extend([
            Span::silence(512),
            Span::tone(640, 220.0),
            Span::silence(1440),
        ]);
        probabilities.extend([vec![0.05; 16], vec![0.9; 20], vec![0.05; 45]].concat());
    }
    ChannelInput::new(
        Box::new(
            SyntheticCapture::new(7)
                .with_channel(channel)
                .with_frame_samples(crate::vad::VAD_WINDOW_SAMPLES)
                .with_script(script),
        ),
        Box::new(FakeVad::scripted(probabilities)),
    )
}

fn fixed_config(event_id: &str, clock: Arc<FixedClock>) -> SessionConfig {
    let mut config = SessionConfig::new(event_id);
    config.clock = clock;
    config
}

/// A capture source driven frame-by-frame by the test over a channel (each `send`
/// is one 512-sample VAD window). It acknowledges a frame when the pump comes back for
/// the next one, not when it hands the frame over: only then is the frame processed, and
/// a pause / stop set after the ack applies to exactly the frames sent after it.
struct StepSource {
    channel: Channel,
    rx: std_mpsc::Receiver<Vec<f32>>,
    ack: tokio::sync::mpsc::UnboundedSender<u64>,
    emitted: u64,
}

impl StepSource {
    /// `(frame sender, source, ack receiver)` — the ack carries the cumulative
    /// processed sample count, starting with 0 before the first frame.
    fn channel_end(
        channel: Channel,
    ) -> (
        std_mpsc::Sender<Vec<f32>>,
        Self,
        tokio::sync::mpsc::UnboundedReceiver<u64>,
    ) {
        let (tx, rx) = std_mpsc::channel();
        let (ack_tx, ack_rx) = tokio::sync::mpsc::unbounded_channel();
        (
            tx,
            Self {
                channel,
                rx,
                ack: ack_tx,
                emitted: 0,
            },
            ack_rx,
        )
    }
}

impl CaptureSource for StepSource {
    fn channel(&self) -> Channel {
        self.channel
    }

    fn sample_rate(&self) -> u32 {
        TARGET_SAMPLE_RATE
    }

    fn next_frame(&mut self) -> Option<crate::error::Result<AudioFrame>> {
        let _ = self.ack.send(self.emitted);
        let samples = match self.rx.recv() {
            Ok(samples) => samples,
            Err(_) => return None, // sender dropped: end of stream
        };
        let frame = AudioFrame {
            channel: self.channel,
            sample_rate: TARGET_SAMPLE_RATE,
            start_ms: self.emitted * 1000 / u64::from(TARGET_SAMPLE_RATE),
            samples,
        };
        self.emitted += frame.samples.len() as u64;
        Some(Ok(frame))
    }
}

/// A reusable transcribe gate: each call consumes one permit; without one the call
/// waits (deterministic crash/lag injection without sleeps).
#[derive(Default)]
struct Gate {
    permits: std::sync::Mutex<usize>,
    notify: tokio::sync::Notify,
}

impl Gate {
    fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Makes one pending (or next) call proceed.
    fn grant(&self, count: usize) {
        if let Ok(mut permits) = self.permits.lock() {
            *permits += count;
        }
        self.notify.notify_one();
    }

    async fn wait(&self) {
        loop {
            {
                let mut permits = self
                    .permits
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if *permits > 0 {
                    *permits -= 1;
                    return;
                }
            }
            self.notify.notified().await;
        }
    }
}

/// An ASR double that notifies every call and blocks until the gate grants a
/// permit — deterministic crash/lag injection without sleeps.
struct GatedAsr {
    inner: ScriptedAsr,
    gate: Arc<Gate>,
    calls: tokio::sync::mpsc::Sender<usize>,
}

#[async_trait]
impl AsrProvider for GatedAsr {
    fn id(&self) -> String {
        self.inner.id()
    }

    async fn transcribe(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        lang_hint: Option<&str>,
    ) -> crate::error::Result<Vec<TranscriptSegment>> {
        let _ = self.calls.send(pcm.len()).await;
        self.gate.wait().await;
        self.inner.transcribe(pcm, sample_rate, lang_hint).await
    }
}

/// The scripted end-to-end: SyntheticCapture -> FakeVad -> ScriptedAsr persists
/// segments, the running transcript snapshot and the savings ledger; the event is
/// finalized; the unified FTS finds the spoken phrase; the A3 prompt strings exist.
#[tokio::test]
async fn the_scripted_session_persists_segments_transcript_and_ledger() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let clock = Arc::new(FixedClock::new(1_000));
    let asr = Arc::new(ScriptedAsr::with_finals(vec![
        vec![piece("one")],
        vec![piece("two")],
        vec![piece("three")],
    ]));
    let config = fixed_config(EVENT, clock.clone());
    let session = RecordingSession::start(
        config,
        store.clone(),
        asr,
        vec![channel_input(3, Channel::Microphone)],
    )
    .unwrap();
    assert_eq!(session.started_at(), 1_000);

    let summary = session.run().await.unwrap();
    assert_eq!(summary.event_id, EVENT);
    assert_eq!(summary.segments_persisted, 3);
    assert_eq!(summary.channels_ended, 1);
    assert!(summary.errors.is_empty(), "{summary:?}");
    assert_eq!(summary.transcript, "one two three");
    assert_eq!(summary.audio_ms, 3 * 840);
    assert_eq!(
        summary.ended_at, 1_000,
        "fixed clock: finalize reads it too"
    );

    // Segments: ordered on the event timeline, channel-first speakers.
    let segments = store.segments_of(EVENT).unwrap();
    assert_eq!(segments.len(), 3);
    for (index, segment) in segments.iter().enumerate() {
        let base = index as i64 * 2_592;
        assert_eq!(segment.start_ms, base + 312);
        assert_eq!(segment.end_ms, base + 1_152);
        assert_eq!(segment.channel, CHANNEL_MICROPHONE);
        assert_eq!(segment.speaker, CHANNEL_MICROPHONE);
        assert_eq!(segment.text, ["one", "two", "three"][index]);
    }

    // The transcript snapshot was rewritten in place (one row).
    let transcripts = store.transcripts_of(EVENT).unwrap();
    assert_eq!(transcripts.len(), 1);
    assert_eq!(transcripts[0].transcript, "one two three");
    assert_eq!(transcripts[0].timestamp, 1_000);

    // The savings ledger: chars("one two three") = 13 -> ceil(13/4) = 4 tokens.
    let savings = store
        .kv_get(crate::session::ledger::SAVINGS_KEY)
        .unwrap()
        .unwrap();
    assert_eq!(savings["input_tokens"], 4);
    assert_eq!(savings["audio_ms"], 3 * 840);

    // The event is finalized (ended_at >= started_at per schema).
    let event = store.event(EVENT).unwrap().unwrap();
    assert_eq!(event.ended_at, Some(1_000));

    // AUD-5 x AUD-6: the unified FTS finds the spoken phrase.
    let kinds: Vec<String> = store
        .search_everything("three", 5)
        .unwrap()
        .into_iter()
        .map(|hit| hit.kind)
        .collect();
    assert!(kinds.contains(&"transcript".to_owned()), "{kinds:?}");

    // The A3 CLI prompt strings exist for pause / meeting end.
    assert!(!PAUSE_RESUME_HINT.is_empty());
    assert!(!MEETING_ENDED_HINT.is_empty());
}

/// Two channels share one event timeline and attribute by capture channel.
#[tokio::test]
async fn two_channel_sessions_label_by_channel_and_share_one_timeline() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let asr = Arc::new(ScriptedAsr::with_finals(vec![
        vec![piece("mic one")],
        vec![piece("mic two")],
        vec![piece("remote one")],
    ]));
    let session = RecordingSession::start(
        fixed_config(EVENT, Arc::new(FixedClock::new(0))),
        store.clone(),
        asr,
        vec![
            channel_input(2, Channel::Microphone),
            channel_input(1, Channel::Remote),
        ],
    )
    .unwrap();
    let summary = session.run().await.unwrap();
    assert_eq!(summary.segments_persisted, 3);
    assert_eq!(summary.channels_ended, 2, "both channels ended");

    let segments = store.segments_of(EVENT).unwrap();
    assert_eq!(segments.len(), 3);
    let microphones: Vec<_> = segments
        .iter()
        .filter(|s| s.channel == CHANNEL_MICROPHONE)
        .collect();
    let remotes: Vec<_> = segments
        .iter()
        .filter(|s| s.channel == CHANNEL_REMOTE)
        .collect();
    assert_eq!(microphones.len(), 2);
    assert_eq!(remotes.len(), 1);
    // Concurrent channels overlap on one timeline (both start at the event start).
    assert_eq!(remotes[0].start_ms, 312);
    assert_eq!(microphones[0].start_ms, 312);
    assert_eq!(microphones[1].start_ms, 2_592 + 312);
}

/// An ASR failure records an error and persists the segment with empty text — the
/// session (and the audio) survive a broken backend.
#[tokio::test]
async fn an_asr_failure_is_recorded_and_the_session_survives() {
    struct FailingAsr;
    #[async_trait]
    impl AsrProvider for FailingAsr {
        fn id(&self) -> String {
            "failing/asr".into()
        }
        async fn transcribe(
            &self,
            _pcm: &[f32],
            _sample_rate: u32,
            _lang_hint: Option<&str>,
        ) -> crate::error::Result<Vec<TranscriptSegment>> {
            Err(crate::error::AsrError::Runtime("backend gone".into()).into())
        }
    }

    let store = Arc::new(Store::open_in_memory().unwrap());
    let session = RecordingSession::start(
        fixed_config(EVENT, Arc::new(FixedClock::new(0))),
        store.clone(),
        Arc::new(FailingAsr),
        vec![channel_input(1, Channel::Microphone)],
    )
    .unwrap();
    let summary = session.run().await.unwrap();
    assert_eq!(summary.segments_persisted, 1, "the segment still persists");
    assert_eq!(summary.transcript, "", "no text was produced");
    assert!(
        summary
            .errors
            .iter()
            .any(|error| error.contains("backend gone")),
        "{summary:?}"
    );
    assert_eq!(store.segments_of(EVENT).unwrap()[0].text, "");
    assert!(store.transcripts_of(EVENT).unwrap().is_empty());
    // Nothing was transcribed, so nothing was saved: the key was never created.
    assert_eq!(
        store.kv_get(crate::session::ledger::SAVINGS_KEY).unwrap(),
        None
    );
}
