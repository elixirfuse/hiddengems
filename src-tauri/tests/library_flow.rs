//! Files and meetings going into the library through the app's own code, the real store
//! and the shared ingest. Only the embedding model is a stand-in.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use hiddengems::EngineOptions;
use hiddengems_app::ask::{AnswerEvent, answer, matches};
use hiddengems_app::ingest::{ImportEvent, import};
use hiddengems_app::library::items;
use hiddengems_app::state::App;
use hiddengems_app::transcript::index_meeting;
use hiddengems_core::config::Config;
use hiddengems_core::store::{EventRow, SegmentRow};

fn app(dir: &Path, search_model: bool) -> Arc<App> {
    let config = Config {
        data_dir: dir.join("data"),
        // Empty, or the models installed on this computer would count.
        models_dir_override: Some(dir.join("models")),
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: search_model,
        ..EngineOptions::default()
    };
    Arc::new(App::new(Ok(config), options))
}

#[tokio::test]
async fn files_and_meetings_share_one_library() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Documents");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        folder.join("lease.txt"),
        "The deposit is two months of rent.",
    )
    .unwrap();
    std::fs::write(folder.join("broken.docx"), "not a zip").unwrap();
    std::fs::write(folder.join("photo.raw"), "x").unwrap();
    let app = app(dir.path(), true);

    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&events);
    let report = import(&app, vec![folder.clone()], move |event| {
        seen.lock().unwrap().push(event);
    })
    .await
    .unwrap();
    assert_eq!((report.added, report.ignored), (1, 1));
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].name, "broken.docx");
    let events = std::mem::take(&mut *events.lock().unwrap());
    assert!(matches!(events[0], ImportEvent::Found { total: 2 }));
    assert!(matches!(
        events.last(),
        Some(ImportEvent::File {
            done: 2,
            next: None
        })
    ));

    let again = import(&app, vec![folder], |_| {}).await.unwrap();
    assert_eq!((again.added, again.unchanged), (0, 1));

    let store = app.store().unwrap();
    for (id, text) in [("m-spoken", "We ship on Friday."), ("m-silent", " ")] {
        store
            .upsert_event(&EventRow {
                event_id: id.into(),
                name: "Standup".into(),
                started_at: 1_000,
                ended_at: Some(61_000),
                attendees: Vec::new(),
            })
            .unwrap();
        store
            .insert_segment(&SegmentRow {
                id: None,
                event_id: id.into(),
                channel: "Microphone".into(),
                start_ms: 0,
                end_ms: 900,
                text: text.into(),
                speaker: "Microphone".into(),
                confidence: None,
            })
            .unwrap();
    }
    assert!(index_meeting(&app, "m-spoken").await.unwrap());
    assert!(
        !index_meeting(&app, "m-silent").await.unwrap(),
        "nothing was said"
    );

    let listed = items(&store, None).unwrap();
    assert_eq!(listed.len(), 3);
    let find = |name: &str| {
        listed
            .iter()
            .find(|item| item.event_id.as_deref() == Some(name))
    };
    assert!(find("m-spoken").unwrap().searchable);
    assert!(!find("m-silent").unwrap().searchable);
    assert!(
        listed
            .iter()
            .any(|item| item.name == "lease.txt" && item.searchable)
    );
}

#[tokio::test]
async fn a_stopped_import_keeps_the_files_it_finished() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Documents");
    std::fs::create_dir(&folder).unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(folder.join(name), format!("The text of {name}.")).unwrap();
    }
    let app = app(dir.path(), true);
    let (presser, seen) = (Arc::clone(&app), Arc::new(Mutex::new(Vec::new())));
    let events = Arc::clone(&seen);
    let report = import(&app, vec![folder.clone()], move |event| {
        if let ImportEvent::File { done, next } = event {
            if done == 1 {
                presser.stop_import.store(true, Ordering::Relaxed);
            }
            events.lock().unwrap().push((done, next));
        }
    })
    .await
    .unwrap();
    assert!(report.stopped);
    assert_eq!(report.added, 1);
    let file = |name: &str| Some(name.to_owned());
    let expected = [(0, file("a.txt")), (1, file("b.txt"))];
    assert_eq!(*seen.lock().unwrap(), expected);

    let rest = import(&app, vec![folder], |_| {}).await.unwrap();
    assert_eq!((rest.added, rest.unchanged, rest.stopped), (2, 1, false));
}

/// The page offers the matching download for these two kinds.
#[tokio::test]
async fn a_missing_model_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let without = app(dir.path(), false);
    let error = matches(&without, "rent", Vec::new()).await.err().unwrap();
    assert_eq!(error.kind, "needs_search");
    let error = import(&without, vec![dir.path().into()], |_| {}).await;
    assert_eq!(error.unwrap_err().kind, "needs_search");

    let search_only = app(dir.path(), true);
    assert!(
        matches(&search_only, "rent", Vec::new())
            .await
            .unwrap()
            .is_empty()
    );
    let error = answer(&search_only, "Rent?", Vec::new(), None, Vec::new(), |_| {}).await;
    assert_eq!(error.err().unwrap().kind, "needs_answers");
}

/// "No documents found there" about a file that is there sends people looking for a
/// mistake of their own.
#[tokio::test]
async fn what_cannot_be_opened_or_is_too_large_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Documents");
    std::fs::create_dir(&folder).unwrap();
    // Sparse, so it takes no room. One byte over what the app reads.
    for name in ["archive.pdf", "film.mov"] {
        let file = std::fs::File::create(folder.join(name)).unwrap();
        file.set_len(200 * 1024 * 1024 + 1).unwrap();
    }
    let app = app(dir.path(), true);
    let gone = dir.path().join("Gone");
    let report = import(&app, vec![folder.clone(), gone], |_| {})
        .await
        .unwrap();
    let mut named: Vec<&str> = report.failed.iter().map(|f| &*f.name).collect();
    named.sort_unstable();
    assert_eq!(named, ["Gone", "archive.pdf"]);
    assert_eq!(report.ignored, 1, "the film is not a document");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked = folder.join("Private");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read_dir(&locked).is_ok();
        let report = import(&app, vec![folder.clone()], |_| {}).await;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Root reads everything.
        if !readable {
            let failed = report.unwrap().failed;
            assert!(failed.iter().any(|f| f.name == "Private"), "{failed:?}");
        }
    }
}

/// The page opens a citation at its passage, so it needs the ones the answer was given.
#[tokio::test]
async fn an_answer_brings_the_passages_it_cites() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lease.txt");
    std::fs::write(&file, "The deposit is two months of rent.").unwrap();
    let config = Config {
        data_dir: dir.path().join("data"),
        retrieval: hiddengems_core::config::RetrievalConfig {
            // The stand-in's vectors mean nothing.
            min_similarity: -1.0,
            ..Default::default()
        },
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: true,
        fake_answer_model: true,
        ..EngineOptions::default()
    };
    let app = Arc::new(App::new(Ok(config), options));
    import(&app, vec![file], |_| {}).await.unwrap();
    let id = items(&app.store().unwrap(), None).unwrap()[0].id.clone();

    let events = Mutex::new(Vec::new());
    let answered = answer(&app, "How much?", Vec::new(), None, Vec::new(), |event| {
        events.lock().unwrap().push(event);
    })
    .await
    .unwrap();
    assert!(answered.text.contains(&id), "{}", answered.text);
    let events = events.into_inner().unwrap();
    let AnswerEvent::Passages { matches } = &events[0] else {
        panic!("the passages come first");
    };
    assert_eq!(matches[0].document_id, id);
    assert!(matches[0].text.contains("two months"));
    assert!(matches!(events[1], AnswerEvent::Text { .. }));
}
