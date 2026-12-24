//! What a session survives and what it must not lose: failing or misbehaving
//! diarizer, ASR, clock and capture threads; atomic appends; the state a resumed event
//! keeps; audio shorter than one VAD window at a boundary.

use std::sync::Mutex;

use super::*;
use crate::diarize::{Diarizer, SpeakerEmbedder};
use crate::session::ledger::SAVINGS_KEY;

/// Runs one session over `inputs` to its end, new or resumed.
async fn record(
    store: &Arc<Store>,
    config: SessionConfig,
    asr: Arc<dyn AsrProvider>,
    inputs: Vec<ChannelInput>,
) -> SessionSummary {
    let open = if store.event(EVENT).unwrap().is_some() {
        RecordingSession::resume
    } else {
        RecordingSession::start
    };
    let session = open(config, store.clone(), asr, inputs).unwrap();
    session.run().await.unwrap()
}

fn config_at(now_ms: i64) -> SessionConfig {
    fixed_config(EVENT, Arc::new(FixedClock::new(now_ms)))
}

fn scripted(texts: &[&str]) -> Arc<ScriptedAsr> {
    Arc::new(ScriptedAsr::with_finals(
        texts.iter().map(|text| vec![piece(text)]).collect(),
    ))
}

/// An ASR double during whose call the event disappears from the store.
struct DeletingAsr(Arc<Store>);

#[async_trait]
impl AsrProvider for DeletingAsr {
    fn id(&self) -> String {
        "deleting/test-double".into()
    }
    async fn transcribe(
        &self,
        _pcm: &[f32],
        _sample_rate: u32,
        _lang_hint: Option<&str>,
    ) -> crate::error::Result<Vec<TranscriptSegment>> {
        self.0.delete_event(EVENT).unwrap();
        Ok(vec![piece("lost")])
    }
}

/// A segment that cannot be stored ends the session with an error instead of recording
/// on without persistence. (That the append is atomic is tested with the store.)
#[tokio::test]
async fn a_store_error_ends_the_session() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let session = RecordingSession::start(
        config_at(0),
        store.clone(),
        Arc::new(DeletingAsr(store.clone())),
        vec![channel_input(1, Channel::Microphone)],
    )
    .unwrap();
    let error = session.run().await.unwrap_err();
    assert!(matches!(error, Error::Store(_)), "{error:?}");
}

#[tokio::test]
async fn resuming_reopens_the_event_and_continues_its_transcript() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mic = || vec![channel_input(1, Channel::Microphone)];
    record(&store, config_at(1_000), scripted(&["one"]), mic()).await;

    let session =
        RecordingSession::resume(config_at(2_000), store.clone(), scripted(&["two"]), mic())
            .unwrap();
    assert_eq!(
        store.event(EVENT).unwrap().unwrap().ended_at,
        None,
        "a crash from here on must look like an unfinished session"
    );
    session.run().await.unwrap();

    assert_eq!(store.event(EVENT).unwrap().unwrap().ended_at, Some(2_000));
    let rows = store.transcripts_of(EVENT).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].transcript, "one two");
}

#[tokio::test]
async fn resumed_channels_continue_from_one_shared_offset() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let inputs = |mic_bursts| {
        vec![
            channel_input(mic_bursts, Channel::Microphone),
            channel_input(1, Channel::Remote),
        ]
    };
    record(&store, config_at(0), scripted(&[]), inputs(2)).await;
    let latest = store.segments_of(EVENT).unwrap().last().unwrap().end_ms;
    record(&store, config_at(0), scripted(&[]), inputs(1)).await;

    // Both devices restarted together, so their equal scripts must line up again.
    let resumed: Vec<_> = store
        .segments_of(EVENT)
        .unwrap()
        .into_iter()
        .filter(|row| row.start_ms >= latest)
        .map(|row| row.start_ms)
        .collect();
    assert_eq!(resumed, [latest + 312, latest + 312]);
}

#[tokio::test]
async fn a_clock_that_moved_backwards_still_finalizes() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mic = || vec![channel_input(1, Channel::Microphone)];
    record(&store, config_at(1_000), scripted(&[]), mic()).await;
    let summary = record(&store, config_at(400), scripted(&[]), mic()).await;
    assert_eq!(summary.ended_at, 1_000);
    assert_eq!(store.event(EVENT).unwrap().unwrap().ended_at, Some(1_000));
}

#[tokio::test]
async fn confidences_off_the_scale_are_ignored() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let pieces = [87.0, f32::NAN, -0.3, 0.5]
        .map(|confidence| TranscriptSegment {
            confidence: Some(confidence),
            ..piece("word")
        })
        .to_vec();
    let asr = Arc::new(ScriptedAsr::with_finals(vec![pieces]));
    let mic = vec![channel_input(1, Channel::Microphone)];
    record(&store, config_at(0), asr, mic).await;
    assert_eq!(store.segments_of(EVENT).unwrap()[0].confidence, Some(0.5));
}

#[tokio::test]
async fn a_broken_diarizer_falls_back_to_the_channel_label() {
    struct Broken;
    impl SpeakerEmbedder for Broken {
        fn id(&self) -> String {
            "broken/embedder@192".into()
        }
        fn embed(&self, _pcm: &[f32], _sample_rate: u32) -> crate::error::Result<Vec<f32>> {
            Err(crate::error::DiarizeError::Runtime("no voice".into()).into())
        }
    }
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut config = config_at(0);
    config.diarizer = Arc::new(Diarizer::with_embedder(Arc::new(Broken), Vec::new()));
    let mic = vec![channel_input(1, Channel::Microphone)];
    let summary = record(&store, config, scripted(&["kept"]), mic).await;
    assert!(summary.errors[0].contains("no voice"), "{summary:?}");
    let segment = store.segments_of(EVENT).unwrap().remove(0);
    assert_eq!(segment.speaker, CHANNEL_MICROPHONE);
    assert_eq!(segment.text, "kept");
}

#[tokio::test]
async fn a_panicking_capture_thread_is_reported() {
    struct Panicking;
    impl CaptureSource for Panicking {
        fn channel(&self) -> Channel {
            Channel::Remote
        }
        fn sample_rate(&self) -> u32 {
            TARGET_SAMPLE_RATE
        }
        fn next_frame(&mut self) -> Option<crate::error::Result<AudioFrame>> {
            panic!("driver bug")
        }
    }
    let store = Arc::new(Store::open_in_memory().unwrap());
    let inputs = vec![
        channel_input(1, Channel::Microphone),
        ChannelInput::new(Box::new(Panicking), Box::new(FakeVad::constant(0.0))),
    ];
    let summary = record(&store, config_at(0), scripted(&["kept"]), inputs).await;
    assert_eq!(summary.errors.len(), 1, "{summary:?}");
    assert!(summary.errors[0].contains("Remote"), "{summary:?}");
    assert!(summary.errors[0].contains("driver bug"), "{summary:?}");
    assert_eq!(summary.channels_ended, 2);
    assert_eq!(summary.segments_persisted, 1, "the other channel goes on");
}

/// An ASR double that keeps the audio it was given.
#[derive(Default)]
struct KeepingAsr {
    heard: Mutex<Vec<Vec<f32>>>,
    remote: bool,
}

#[async_trait]
impl AsrProvider for KeepingAsr {
    fn id(&self) -> String {
        "keeping/test-double".into()
    }
    fn is_local(&self) -> bool {
        !self.remote
    }
    async fn transcribe(
        &self,
        pcm: &[f32],
        _sample_rate: u32,
        _lang_hint: Option<&str>,
    ) -> crate::error::Result<Vec<TranscriptSegment>> {
        self.heard.lock().unwrap().push(pcm.to_vec());
        Ok(Vec::new())
    }
}

/// Audio short of a full VAD window at the end of the stream is speech like any other;
/// the segment ends with the audio, not with the padding it is scored with.
#[tokio::test]
async fn the_last_partial_window_is_kept() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let (tx, source, _ack) = StepSource::channel_end(Channel::Microphone);
    tx.send(vec![0.1; 512 + 160]).unwrap();
    drop(tx);
    let input = ChannelInput::new(Box::new(source), Box::new(FakeVad::constant(0.9)));
    let asr = Arc::new(KeepingAsr::default());
    record(&store, config_at(0), asr.clone(), vec![input]).await;
    assert_eq!(*asr.heard.lock().unwrap(), [vec![0.1; 512 + 160]]);
    assert_eq!(store.segments_of(EVENT).unwrap()[0].end_ms, 42);
}

/// A pause in the middle of a window keeps what came before it, keeps the clock right,
/// and lets nothing said during the pause into the next segment's prefill.
#[tokio::test]
async fn a_pause_inside_a_window_loses_and_leaks_nothing() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let (tx, source, mut ack) = StepSource::channel_end(Channel::Microphone);
    let input = ChannelInput::new(Box::new(source), Box::new(FakeVad::constant(0.9)));
    let asr = Arc::new(KeepingAsr::default());
    let session =
        RecordingSession::start(config_at(0), store.clone(), asr.clone(), vec![input]).unwrap();
    let control = session.control();
    let run = tokio::spawn(session.run());

    let mut total = 0;
    assert_eq!(ack.recv().await, Some(total));
    let mut send = async |value: f32, count: usize| {
        tx.send(vec![value; count]).unwrap();
        total += count as u64;
        assert_eq!(ack.recv().await, Some(total));
    };
    send(0.1, 256).await;
    control.pause();
    send(0.9, 640).await;
    control.resume();
    send(0.3, 512).await;
    drop(tx);
    run.await.unwrap().unwrap();

    let heard = asr.heard.lock().unwrap().concat();
    assert!(
        !heard.contains(&0.9),
        "audio from the pause was transcribed"
    );
    assert_eq!(heard.iter().filter(|s| **s == 0.1).count(), 256);
    let last = store.segments_of(EVENT).unwrap().pop().unwrap();
    assert_eq!(last.end_ms, (256 + 640 + 512) / 16, "clock kept");
}

#[tokio::test]
async fn savings_count_all_locally_processed_audio_and_no_uploads() {
    for (remote, expected) in [(false, Some(840)), (true, None)] {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let asr = Arc::new(KeepingAsr {
            remote,
            ..Default::default()
        });
        let mic = vec![channel_input(1, Channel::Microphone)];
        record(&store, config_at(0), asr, mic).await;
        let audio_ms = store
            .kv_get(SAVINGS_KEY)
            .unwrap()
            .map(|value| value["audio_ms"].as_u64().unwrap());
        assert_eq!(audio_ms, expected, "remote: {remote}");
    }
}

/// Another `hgem` writing for longer than the 5 s SQLite itself waits used to end the
/// recording.
#[tokio::test]
#[ignore = "waits out the 5 s SQLite lock timeout"]
async fn a_long_locked_index_does_not_end_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.db");
    let store = Arc::new(Store::open(&path).unwrap());
    let other = Store::open(&path).unwrap();
    let session = RecordingSession::start(
        config_at(0),
        store.clone(),
        scripted(&["kept"]),
        vec![channel_input(1, Channel::Microphone)],
    )
    .unwrap();
    let (locked, is_locked) = std_mpsc::channel();
    let writer = std::thread::spawn(move || {
        other.update_kv("other", |_| {
            locked.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5_500));
        })
    });
    is_locked.recv().unwrap();
    let summary = session.run().await.unwrap();
    writer.join().unwrap().unwrap();
    assert_eq!(summary.transcript, "kept");
    assert_eq!(store.segments_of(EVENT).unwrap().len(), 1);
}
