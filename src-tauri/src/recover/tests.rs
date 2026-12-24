use hiddengems::EngineOptions;
use hiddengems_audio::asr::{ScriptedAsr, TranscriptSegment};
use hiddengems_audio::wav::write_wav;
use hiddengems_core::store::EventRow;

use super::*;
use crate::library;
use crate::transcript::index_meeting;
use hiddengems_core::config::Config;

const EVENT: &str = "meeting-1";

/// A meeting with one sentence as text, and the one after it only as sound.
fn app(dir: &std::path::Path) -> Arc<App> {
    let config = Config {
        data_dir: dir.to_owned(),
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: true,
        ..Default::default()
    };
    let app = Arc::new(App::new(Ok(config), options));
    let store = app.store().unwrap();
    store
        .upsert_event(&EventRow {
            event_id: EVENT.into(),
            name: "Standup".into(),
            started_at: 1_000,
            ended_at: None,
            attendees: Vec::new(),
        })
        .unwrap();
    store
        .insert_segment(&hiddengems_core::store::SegmentRow {
            id: None,
            event_id: EVENT.into(),
            channel: "Microphone".into(),
            start_ms: 0,
            end_ms: 900,
            text: "We ship on Friday.".into(),
            speaker: "Microphone".into(),
            confidence: None,
        })
        .unwrap();
    let audio = dir.join("audio").join(EVENT);
    std::fs::create_dir_all(&audio).unwrap();
    write_wav(
        &audio.join("0000001000-0000002000-Microphone-0.wav"),
        16_000,
        &[0.1; 16_000],
    )
    .unwrap();
    app
}

fn says(text: &str) -> ScriptedAsr {
    ScriptedAsr::with_finals(vec![vec![TranscriptSegment {
        text: text.into(),
        start_ms: 0,
        end_ms: 1_000,
        confidence: None,
        words: Vec::new(),
    }]])
}

async fn recovered(app: &Arc<App>) -> UiResult<usize> {
    transcribe(app, vec![EVENT.into()], &says("Priya calls the bank.")).await
}

#[tokio::test(flavor = "multi_thread")]
async fn recovered_words_reach_the_search_index() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let store = app.store().unwrap();
    index_meeting(&app, EVENT).await.unwrap();

    assert_eq!(recovered(&app).await, Ok(1));
    // Out of date, so it is gone, and the next step adds it again.
    assert_eq!(meetings::transcript_document(&store, EVENT).unwrap(), None);
    index_meeting(&app, EVENT).await.unwrap();
    let document = meetings::transcript_document(&store, EVENT)
        .unwrap()
        .unwrap();
    let text = store.source(&document).unwrap().unwrap().record.content;
    let (first, second) = (text.find("Friday"), text.find("Priya"));
    assert!(first.is_some() && first < second, "{text}");
    assert!(!dir.path().join("audio").join(EVENT).exists());
    assert!(!app.has_unsaved_meeting());
}

#[tokio::test(flavor = "multi_thread")]
async fn words_stored_before_a_failure_reach_the_search_index_too() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let store = app.store().unwrap();
    index_meeting(&app, EVENT).await.unwrap();
    // A folder cannot be a lock file, so this fails before or after any number of pieces.
    std::fs::create_dir(dir.path().join("audio").join(EVENT).join("lock")).unwrap();
    assert!(recovered(&app).await.is_err());
    assert_eq!(meetings::transcript_document(&store, EVENT).unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn old_audio_makes_way_for_a_new_meeting_and_for_quitting() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    assert!(app.try_begin_starting());
    assert_eq!(recovered(&app).await, Ok(0));
    app.cancel_starting();
    app.quitting.store(true, Ordering::SeqCst);
    assert_eq!(recovered(&app).await, Ok(0));
    app.quitting.store(false, Ordering::SeqCst);
    assert_eq!(recovered(&app).await, Ok(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_meeting_leaves_no_audio() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let saving = app.begin_saving(EVENT);
    assert!(
        library::remove(&app, String::new(), Some(EVENT.into()))
            .await
            .is_err()
    );
    assert!(dir.path().join("audio").join(EVENT).exists());
    drop(saving);
    library::remove(&app, String::new(), Some(EVENT.into()))
        .await
        .unwrap();
    assert!(!dir.path().join("audio").join(EVENT).exists());
    assert_eq!(app.store().unwrap().event(EVENT).unwrap(), None);
}
