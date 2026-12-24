//! Notes beside a meeting, and what the answer model makes of them.
#![cfg(feature = "meetings")]

use hiddengems::meetings::{self, NoteStyle};
use hiddengems::{Config, Engine, EngineOptions};
use hiddengems_core::store::{EventRow, SegmentRow, Store};

fn meeting(store: &Store, event_id: &str) {
    store
        .upsert_event(&EventRow {
            event_id: event_id.into(),
            name: "Planning".into(),
            started_at: 1,
            ended_at: None,
            attendees: Vec::new(),
        })
        .unwrap();
    store
        .insert_segment(&SegmentRow {
            id: None,
            event_id: event_id.into(),
            channel: "Microphone".into(),
            start_ms: 0,
            end_ms: 900,
            text: "We ship on Friday.".into(),
            speaker: "Microphone".into(),
            confidence: None,
        })
        .unwrap();
}

async fn engine(dir: &tempfile::TempDir) -> Engine {
    let config = Config {
        data_dir: dir.path().to_owned(),
        models_dir_override: Some(dir.path().join("models")),
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: true,
        fake_answer_model: true,
        ..EngineOptions::default()
    };
    Engine::open(config, options).await.unwrap()
}

#[tokio::test]
async fn enhanced_notes_are_saved_beside_the_notes_until_those_change() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(&dir).await;
    let store = engine.store();
    let style = NoteStyle::Short;
    meeting(store, "m1");
    let none = engine.enhance_notes("m1", style, &mut |_| Ok(())).await;
    assert_eq!(none.unwrap(), None, "nothing was written down");

    meetings::save_notes(store, "m1", "ship date").unwrap();
    let mut shown = String::new();
    let mut on_delta = |delta: &str| {
        shown.push_str(delta);
        Ok(())
    };
    let done = engine.enhance_notes("m1", style, &mut on_delta).await;
    let notes = done.unwrap().unwrap();
    let enhanced = notes.enhanced.clone().unwrap();
    assert_eq!((&*notes.text, &enhanced.text), ("ship date", &shown));
    assert_eq!((enhanced.style, enhanced.current), (style, true));
    assert_eq!(meetings::notes(store, "m1").unwrap(), Some(notes.clone()));
    let transcript = meetings::transcript_document(store, "m1").unwrap();
    assert!(transcript.is_some(), "it was indexed for this");

    meetings::save_notes(store, "m1", "ship date").unwrap();
    assert_eq!(meetings::notes(store, "m1").unwrap(), Some(notes));
    meetings::save_notes(store, "m1", "ship date\nwho tests").unwrap();
    let notes = meetings::notes(store, "m1").unwrap().unwrap();
    assert_eq!(notes.text, "ship date\nwho tests");
    assert!(!notes.enhanced.unwrap().current);
    let done = engine.enhance_notes("m1", style, &mut |_| Ok(())).await;
    assert!(done.unwrap().unwrap().enhanced.unwrap().current);
}

#[tokio::test]
async fn notes_that_are_edited_meanwhile_win() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(&dir).await;
    let store = engine.store();
    meeting(store, "m1");
    meetings::save_notes(store, "m1", "ship date").unwrap();
    let mut edit = |_: &str| meetings::save_notes(store, "m1", "edited");
    let style = NoteStyle::default();
    let error = engine.enhance_notes("m1", style, &mut edit).await;
    assert!(error.unwrap_err().to_string().contains("were changed"));
    let notes = meetings::notes(store, "m1").unwrap().unwrap();
    assert_eq!((&*notes.text, notes.enhanced), ("edited", None));
}

#[tokio::test]
async fn blank_notes_and_a_deleted_meeting_leave_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let engine = engine(&dir).await;
    let store = engine.store();
    meetings::save_notes(store, "m1", "early").unwrap_err();
    meeting(store, "m1");
    meetings::save_notes(store, "m1", "ship date").unwrap();
    meetings::save_notes(store, "m1", " \n").unwrap();
    assert_eq!(meetings::notes(store, "m1").unwrap(), None);
    meetings::save_notes(store, "m1", "ship date").unwrap();
    assert!(meetings::delete_meeting(store, engine.config(), "m1").unwrap());
    assert_eq!(meetings::notes(store, "m1").unwrap(), None);
    assert!(store.search_everything("ship", 5).unwrap().is_empty());
}
