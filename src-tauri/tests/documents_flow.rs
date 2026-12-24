//! What someone does with one document or meeting: ask only about it, translate it, write notes.
//! Then models are deleted. Both models are stand-ins.

use std::path::Path;
use std::sync::{Arc, Mutex};

use hiddengems::EngineOptions;
use hiddengems_app::ask::matches;
use hiddengems_app::ingest::import;
use hiddengems_app::library::items;
use hiddengems_app::notes::{complete, save};
use hiddengems_app::space;
use hiddengems_app::state::App;
use hiddengems_app::translate::{Translated, translate};
use hiddengems_core::config::{Config, RetrievalConfig};
use hiddengems_core::store::{EventRow, SegmentRow};

fn app(dir: &Path, answers: bool) -> Arc<App> {
    let config = Config {
        data_dir: dir.join("data"),
        models_dir_override: Some(dir.join("models")),
        retrieval: RetrievalConfig {
            // The stand-in's vectors mean nothing.
            min_similarity: -1.0,
            ..Default::default()
        },
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: true,
        fake_answer_model: answers,
        ..EngineOptions::default()
    };
    Arc::new(App::new(Ok(config), options))
}

/// Two files, and the id of `lease.txt`.
async fn two_files(app: &Arc<App>, dir: &Path) -> String {
    let (lease, boiler) = (dir.join("lease.txt"), dir.join("boiler.txt"));
    std::fs::write(&lease, "The deposit is two months of rent.").unwrap();
    std::fs::write(&boiler, "The boiler is new and heats the whole house.").unwrap();
    import(app, vec![lease, boiler], |_| {}).await.unwrap();
    let listed = items(&app.store().unwrap(), None).unwrap();
    let lease = listed.iter().find(|item| item.name == "lease.txt");
    lease.unwrap().id.clone()
}

#[tokio::test]
async fn a_search_can_be_limited_to_one_document() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), false);
    let lease = two_files(&app, dir.path()).await;
    let all = matches(&app, "boiler", Vec::new()).await.unwrap();
    assert_eq!(all.len(), 2);
    let one = matches(&app, "boiler", vec![lease.clone()]).await.unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].document_id, lease);
}

#[tokio::test]
async fn a_translation_is_kept_and_needs_the_model_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let with = app(dir.path(), true);
    let lease = two_files(&with, dir.path()).await;
    let written = Mutex::new(String::new());
    let on_text = |text: &str| written.lock().unwrap().push_str(text);
    let done = translate(&with, &lease, "de", on_text).await.unwrap();
    assert_eq!(done, Translated::Yes);
    let first = written.into_inner().unwrap();
    assert!(!first.is_empty());
    drop(with);

    let without = app(dir.path(), false);
    let again = Mutex::new(String::new());
    let on_text = |text: &str| again.lock().unwrap().push_str(text);
    translate(&without, &lease, "de", on_text).await.unwrap();
    assert_eq!(again.into_inner().unwrap(), first);

    let kind = |error: hiddengems_app::error::UiError| error.kind;
    let french = translate(&without, &lease, "fr", |_| {}).await;
    assert_eq!(french.map_err(kind), Err("needs_answers"));
    let unknown = translate(&without, &lease, "xx", |_| {}).await;
    assert_eq!(unknown.map_err(kind), Err("other"));
}

#[tokio::test]
async fn completed_notes_stay_beside_the_typed_ones() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), true);
    let store = app.store().unwrap();
    store
        .upsert_event(&EventRow {
            event_id: "m".into(),
            name: "Launch".into(),
            started_at: 1_000,
            ended_at: Some(61_000),
            attendees: Vec::new(),
        })
        .unwrap();
    store
        .insert_segment(&SegmentRow {
            id: None,
            event_id: "m".into(),
            channel: "Microphone".into(),
            start_ms: 0,
            end_ms: 900,
            text: "We ship on Friday.".into(),
            speaker: "Microphone".into(),
            confidence: None,
        })
        .unwrap();
    let none = complete(&app, "m", |_| {}).await.unwrap_err();
    assert_eq!(none.kind, "missing");

    save(&app, "m".into(), "ship date".into()).await.unwrap();
    let notes = complete(&app, "m", |_| {}).await.unwrap();
    assert_eq!(notes.text, "ship date");
    let completed = notes.completed.unwrap();
    assert!(completed.current && !completed.text.is_empty());

    save(&app, "m".into(), "ship date, who tells sales".into())
        .await
        .unwrap();
    let saved = hiddengems::meetings::notes(&store, "m").unwrap().unwrap();
    let enhanced = saved.enhanced.unwrap();
    assert_eq!(enhanced.text, completed.text, "the old version stays");
    assert!(!enhanced.current);
}

#[tokio::test]
async fn a_deleted_model_gives_its_room_back_and_leaves_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path(), false);
    let models = dir.path().join("models");
    let stored = |part: &'static str, bytes: usize| {
        let entry = match part {
            "answers" => hiddengems::setup::answer_models().remove(0),
            _ => hiddengems::setup::search_models().remove(0),
        };
        let folder = models.join(&entry.id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("weights"), vec![0; bytes]).unwrap();
        folder
    };
    let (answers, search) = (stored("answers", 700), stored("search", 300));
    let sizes = |space: &space::Space| {
        let sizes = space.models.iter().map(|model| (model.part, model.bytes));
        sizes.collect::<Vec<_>>()
    };
    let before = space::read(&app).await.unwrap();
    assert_eq!(sizes(&before), [("search", 300), ("answers", 700)]);
    assert!(before.library > 0);
    assert_eq!(before.unused, 0, "too little to mention");

    {
        let _download = app.downloading.lock().await;
        let refused = space::delete(&app, "answers").await.unwrap_err();
        assert_eq!(refused.kind, "busy");
        assert!(answers.is_dir());
    }
    space::delete(&app, "answers").await.unwrap();
    assert!(!answers.exists() && search.is_dir());
    let after = space::read(&app).await.unwrap();
    assert_eq!(sizes(&after), [("search", 300)]);
    space::free(&app).await.unwrap();
}
