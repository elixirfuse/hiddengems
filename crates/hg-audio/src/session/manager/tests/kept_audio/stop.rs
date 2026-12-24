use super::*;
use crate::asr::UntilGone;

/// Answers with the texts in turn; without any left it never answers.
struct Hangs {
    texts: std::sync::Mutex<Vec<&'static str>>,
    local: bool,
    asked: tokio::sync::mpsc::UnboundedSender<()>,
}

fn hangs(
    texts: &[&'static str],
    local: bool,
) -> (Arc<Hangs>, tokio::sync::mpsc::UnboundedReceiver<()>) {
    let (asked, asks) = tokio::sync::mpsc::unbounded_channel();
    let texts = texts.iter().rev().copied().collect::<Vec<_>>().into();
    let asr = Hangs {
        texts,
        local,
        asked,
    };
    (Arc::new(asr), asks)
}

#[async_trait]
impl AsrProvider for Hangs {
    fn id(&self) -> String {
        "hangs/test-double".into()
    }
    fn is_local(&self) -> bool {
        self.local
    }
    async fn transcribe(
        &self,
        _pcm: &[f32],
        _sample_rate: u32,
        _lang_hint: Option<&str>,
    ) -> crate::error::Result<Vec<TranscriptSegment>> {
        let _ = self.asked.send(());
        let text = self.texts.lock().unwrap().pop();
        match text {
            Some(text) => Ok(vec![piece(text)]),
            None => std::future::pending().await,
        }
    }
}

const PATIENCE: Duration = Duration::from_millis(200);

fn session(root: &Path, store: &Arc<Store>, asr: Arc<Hangs>, keep: bool) -> RecordingSession {
    let mut config = keeping(root);
    config.stop_patience = PATIENCE;
    if !keep {
        config.keep_audio_in = None;
    }
    let mic = vec![channel_input(3, Channel::Microphone)];
    RecordingSession::start(config, store.clone(), asr, mic).unwrap()
}

#[tokio::test]
async fn a_server_that_hangs_holds_up_stop_once_and_loses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let (asr, mut asks) = hangs(&["one"], false);
    let session = session(dir.path(), &store, asr, true);
    let control = session.control();
    let running = tokio::spawn(session.run());
    asks.recv().await.unwrap();
    asks.recv().await.unwrap();
    soon("the last two on disk", async || {
        (files(dir.path()).len() == 2).then_some(())
    })
    .await;
    tokio::time::sleep(2 * PATIENCE).await;
    assert!(
        !running.is_finished(),
        "while recording it may take its time"
    );

    control.stop();
    let summary = tokio::time::timeout(Duration::from_secs(20), running);
    let summary = summary.await.expect("stopped").unwrap().unwrap();
    assert_eq!(
        (summary.segments_persisted, summary.segments_waiting),
        (1, 2)
    );
    assert_eq!(summary.errors.len(), 1, "{:?}", summary.errors);
    assert!(asks.try_recv().is_err(), "the third was not tried");
    assert_eq!(files(dir.path()).len(), 2);
    assert!(store.event(EVENT).unwrap().unwrap().ended_at.is_some());

    again(&store, dir.path(), &flaky(&["two", "three"])).await;
    assert_eq!(
        store.transcripts_of(EVENT).unwrap()[0].transcript,
        "one two three"
    );
}

/// A server that works gets the whole queue, however long that takes together.
#[tokio::test]
async fn a_server_that_answers_writes_down_the_rest_after_stop() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let (asr, _asks) = hangs(&["one", "two", "three"], false);
    let session = session(dir.path(), &store, asr, true);
    soon("all on disk", async || {
        (files(dir.path()).len() == 3).then_some(())
    })
    .await;
    session.control().stop();
    let summary = session.run().await.unwrap();
    assert_eq!(summary.transcript, "one two three");
}

/// A local model is only slow, and what is not on disk has no second chance.
#[tokio::test]
async fn a_local_model_and_audio_that_is_not_kept_get_all_the_time() {
    for (local, keep) in [(true, true), (false, false)] {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (asr, mut asks) = hangs(&[], local);
        let session = session(dir.path(), &store, asr, keep);
        let control = session.control();
        let running = tokio::spawn(session.run());
        asks.recv().await.unwrap();
        control.stop();
        tokio::time::sleep(5 * PATIENCE).await;
        assert!(!running.is_finished(), "local {local}, kept {keep}");
        running.abort();
    }
}

/// Closing the program while a server hangs is no crash, so it never costs the audio.
#[tokio::test]
async fn closing_the_program_while_a_server_hangs_keeps_the_audio() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let kept = one_waiting(&store, dir.path()).await;
    for _ in 0..4 {
        let (asr, mut asks) = hangs(&[], false);
        let (db, root) = (store.clone(), dir.path().to_owned());
        let trying =
            tokio::spawn(
                async move { recover(&db, &*asr, &root, EVENT, None, false, || true).await },
            );
        asks.recv().await.unwrap();
        trying.abort();
        assert!(trying.await.unwrap_err().is_cancelled());
        assert_eq!(files(dir.path()), std::slice::from_ref(&kept));
    }
    again(&store, dir.path(), &flaky(&["late"])).await;
    assert_eq!(texts(&store), [(312, "late".to_owned())]);
}

#[tokio::test]
async fn recovery_leaves_the_rest_when_the_server_is_gone() {
    struct Gone(AtomicUsize);
    #[async_trait]
    impl AsrProvider for Gone {
        fn id(&self) -> String {
            "gone/test-double".into()
        }
        fn is_local(&self) -> bool {
            false
        }
        async fn transcribe(
            &self,
            _pcm: &[f32],
            _sample_rate: u32,
            _lang_hint: Option<&str>,
        ) -> crate::error::Result<Vec<TranscriptSegment>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(crate::error::AsrError::Unreachable {
                server: "host:1".into(),
                message: "timed out".into(),
            }
            .into())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    run(&store, dir.path(), flaky(&["", "", "", ""]), 4).await;
    let before = files(dir.path());
    let gone = Gone(AtomicUsize::new(0));
    let asr = UntilGone::new(&gone);
    let recovered = recover(&store, &asr, dir.path(), EVENT, None, false, || true);
    assert_eq!(recovered.await.unwrap().waiting, 4);
    assert_eq!(gone.0.load(Ordering::SeqCst), 2);
    assert_eq!(files(dir.path()), before);
}
