//! The restart/control lifecycle scenarios: crash + resume on the WAL store,
//! slow transcription, pause/resume and stop boundaries, and the
//! start/resume guards. The fixtures (scripted sources, the permit-gated ASR
//! double, [`wait_frames`]) come from the parent [`super`] module.

use super::*;

/// Waits until the pump has processed `frames` frames (bounded wait, no sleeps): the
/// ack carries the cumulative processed sample count.
async fn wait_frames(ack: &mut tokio::sync::mpsc::UnboundedReceiver<u64>, frames: u64) {
    let target = frames * crate::vad::VAD_WINDOW_SAMPLES as u64;
    loop {
        let count = tokio::time::timeout(std::time::Duration::from_secs(2), ack.recv())
            .await
            .expect("the pump kept pulling frames")
            .expect("the ack channel closed");
        if count >= target {
            return;
        }
    }
}

/// The crash path: aborting the run future mid-session (the receiver disappears and
/// the pumps wind down) leaves the committed segments and the partial snapshot in
/// the WAL store; a fresh `Store::open` sees them; `resume` continues the same
/// event_id and timeline and finalizes.
#[tokio::test]
async fn a_crash_mid_session_leaves_a_resumable_partial_event() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let store = Arc::new(Store::open(&path).unwrap());
    let clock = Arc::new(FixedClock::new(1_000));
    let gate = Gate::shared();
    let (call_tx, mut call_rx) = tokio::sync::mpsc::channel::<usize>(16);
    let asr = Arc::new(GatedAsr {
        inner: ScriptedAsr::with_finals(vec![vec![piece("first")], vec![piece("second")]]),
        gate: Arc::clone(&gate),
        calls: call_tx,
    });
    let session = RecordingSession::start(
        fixed_config(EVENT, clock.clone()),
        store.clone(),
        asr,
        vec![channel_input(2, Channel::Microphone)],
    )
    .unwrap();
    let run = tokio::spawn(session.run());

    // First ASR call: the manager holds segment one, gated.
    tokio::time::timeout(std::time::Duration::from_secs(2), call_rx.recv())
        .await
        .expect("first ASR call")
        .unwrap();
    gate.grant(1); // segment one transcribes and persists
    // Second call notification implies segment one is committed (processing is
    // strictly sequential), while segment two stays gated (no permit granted).
    tokio::time::timeout(std::time::Duration::from_secs(2), call_rx.recv())
        .await
        .expect("second ASR call")
        .unwrap();

    // Crash: drop the run future.
    run.abort();
    drop(store);

    // Reopen: the committed state survived (WAL), nothing else was fabricated.
    let store = Arc::new(Store::open(&path).unwrap());
    let segments = store.segments_of(EVENT).unwrap();
    assert_eq!(segments.len(), 1, "exactly the committed segment");
    assert_eq!(segments[0].text, "first");
    assert_eq!(store.transcripts_of(EVENT).unwrap()[0].transcript, "first");
    assert_eq!(store.event(EVENT).unwrap().unwrap().ended_at, None);

    // Resume: same event_id, timeline continues after the stored segments.
    clock.advance(500);
    let asr = Arc::new(ScriptedAsr::with_finals(vec![vec![piece("second")]]));
    let session = RecordingSession::resume(
        fixed_config(EVENT, clock.clone()),
        store.clone(),
        asr,
        vec![channel_input(1, Channel::Microphone)],
    )
    .unwrap();
    assert_eq!(
        session.started_at(),
        1_000,
        "resume anchors the original start"
    );
    let summary = session.run().await.unwrap();
    assert_eq!(summary.segments_persisted, 1);
    assert_eq!(summary.transcript, "first second");

    let segments = store.segments_of(EVENT).unwrap();
    assert_eq!(segments.len(), 2);
    assert!(
        segments[1].start_ms >= segments[0].end_ms,
        "resumed segment continues the timeline: {:?}",
        segments
    );
    assert_eq!(segments[1].end_ms, 1_152 + 1_152);
    assert_eq!(summary.ended_at, 1_500);
    assert_eq!(store.event(EVENT).unwrap().unwrap().ended_at, Some(1_500));
}

/// A capture source that reports when its stream has been read to the end.
struct Drained {
    inner: Box<dyn CaptureSource>,
    done: Option<tokio::sync::oneshot::Sender<()>>,
}

impl CaptureSource for Drained {
    fn channel(&self) -> Channel {
        self.inner.channel()
    }
    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }
    fn next_frame(&mut self) -> Option<crate::error::Result<AudioFrame>> {
        let frame = self.inner.next_frame();
        if frame.is_none()
            && let Some(done) = self.done.take()
        {
            let _ = done.send(());
        }
        frame
    }
}

/// Transcription that falls behind must not hold up the microphone: the device keeps
/// delivering, and whatever is not read in time is lost.
#[tokio::test]
async fn slow_transcription_never_stalls_capture() {
    const BURSTS: usize = 70;
    let store = Arc::new(Store::open_in_memory().unwrap());
    let gate = Gate::shared();
    let (calls, _call_rx) = tokio::sync::mpsc::channel(2 * BURSTS);
    let asr = Arc::new(GatedAsr {
        inner: ScriptedAsr::with_finals(vec![vec![piece("x")]; BURSTS]),
        gate: Arc::clone(&gate),
        calls,
    });
    let (done, drained) = tokio::sync::oneshot::channel();
    let mut input = channel_input(BURSTS, Channel::Microphone);
    input.source = Box::new(Drained {
        inner: input.source,
        done: Some(done),
    });
    let config = fixed_config(EVENT, Arc::new(FixedClock::new(0)));
    let session = RecordingSession::start(config, store, asr, vec![input]).unwrap();
    let run = tokio::spawn(session.run());

    tokio::time::timeout(std::time::Duration::from_secs(5), drained)
        .await
        .expect("the stream is read to its end while no transcription finishes")
        .unwrap();
    gate.grant(BURSTS);
    let summary = run.await.unwrap().unwrap();
    assert_eq!(summary.segments_persisted, BURSTS, "nothing is dropped");
    assert!(summary.errors.is_empty());
}

/// Pause flushes the open segment at a clean boundary, discards audio while paused,
/// and resume continues the same shared timeline (offsets keep advancing).
#[tokio::test]
async fn pause_flushes_the_open_segment_and_discards_until_resume() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let asr = Arc::new(ScriptedAsr::with_finals(vec![
        vec![piece("first burst")],
        vec![piece("flushed at pause")],
        vec![piece("after pause")],
    ]));
    let (tx, mic, mut ack) = StepSource::channel_end(Channel::Microphone);
    let vad = FakeVad::scripted(
        // [16 quiet, 20 voiced, 45 quiet] twice: burst 1 plays it whole (closing
        // naturally), burst 2's head consumes the tail (speech, never closed); the
        // pause resets the VAD, so the post-resume burst replays the pattern from
        // index 0 and closes. Discarded frames call no probabilities.
        [
            vec![0.05; 16],
            vec![0.9; 20],
            vec![0.05; 45],
            vec![0.05; 16],
            vec![0.9; 20],
        ]
        .concat(),
    );
    let session = RecordingSession::start(
        fixed_config(EVENT, Arc::new(FixedClock::new(0))),
        store.clone(),
        asr,
        vec![ChannelInput::new(Box::new(mic), Box::new(vad))],
    )
    .unwrap();
    let control = session.control();
    let run = tokio::spawn(session.run());

    let window = || vec![0.0f32; crate::vad::VAD_WINDOW_SAMPLES];
    let send = |count: usize| {
        for _ in 0..count {
            tx.send(window()).unwrap();
        }
    };
    // Burst 1 (81 windows): closes naturally at [312, 1152].
    send(16 + 20 + 45);
    wait_frames(&mut ack, 81).await;
    // Burst 2 head (36 windows): speech, segment open, no trailing silence yet.
    send(16 + 20);
    wait_frames(&mut ack, 81 + 36).await;
    // The pump now blocks on the next frame: pause is observed exactly here.
    control.pause();
    send(1); // discarded (still a frame boundary: the clock advances by 32 ms)
    wait_frames(&mut ack, 81 + 36 + 1).await;
    control.resume();
    send(16 + 20 + 45); // burst 2 tail: opens, closes naturally
    drop(tx); // end of stream

    let summary = run.await.unwrap().unwrap();
    assert_eq!(summary.segments_persisted, 3);
    let segments = store.segments_of(EVENT).unwrap();
    assert_eq!(segments.len(), 3);
    assert_eq!(segments[0].start_ms, 312);
    assert_eq!(segments[0].end_ms, 1_152);
    assert_eq!(segments[0].text, "first burst");
    // Segment 2 was flushed by the pause at its last voiced frame (3744 ms), not
    // by 800 ms of silence — the pause boundary is clean.
    assert_eq!(segments[1].start_ms, 81 * 32 + 16 * 32 - 200);
    assert_eq!(segments[1].end_ms, 117 * 32);
    assert_eq!(segments[1].text, "flushed at pause");
    // Segment 3 continues the shared timeline (the discarded frame advanced the
    // clock; onset at (118+16)*32 ms with the 200 ms prefill backoff).
    assert_eq!(segments[2].start_ms, 118 * 32 + 16 * 32 - 200);
    assert_eq!(segments[2].end_ms, 118 * 32 + 16 * 32 + 20 * 32);
    assert_eq!(segments[2].text, "after pause");
}

/// Stop requests flush and finalize at the next frame boundary; the summary reports
/// the ended channel and the store keeps everything committed.
#[tokio::test]
async fn stopping_flushes_and_finalizes() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let asr = Arc::new(ScriptedAsr::with_finals(vec![
        vec![piece("first")],
        vec![piece("flushed")],
    ]));
    let (tx, mic, mut ack) = StepSource::channel_end(Channel::Microphone);
    let vad = FakeVad::scripted(
        [
            vec![0.05; 16],
            vec![0.9; 20],
            vec![0.05; 45], // burst 1 closes
            vec![0.05; 16],
            vec![0.9; 20], // burst 2 speech, open when stop is requested
        ]
        .concat(),
    );
    let session = RecordingSession::start(
        fixed_config(EVENT, Arc::new(FixedClock::new(0))),
        store.clone(),
        asr,
        vec![ChannelInput::new(Box::new(mic), Box::new(vad))],
    )
    .unwrap();
    let control = session.control();
    let run = tokio::spawn(session.run());

    let window = || vec![0.0f32; crate::vad::VAD_WINDOW_SAMPLES];
    let send = |count: usize| {
        for _ in 0..count {
            tx.send(window()).unwrap();
        }
    };
    send(16 + 20 + 45); // burst 1 closes naturally
    wait_frames(&mut ack, 81).await;
    send(16 + 20); // burst 2: segment open
    wait_frames(&mut ack, 81 + 36).await;
    // The pump blocks on the next frame: stop is observed exactly here. It flushes
    // the open segment at this boundary, and the extra frame confirms delivery.
    control.stop();
    send(1);

    let summary = run.await.unwrap().unwrap();
    assert_eq!(summary.channels_ended, 1);
    assert_eq!(
        summary.segments_persisted, 2,
        "stop flushed the open segment"
    );
    assert_eq!(store.segments_of(EVENT).unwrap()[1].text, "flushed");
    assert_eq!(store.event(EVENT).unwrap().unwrap().ended_at, Some(0));
}

/// The guards: `start` refuses an existing event, `resume` refuses a missing one,
/// and misconfigured sessions are rejected before any thread spawns.
#[tokio::test]
async fn start_and_resume_guards_reject_misconfiguration() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let asr = Arc::new(ScriptedAsr::default());
    let clock = || Arc::new(FixedClock::new(0));
    let mic = || vec![channel_input(1, Channel::Microphone)];

    RecordingSession::start(
        fixed_config(EVENT, clock()),
        store.clone(),
        asr.clone(),
        mic(),
    )
    .unwrap()
    .run()
    .await
    .unwrap();

    let error = RecordingSession::start(
        fixed_config(EVENT, clock()),
        store.clone(),
        asr.clone(),
        mic(),
    )
    .map(|_| ())
    .unwrap_err();
    assert!(error.to_string().contains("resume"), "{error}");

    let error = RecordingSession::resume(
        fixed_config("missing-event", clock()),
        store.clone(),
        asr.clone(),
        mic(),
    )
    .map(|_| ())
    .unwrap_err();
    assert!(error.to_string().contains("start a session"), "{error}");

    let error = RecordingSession::start(
        fixed_config(EVENT, clock()),
        store.clone(),
        asr.clone(),
        Vec::new(),
    )
    .map(|_| ())
    .unwrap_err();
    assert!(error.to_string().contains("capture channel"), "{error}");

    let error = RecordingSession::start(
        fixed_config(EVENT, clock()),
        store.clone(),
        asr.clone(),
        vec![
            channel_input(1, Channel::Microphone),
            channel_input(1, Channel::Microphone),
        ],
    )
    .map(|_| ())
    .unwrap_err();
    assert!(error.to_string().contains("duplicate"), "{error}");

    let error =
        RecordingSession::start(fixed_config("", clock()), store.clone(), asr.clone(), mic())
            .map(|_| ())
            .unwrap_err();
    assert!(error.to_string().contains("event_id"), "{error}");

    // The VAD and whisper would take 48 kHz samples for slowed-down 16 kHz audio.
    let raw = SyntheticCapture::new(1).with_sample_rate(48_000);
    let input = ChannelInput::new(Box::new(raw), Box::new(FakeVad::constant(0.0)));
    let error = RecordingSession::start(fixed_config("new", clock()), store, asr, vec![input])
        .map(|_| ())
        .unwrap_err();
    assert!(error.to_string().contains("48000"), "{error}");
}
