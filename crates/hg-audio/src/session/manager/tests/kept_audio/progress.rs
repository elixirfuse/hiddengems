use super::*;
use crate::session::Trouble;

/// Whoever records can act on it only if they hear of it before the end.
#[tokio::test]
async fn a_running_recording_says_that_nothing_is_written_down() {
    let dir = tempfile::tempdir().unwrap();
    let after = async |texts: &[&'static str], keep: bool| {
        let mut config = keeping(dir.path());
        if !keep {
            config.keep_audio_in = None;
        }
        let store = Arc::new(Store::open_in_memory().unwrap());
        let mic = vec![channel_input(texts.len(), Channel::Microphone)];
        let session = RecordingSession::start(config, store, flaky(texts), mic).unwrap();
        let progress = session.progress();
        assert!(progress.trouble().is_none());
        session.run().await.unwrap();
        assert_eq!(progress.behind(), Duration::ZERO, "nothing waits any more");
        progress.trouble()
    };
    for keep in [true, false] {
        match after(&["one", ""], keep).await {
            Some(Trouble::Failing { error, audio_kept }) => {
                assert!(error.to_string().contains("server gone"));
                assert_eq!(audio_kept, keep);
            }
            other => panic!("{other:?}"),
        }
        assert!(after(&["", "two"], keep).await.is_none(), "it works again");
    }
}

/// The delay counts from when the speech ended, also for speech further back in the queue.
#[tokio::test]
async fn the_delay_includes_the_time_in_the_queue() {
    let gate = Gate::shared();
    let (calls, mut called) = tokio::sync::mpsc::channel(16);
    let asr = Arc::new(GatedAsr {
        inner: ScriptedAsr::with_finals(vec![vec![piece("one")], vec![piece("two")]]),
        gate: Arc::clone(&gate),
        calls,
    });
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mic = vec![channel_input(2, Channel::Microphone)];
    let session = RecordingSession::start(keeping(dir.path()), store, asr, mic).unwrap();
    let progress = session.progress();
    let running = tokio::spawn(session.run());
    called.recv().await.unwrap();
    // Both are complete, so the second waits behind the first from here on.
    soon("two files", async || {
        (files(dir.path()).len() == 2).then_some(())
    })
    .await;
    let waited = Duration::from_millis(60);
    tokio::time::sleep(waited).await;
    assert!(progress.behind() >= waited);
    gate.grant(1);
    called.recv().await.unwrap();
    assert!(progress.behind() >= waited, "{:?}", progress.behind());
    gate.grant(1);
    running.await.unwrap().unwrap();
    assert_eq!(progress.behind(), Duration::ZERO);
}
