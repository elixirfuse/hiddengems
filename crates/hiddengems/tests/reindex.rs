//! Moving an index to another search model, as a program does it.

use std::ops::ControlFlow;
use std::path::Path;

use hiddengems::{Config, Engine, EngineOptions, Reindexed, SearchOptions};

async fn open(dir: &Path) -> Engine {
    let config = Config {
        data_dir: dir.join("data"),
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: true,
        ..EngineOptions::default()
    };
    Engine::open(config, options).await.unwrap()
}

/// An index of 40 documents that another model made.
async fn made_by_another_model(dir: &Path) -> Engine {
    let docs = dir.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    for n in 0..40 {
        std::fs::write(docs.join(format!("{n}.txt")), format!("Note number {n}.")).unwrap();
    }
    let engine = open(dir).await;
    engine
        .ingest(&[docs], |_| ControlFlow::Continue(()))
        .await
        .unwrap();
    let passages = engine.store().passages_to_reembed("other@3").unwrap();
    let vectors = vec![vec![1.0, 0.0, 0.0]; passages.len()];
    engine
        .store()
        .replace_vectors("other@3", &passages, &vectors)
        .unwrap();
    engine
}

#[tokio::test]
async fn progress_is_reported_and_stopping_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let engine = made_by_another_model(dir.path()).await;
    let search = || async { engine.search("note", &SearchOptions::default()).await };
    assert!(search().await.is_err());

    let stopped = engine
        .reindex(|done, _| match done {
            0 => ControlFlow::Continue(()),
            _ => ControlFlow::Break(()),
        })
        .await
        .unwrap();
    assert!(stopped.stopped);
    assert!(search().await.is_err(), "still the other model's index");

    let mut seen = Vec::new();
    let done = engine
        .reindex(|done, total| {
            seen.push((done, total));
            ControlFlow::Continue(())
        })
        .await
        .unwrap();
    let all = Reindexed {
        passages: 40,
        stopped: false,
    };
    assert_eq!(done, all);
    assert_eq!((seen[0], *seen.last().unwrap()), ((0, 40), (40, 40)));
    assert!(seen.is_sorted(), "{seen:?}");
    assert!(!search().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_document_added_meanwhile_is_not_left_behind() {
    let dir = tempfile::tempdir().unwrap();
    let engine = made_by_another_model(dir.path()).await;
    let store = engine.store();
    let passages = store.passages_to_reembed("new@3").unwrap();
    let vectors = vec![vec![0.0, 1.0, 0.0]; passages.len()];
    let gone = engine.list().await.unwrap()[0].document_id.clone();
    assert!(engine.remove(&gone).await.unwrap());
    let error = store
        .replace_vectors("new@3", &passages, &vectors)
        .unwrap_err();
    assert!(error.to_string().contains("try again"), "{error}");
    // Nothing of the failed attempt stays.
    assert!(store.passages_to_reembed("other@3").unwrap().is_empty());
}
