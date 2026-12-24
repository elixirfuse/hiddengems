//! Closed segments stay on disk until their text is stored, no longer and no shorter.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::*;
use crate::session::{Recovered, discard_audio, meetings_with_audio, recover};

/// What a running recording says about it.
mod progress;
/// Nobody waits long for a server after Stop.
mod stop;

fn keeping(root: &Path) -> SessionConfig {
    let mut config = fixed_config(EVENT, Arc::new(FixedClock::new(1_000)));
    config.keep_audio_in = Some(root.to_owned());
    config
}

fn files(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root.join(EVENT)) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some())
        .collect();
    files.sort();
    files
}

fn texts(store: &Store) -> Vec<(i64, String)> {
    let rows = store.segments_of(EVENT).unwrap();
    rows.into_iter()
        .map(|row| (row.start_ms, row.text))
        .collect()
}

/// Answers with the texts in turn; an empty one is a failure.
struct Flaky {
    texts: Vec<&'static str>,
    calls: AtomicUsize,
    samples: std::sync::Mutex<Vec<Vec<f32>>>,
}

fn flaky(texts: &[&'static str]) -> Arc<Flaky> {
    Arc::new(Flaky {
        texts: texts.to_vec(),
        calls: AtomicUsize::new(0),
        samples: Default::default(),
    })
}

#[async_trait]
impl AsrProvider for Flaky {
    fn id(&self) -> String {
        "flaky/test-double".into()
    }
    async fn transcribe(
        &self,
        pcm: &[f32],
        _sample_rate: u32,
        _lang_hint: Option<&str>,
    ) -> crate::error::Result<Vec<TranscriptSegment>> {
        self.samples.lock().unwrap().push(pcm.to_vec());
        match self.texts[self.calls.fetch_add(1, Ordering::SeqCst)] {
            "" => Err(crate::error::AsrError::Runtime("server gone".into()).into()),
            text => Ok(vec![piece(text)]),
        }
    }
}

/// Tries until `check` has something, but not for ever.
async fn soon<T>(what: &str, mut check: impl AsyncFnMut() -> Option<T>) -> T {
    for _ in 0..2_000 {
        if let Some(found) = check().await {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    panic!("never happened: {what}");
}

async fn run(store: &Arc<Store>, root: &Path, asr: Arc<Flaky>, bursts: usize) -> SessionSummary {
    let mic = vec![channel_input(bursts, Channel::Microphone)];
    let session = RecordingSession::start(keeping(root), store.clone(), asr, mic).unwrap();
    session.run().await.unwrap()
}

async fn again(store: &Arc<Store>, root: &Path, asr: &Flaky) -> Recovered {
    recover(store, asr, root, EVENT, None, false, || true)
        .await
        .unwrap()
}

#[tokio::test]
async fn what_a_crash_left_waiting_is_transcribed_later() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("audio");
    let store = Arc::new(Store::open_in_memory().unwrap());
    let gate = Gate::shared();
    let (calls, mut called) = tokio::sync::mpsc::channel(16);
    let asr = Arc::new(GatedAsr {
        inner: ScriptedAsr::with_finals(vec![vec![piece("one")]]),
        gate: Arc::clone(&gate),
        calls,
    });
    let mic = vec![channel_input(3, Channel::Microphone)];
    let session = RecordingSession::start(keeping(&root), store.clone(), asr, mic).unwrap();
    let running = tokio::spawn(session.run());
    called.recv().await.unwrap();
    gate.grant(1);
    called.recv().await.unwrap();
    // The second is with the model now, and the third in the queue or about to be.
    soon("two files", async || {
        (files(&root).len() == 2).then_some(())
    })
    .await;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(&root.join(EVENT)), 0o700);
        assert_eq!(mode(&files(&root)[0]), 0o600);
    }
    let other = flaky(&[]);
    assert_eq!(again(&store, &root, &other).await, Recovered::default());
    assert_eq!(files(&root).len(), 2, "a running meeting is left alone");

    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());
    std::fs::write(root.join(EVENT).join("half.part"), b"RIFF").unwrap();
    let asr = flaky(&["two", "three"]);
    // The capture thread lets go of the folder a moment after the session.
    let recovered = soon("recovery", async || {
        let recovered = again(&store, &root, &asr).await;
        (recovered != Recovered::default()).then_some(recovered)
    })
    .await;
    assert_eq!((recovered.with_words, recovered.waiting), (2, 0));
    let expected = [(312, "one"), (2_904, "two"), (5_496, "three")];
    assert_eq!(
        texts(&store),
        expected.map(|(at, text)| (at, text.to_owned()))
    );
    assert_eq!(
        store.transcripts_of(EVENT).unwrap()[0].transcript,
        "one two three"
    );
    let samples = asr.samples.lock().unwrap();
    assert_eq!(samples[0].len(), 840 * 16);
    assert!(samples[0].iter().any(|sample| sample.abs() > 0.1), "sound");
    assert!(meetings_with_audio(&root).unwrap().is_empty());
}

#[tokio::test]
async fn a_failed_segment_waits_and_takes_its_place_later() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let summary = run(&store, dir.path(), flaky(&["one", "", "three"]), 3).await;
    assert_eq!(
        (summary.segments_persisted, summary.segments_waiting),
        (2, 1)
    );
    assert_eq!(summary.transcript, "one three");
    assert!(summary.errors[0].contains("server gone"));
    assert_eq!(meetings_with_audio(dir.path()).unwrap(), [EVENT]);

    // Still no server, as often as it takes: that is no reason to give up.
    let kept = files(dir.path());
    for _ in 0..5 {
        let recovered = again(&store, dir.path(), &flaky(&[""])).await;
        assert_eq!((recovered.with_words, recovered.waiting), (0, 1));
        assert_eq!(files(dir.path()), kept);
    }
    let stop = flaky(&[]);
    recover(&store, &*stop, dir.path(), EVENT, None, false, || false)
        .await
        .unwrap();
    assert_eq!(files(dir.path()), kept);

    again(&store, dir.path(), &flaky(&["two"])).await;
    assert_eq!(
        store.transcripts_of(EVENT).unwrap()[0].transcript,
        "one two three"
    );
    assert!(meetings_with_audio(dir.path()).unwrap().is_empty());
}

#[tokio::test]
async fn nothing_stays_of_a_meeting_that_went_well() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let summary = run(&store, dir.path(), flaky(&["one", "two"]), 2).await;
    assert_eq!(
        (summary.segments_persisted, summary.segments_waiting),
        (2, 0)
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// Leaves one failed segment behind and returns its file.
async fn one_waiting(store: &Arc<Store>, root: &Path) -> PathBuf {
    run(store, root, flaky(&[""]), 1).await;
    files(root).remove(0)
}

#[tokio::test]
async fn text_that_was_stored_before_the_crash_is_not_stored_twice() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let file = one_waiting(&store, dir.path()).await;
    let audio = std::fs::read(&file).unwrap();
    again(&store, dir.path(), &flaky(&["once"])).await;
    std::fs::create_dir(file.parent().unwrap()).unwrap();
    std::fs::write(&file, audio).unwrap();

    again(&store, dir.path(), &flaky(&[])).await;
    assert_eq!(texts(&store), [(312, "once".to_owned())]);
    assert!(files(dir.path()).is_empty());
}

/// whisper.cpp can take the whole program down. Without a limit, each launch would end so.
#[tokio::test]
async fn audio_that_ends_the_program_each_time_is_given_up() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    one_waiting(&store, dir.path()).await;
    for tries in 1..=3 {
        let gate = Gate::shared();
        let (calls, mut called) = tokio::sync::mpsc::channel(1);
        let inner = ScriptedAsr::default();
        let asr = GatedAsr { inner, gate, calls };
        let (db, root) = (store.clone(), dir.path().to_owned());
        let trying =
            tokio::spawn(
                async move { recover(&db, &asr, &root, EVENT, None, false, || true).await },
            );
        called.recv().await.unwrap();
        trying.abort();
        assert!(trying.await.unwrap_err().is_cancelled());
        let name = files(dir.path())[0].to_string_lossy().into_owned();
        assert!(name.ends_with(&format!("-{tries}.wav")), "{name}");
    }
    again(&store, dir.path(), &flaky(&[])).await;
    assert_eq!(texts(&store), [(312, String::new())]);
    assert!(files(dir.path()).is_empty());
}

#[tokio::test]
async fn deleting_a_meeting_takes_its_audio_along() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    one_waiting(&store, dir.path()).await;
    // Deleted by a program that knows nothing of the audio.
    store.delete_event(EVENT).unwrap();
    again(&store, dir.path(), &flaky(&[])).await;
    assert!(meetings_with_audio(dir.path()).unwrap().is_empty());

    one_waiting(&store, dir.path()).await;
    discard_audio(dir.path(), EVENT).unwrap();
    discard_audio(dir.path(), EVENT).unwrap();
    assert!(meetings_with_audio(dir.path()).unwrap().is_empty());
    for outside in ["..", "a/b", "/tmp", ""] {
        assert!(discard_audio(dir.path(), outside).is_err(), "{outside:?}");
    }
}

/// What is said after resuming must not claim the time of a segment without text.
#[tokio::test]
async fn a_resumed_meeting_goes_on_after_the_waiting_audio() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    one_waiting(&store, dir.path()).await;
    let mic = vec![channel_input(1, Channel::Microphone)];
    let session =
        RecordingSession::resume(keeping(dir.path()), store.clone(), flaky(&["two"]), mic);
    session.unwrap().run().await.unwrap();
    again(&store, dir.path(), &flaky(&["one"])).await;
    let expected = [(312, "one"), (1_152 + 312, "two")];
    assert_eq!(
        texts(&store),
        expected.map(|(at, text)| (at, text.to_owned()))
    );
}

/// A disk without room must not end the recording.
#[tokio::test]
async fn a_segment_that_cannot_be_kept_is_still_transcribed() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let (tx, source, _ack) = StepSource::channel_end(Channel::Microphone);
    let input = ChannelInput::new(Box::new(source), Box::new(FakeVad::constant(0.9)));
    let asr = flaky(&["heard"]);
    let session =
        RecordingSession::start(keeping(dir.path()), store.clone(), asr, vec![input]).unwrap();
    std::fs::remove_dir_all(dir.path().join(EVENT)).unwrap();
    tx.send(vec![0.1; 512]).unwrap();
    drop(tx);
    let summary = session.run().await.unwrap();
    assert_eq!(summary.transcript, "heard");
}

/// For the speakers, audio outlives its text, together with the time of each word.
#[tokio::test]
async fn audio_stays_for_the_speakers_until_that_is_turned_off() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("audio");
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut config = keeping(&root);
    config.keep_for_speakers = true;
    let mic = vec![channel_input(2, Channel::Microphone)];
    let asr = flaky(&["one", ""]);
    let session = RecordingSession::start(config, store.clone(), asr, mic).unwrap();
    session.run().await.unwrap();
    let names = || -> Vec<String> {
        let names = files(&root);
        let names = names.iter().map(|path| path.file_name().unwrap());
        names.map(|name| name.to_str().unwrap().into()).collect()
    };
    let found = names();
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(found[0].ends_with("-Microphone-done.json"), "{found:?}");
    assert!(found[1].ends_with("-Microphone-done.wav"), "{found:?}");
    assert!(found[2].ends_with("-Microphone-0.wav"), "{found:?}");

    // The second gets its text after all, and stays too.
    let asr = flaky(&["two"]);
    recover(&store, &*asr, &root, EVENT, None, true, || true)
        .await
        .unwrap();
    let found = names();
    assert_eq!(found.len(), 4, "{found:?}");
    assert!(
        found.iter().all(|name| name.contains("-done.")),
        "{found:?}"
    );
    assert_eq!(texts(&store).len(), 2);

    again(&store, &root, &flaky(&[])).await;
    assert!(!root.join(EVENT).exists());
    assert_eq!(texts(&store).len(), 2);
}
