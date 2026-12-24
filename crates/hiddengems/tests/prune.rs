//! Files that moved, vanished or were replaced from elsewhere (RV-20, RV-21).

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use hiddengems::{
    Config, Engine, EngineOptions, FileOutcome, IngestReport, SourceRecord, SourceType,
};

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

/// `docs/` under `dir` with one file per name, each with a text of its own.
fn docs(dir: &Path, names: &[&str]) -> PathBuf {
    let docs = dir.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    for name in names {
        std::fs::write(docs.join(name), format!("The text of {name}.\n")).unwrap();
    }
    docs
}

async fn ingest(engine: &Engine, path: &Path) -> IngestReport {
    engine
        .ingest(&[path.to_owned()], |_| ControlFlow::Continue(()))
        .await
        .unwrap()
}

fn pushed(document_id: &str, content: &str) -> SourceRecord {
    SourceRecord {
        document_id: document_id.into(),
        content: content.into(),
        source_link: "note:1".into(),
        source_type: SourceType::Note,
        timestamp: 0,
        document_name: None,
        image: None,
        mime_type: None,
        user_id: String::new(),
        embedding_model_id: String::new(),
    }
}

async fn names(engine: &Engine) -> Vec<String> {
    let mut names: Vec<String> = engine
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|document| document.document_name.unwrap_or(document.document_id))
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_file_is_read_again_after_its_document_was_replaced_from_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs(dir.path(), &["a.txt"]);
    let engine = open(dir.path()).await;
    ingest(&engine, &docs).await;
    let id = engine.document_at(&docs.join("a.txt")).await.unwrap();
    let id = id.expect("indexed");

    engine
        .index(&pushed(&id, "Something else entirely."))
        .await
        .unwrap();
    let again = ingest(&engine, &docs).await;
    assert!(
        matches!(&again.files[0].outcome, FileOutcome::Indexed { document_id, .. } if *document_id == id),
        "{again:?}"
    );
}

#[tokio::test]
async fn prune_drops_moved_and_deleted_files_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs(dir.path(), &["deleted.txt", "kept.txt", "moved.txt"]);
    let outside = dir.path().join("outside.txt");
    std::fs::write(&outside, "Not in the folder.\n").unwrap();
    let engine = open(dir.path()).await;
    ingest(&engine, &docs).await;
    ingest(&engine, &outside).await;
    engine
        .index(&pushed("a-note", "Never a file."))
        .await
        .unwrap();

    std::fs::remove_file(docs.join("deleted.txt")).unwrap();
    std::fs::remove_file(&outside).unwrap();
    std::fs::create_dir(docs.join("sub")).unwrap();
    std::fs::rename(docs.join("moved.txt"), docs.join("sub/moved.txt")).unwrap();
    ingest(&engine, &docs).await;

    let pruned = engine
        .prune(&[docs.clone(), dir.path().join("no-such-folder")])
        .await
        .unwrap();
    let gone: Vec<_> = pruned
        .removed
        .iter()
        .map(|file| file.path.file_name().unwrap().to_str().unwrap())
        .collect();
    // `moved.txt` was relocated in place during ingest (no stale record left to prune).
    assert_eq!(gone, ["deleted.txt"]);
    assert!(
        engine
            .document_at(&docs.join("moved.txt"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        engine
            .document_at(&docs.join("sub/moved.txt"))
            .await
            .unwrap()
            .is_some()
    );
    assert!(pruned.empty_folders.is_empty());
    assert_eq!(
        names(&engine).await,
        ["a-note", "kept.txt", "moved.txt", "outside.txt"]
    );
    // Once is enough.
    assert!(engine.prune(&[docs]).await.unwrap().removed.is_empty());
}

#[tokio::test]
async fn an_empty_folder_may_be_a_missing_drive() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs(dir.path(), &["a.txt"]);
    let engine = open(dir.path()).await;
    ingest(&engine, &docs).await;
    std::fs::remove_file(docs.join("a.txt")).unwrap();

    let pruned = engine.prune(std::slice::from_ref(&docs)).await.unwrap();
    assert!(pruned.removed.is_empty());
    assert_eq!(pruned.empty_folders, [docs]);
    assert_eq!(names(&engine).await, ["a.txt"]);
}

#[tokio::test]
async fn a_change_of_letter_case_leaves_one_document() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs(dir.path(), &["Notes.txt"]);
    let engine = open(dir.path()).await;
    ingest(&engine, &docs).await;
    std::fs::rename(docs.join("Notes.txt"), docs.join("notes.txt")).unwrap();
    // Before the new name is indexed, the old document is the only one there is. On a
    // file system that tells the two names apart, the old file is simply gone.
    if docs.join("Notes.txt").exists() {
        let early = engine.prune(std::slice::from_ref(&docs)).await.unwrap();
        assert!(early.removed.is_empty(), "{early:?}");
    }
    ingest(&engine, &docs).await;
    engine.prune(&[docs]).await.unwrap();
    assert_eq!(names(&engine).await, ["notes.txt"]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_without_permission_is_not_a_deletion() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let docs = docs(dir.path(), &["top.txt"]);
    let locked = docs.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("a.txt"), "Behind the door.\n").unwrap();
    let engine = open(dir.path()).await;
    ingest(&engine, &docs).await;

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let pruned = engine.prune(&[docs]).await;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(pruned.unwrap().removed.is_empty());
}

#[tokio::test]
async fn a_document_is_found_by_its_file_even_after_the_file_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs(dir.path(), &["a.txt"]);
    let engine = open(dir.path()).await;
    ingest(&engine, &docs).await;
    let file = docs.join("a.txt");
    let id = engine.document_at(&file).await.unwrap();
    assert!(id.is_some());
    // The whole folder goes, so that more than one part of the path is missing.
    std::fs::remove_dir_all(&docs).unwrap();
    assert_eq!(engine.document_at(&file).await.unwrap(), id);
    assert_eq!(engine.document_at(&docs.join("b.txt")).await.unwrap(), None);
}

#[tokio::test]
async fn a_renamed_folder_keeps_its_documents() {
    for watched in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let docs = std::fs::canonicalize(dir.path()).unwrap().join("docs");
        let (old, new) = (docs.join("projects"), docs.join("archive"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("plan.txt"), "Kayaks are stored in the boathouse.").unwrap();
        let engine = open(dir.path()).await;
        if watched {
            engine.watch_folder(&docs).await.unwrap();
        }
        ingest(&engine, &docs).await;
        let id = engine.document_at(&old.join("plan.txt")).await.unwrap();
        assert!(id.is_some());

        std::fs::rename(&old, &new).unwrap();
        // The folder around it is watched, or the one that is read.
        ingest(&engine, if watched { &new } else { &docs }).await;
        let pruned = engine.prune(std::slice::from_ref(&docs)).await.unwrap();
        assert_eq!(pruned.removed, []);
        let now = engine.document_at(&new.join("plan.txt")).await.unwrap();
        assert_eq!(now, id, "watched: {watched}");
    }
}
