//! Changes in real folders, as the system reports them (IDX-20).
#![cfg(feature = "watch")]

use std::fs;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hiddengems::folders::{FolderWatcher, Noticed};
use hiddengems::{Config, Engine, EngineOptions};

async fn engine(dir: &Path) -> (Engine, PathBuf) {
    let config = Config {
        data_dir: dir.join("docs/data"),
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: true,
        ..EngineOptions::default()
    };
    let engine = Engine::open(config, options).await.unwrap();
    // The index is inside, so writing to it is noticed unless it is passed over.
    let docs = fs::canonicalize(dir.join("docs")).unwrap();
    engine.watch_folder(&docs).await.unwrap();
    (engine, docs)
}

/// Rounds until the documents have these names.
async fn follow(engine: &Engine, watcher: &mut FolderWatcher, expected: &[&str]) {
    let rounds = async {
        while names(engine).await != expected {
            let scopes = match watcher.next().await {
                Noticed::Paths(paths) => paths,
                Noticed::Everything => engine.watched_folders().await.unwrap(),
            };
            let changes = engine.changes(&scopes).await.unwrap();
            engine
                .sync_files(&changes.files, |_| ControlFlow::Continue(()))
                .await
                .unwrap();
            engine.prune_watched(&scopes).await.unwrap();
        }
    };
    if tokio::time::timeout(Duration::from_secs(40), rounds)
        .await
        .is_err()
    {
        panic!("expected {expected:?}, have {:?}", names(engine).await);
    }
}

async fn names(engine: &Engine) -> Vec<String> {
    let documents = engine.list().await.unwrap();
    let mut names: Vec<_> = documents
        .into_iter()
        .map(|document| document.document_name.unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn files_that_come_change_and_go_are_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, docs) = engine(dir.path()).await;
    let mut watcher = engine.watch_changes().await.unwrap();
    assert!(watcher.is_complete());

    fs::write(docs.join("a.txt"), "First.").unwrap();
    follow(&engine, &mut watcher, &["a.txt"]).await;

    fs::write(docs.join("a.txt"), "Second, and longer.").unwrap();
    let id = engine
        .document_at(&docs.join("a.txt"))
        .await
        .unwrap()
        .unwrap();
    let edited = async {
        loop {
            let Noticed::Paths(paths) = watcher.next().await else {
                panic!("one file is not everything");
            };
            let changes = engine.changes(&paths).await.unwrap();
            engine
                .sync_files(&changes.files, |_| ControlFlow::Continue(()))
                .await
                .unwrap();
            let source = engine.store().source(&id).unwrap().unwrap();
            if source.record.content.starts_with("Second") {
                break;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(40), edited)
        .await
        .expect("the edit is noticed");

    // A whole folder arrives as one event for the folder.
    let outside = dir.path().join("outside");
    fs::create_dir_all(outside.join("deep")).unwrap();
    fs::write(outside.join("deep/b.txt"), "Was elsewhere.").unwrap();
    fs::rename(&outside, docs.join("Trip 2.0")).unwrap();
    follow(&engine, &mut watcher, &["a.txt", "b.txt"]).await;

    fs::remove_file(docs.join("a.txt")).unwrap();
    follow(&engine, &mut watcher, &["b.txt"]).await;
    fs::write(
        docs.join("kept.txt"),
        "Kept, so that the folder is not empty.",
    )
    .unwrap();
    fs::rename(docs.join("Trip 2.0"), dir.path().join("gone")).unwrap();
    follow(&engine, &mut watcher, &["kept.txt"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_a_document_wakes_nobody() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, docs) = engine(dir.path()).await;
    fs::create_dir_all(docs.join("code/.git")).unwrap();
    // The system may still report what came before.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut watcher = engine.watch_changes().await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(4), watcher.next()).await;

    fs::write(docs.join("clip.mp4"), "x").unwrap();
    fs::write(docs.join(".hidden.txt"), "x").unwrap();
    fs::write(docs.join("code/readme.md"), "x").unwrap();
    engine.store().kv_set("test", &1.into()).unwrap();
    let noticed = tokio::time::timeout(Duration::from_secs(5), watcher.next()).await;
    assert!(noticed.is_err(), "{noticed:?}");
}

#[tokio::test]
async fn a_missing_folder_is_said_to_be_uncovered() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, _) = engine(dir.path()).await;
    let away = dir.path().join("away");
    fs::create_dir(&away).unwrap();
    engine.watch_folder(&away).await.unwrap();
    fs::remove_dir(&away).unwrap();
    let watcher = engine.watch_changes().await.unwrap();
    assert!(!watcher.is_complete());
}
