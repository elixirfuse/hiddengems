//! Folders that are kept up to date (IDX-20).

use std::fs::{self, File};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use hiddengems::folders::MAX_DOCUMENT_BYTES;
use hiddengems::{Changes, Config, Engine, EngineOptions, FolderState, IngestReport, Watching};

struct Library {
    engine: Engine,
    /// Its real path. It is watched.
    docs: PathBuf,
    dir: tempfile::TempDir,
}

fn config(dir: &Path) -> Config {
    Config {
        data_dir: dir.join("data"),
        ..Config::default()
    }
}

async fn open(config: Config, fake_search_model: bool) -> Engine {
    let options = EngineOptions {
        fake_search_model,
        ..EngineOptions::default()
    };
    Engine::open(config, options).await.unwrap()
}

/// A watched folder with these files.
async fn library(files: &[&str]) -> Library {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    fs::create_dir(&docs).unwrap();
    let docs = fs::canonicalize(docs).unwrap();
    for file in files {
        write(&docs.join(file), &format!("The text of {file}."));
    }
    let engine = open(config(dir.path()), true).await;
    let added = engine.watch_folder(&docs).await.unwrap();
    assert!(matches!(added, Watching::Added { folder, .. } if folder == docs));
    Library { engine, docs, dir }
}

/// Written a minute ago, as far as anyone can tell.
fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    age(path, 60);
}

fn age(path: &Path, seconds: u64) {
    let time = SystemTime::now() - Duration::from_secs(seconds);
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

fn names(paths: &[PathBuf]) -> Vec<String> {
    let name = |path: &PathBuf| path.file_name().unwrap().to_string_lossy().into_owned();
    paths.iter().map(name).collect()
}

impl Library {
    async fn changes(&self) -> Changes {
        self.changes_at(std::slice::from_ref(&self.docs)).await
    }

    async fn changes_at(&self, scopes: &[PathBuf]) -> Changes {
        self.engine.changes(scopes).await.unwrap()
    }

    async fn read(&self, files: &[PathBuf]) -> IngestReport {
        let go_on = |_: hiddengems::IngestEvent<'_>| ControlFlow::Continue(());
        self.engine.sync_files(files, go_on).await.unwrap()
    }

    /// A full round. Returns the names of the files that were read.
    async fn sync(&self) -> Vec<String> {
        let files = self.changes().await.files;
        self.read(&files).await;
        self.engine
            .prune_watched(std::slice::from_ref(&self.docs))
            .await
            .unwrap();
        names(&files)
    }

    async fn documents(&self) -> Vec<String> {
        let documents = self.engine.list().await.unwrap();
        let mut names: Vec<_> = documents
            .into_iter()
            .map(|document| document.document_name.unwrap())
            .collect();
        names.sort();
        names
    }

    async fn id(&self, file: &str) -> String {
        let id = self.engine.document_at(&self.docs.join(file)).await;
        id.unwrap().expect("indexed")
    }
}

#[tokio::test]
async fn an_unchanged_folder_is_checked_without_a_model_or_an_open_file() {
    let library = library(&["a.txt", "sub/b.md"]).await;
    assert_eq!(library.sync().await, ["a.txt", "b.md"]);

    // There is no model here, so loading one would fail.
    let engine = open(config(library.dir.path()), false).await;
    let changes = engine
        .changes(&engine.watched_folders().await.unwrap())
        .await
        .unwrap();
    assert!(changes.files.is_empty(), "{changes:?}");
    assert_eq!(changes.folders[0].up_to_date, 2);
    let report = engine
        .sync_files(&changes.files, |_| ControlFlow::Continue(()))
        .await
        .unwrap();
    assert!(report.files.is_empty());
}

#[tokio::test]
async fn edited_new_renamed_and_deleted_files_are_followed() {
    let library = library(&["deleted.txt", "edited.txt", "old.txt", "same.txt"]).await;
    library.sync().await;

    write(&library.docs.join("edited.txt"), "Something else entirely.");
    write(&library.docs.join("new/new.txt"), "New.");
    fs::remove_file(library.docs.join("deleted.txt")).unwrap();
    fs::rename(library.docs.join("old.txt"), library.docs.join("name.txt")).unwrap();
    assert_eq!(library.sync().await, ["edited.txt", "name.txt", "new.txt"]);
    assert_eq!(
        library.documents().await,
        ["edited.txt", "name.txt", "new.txt", "same.txt"]
    );
    let id = library.id("edited.txt").await;
    let stored = library.engine.store().source(&id).unwrap().unwrap();
    assert!(stored.record.content.starts_with("Something else"));

    // An edit that keeps the size shows in the time alone.
    write(&library.docs.join("same.txt"), "The text of SAME.txt.");
    age(&library.docs.join("same.txt"), 30);
    assert_eq!(library.sync().await, ["same.txt"]);
    assert!(library.sync().await.is_empty());
}

#[tokio::test]
async fn a_file_that_was_just_written_is_read_once_more() {
    let library = library(&[]).await;
    let file = library.docs.join("now.txt");
    fs::write(&file, "First.").unwrap();
    assert_eq!(library.sync().await, ["now.txt"]);
    // It could have been written again within the same tick of the clock.
    assert_eq!(library.sync().await, ["now.txt"]);
    age(&file, 60);
    library.sync().await;
    assert!(library.sync().await.is_empty());
}

#[tokio::test]
async fn a_document_taken_out_by_hand_comes_back_only_by_hand() {
    let library = library(&["a.txt", "b.txt"]).await;
    library.sync().await;
    let file = library.docs.join("a.txt");
    assert!(
        library
            .engine
            .remove(&library.id("a.txt").await)
            .await
            .unwrap()
    );

    write(&file, "Edited after it was removed.");
    assert!(library.sync().await.is_empty());
    // Also when the check was made before.
    let report = library.read(std::slice::from_ref(&file)).await;
    assert!(report.files.is_empty(), "{report:?}");
    assert_eq!(library.documents().await, ["b.txt"]);

    library
        .engine
        .ingest(std::slice::from_ref(&file), |_| ControlFlow::Continue(()))
        .await
        .unwrap();
    assert_eq!(library.documents().await, ["a.txt", "b.txt"]);
    write(&file, "It is followed again.");
    assert_eq!(library.sync().await, ["a.txt"]);
}

#[tokio::test]
async fn a_folder_that_is_gone_keeps_its_documents() {
    let library = library(&["a.txt"]).await;
    library.sync().await;
    let away = library.dir.path().join("unplugged");
    fs::rename(&library.docs, &away).unwrap();
    assert_eq!(
        library.changes().await.folders[0].state,
        FolderState::Missing
    );
    library.sync().await;
    // A mount point that stays behind, empty.
    fs::create_dir(&library.docs).unwrap();
    library.sync().await;
    assert_eq!(library.documents().await, ["a.txt"]);

    fs::remove_dir(&library.docs).unwrap();
    fs::rename(&away, &library.docs).unwrap();
    assert!(library.sync().await.is_empty(), "nothing to read again");
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_without_permission_is_reported_and_keeps_its_documents() {
    use std::os::unix::fs::PermissionsExt;
    let library = library(&["a.txt", "locked/b.txt"]).await;
    library.sync().await;
    let allow = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };

    allow(&library.docs.join("locked"), 0o000);
    if fs::read_dir(library.docs.join("locked")).is_ok() {
        return; // Running as root, who may read everything.
    }
    let folder = library.changes().await.folders.remove(0);
    assert_eq!((folder.state, folder.unreadable), (FolderState::Ready, 1));
    library.sync().await;
    allow(&library.docs.join("locked"), 0o755);

    allow(&library.docs, 0o000);
    let folder = library.changes().await.folders.remove(0);
    assert_eq!(folder.state, FolderState::NotAllowed);
    library.sync().await;
    allow(&library.docs, 0o755);
    assert_eq!(library.documents().await, ["a.txt", "b.txt"]);
}

#[tokio::test]
async fn a_damaged_file_is_tried_again_only_after_it_changed() {
    let library = library(&["good.txt"]).await;
    let file = library.docs.join("bad.pdf");
    write(&file, "not a PDF");
    library.sync().await;
    let changes = library.changes().await;
    assert!(changes.files.is_empty(), "{changes:?}");
    assert_eq!(changes.folders[0].unreadable, 1);
    write(&file, "still not a PDF");
    assert_eq!(library.sync().await, ["bad.pdf"]);
}

#[tokio::test]
async fn other_passage_settings_read_the_files_again() {
    let library = library(&["a.txt"]).await;
    library.sync().await;
    let mut other = config(library.dir.path());
    other.chunking.max_tokens_per_chunk = 100;
    let engine = open(other, true).await;
    let changes = engine.changes(std::slice::from_ref(&library.docs)).await;
    assert_eq!(names(&changes.unwrap().files), ["a.txt"]);
}

#[tokio::test]
async fn an_event_is_checked_without_its_whole_folder() {
    let library = library(&["a.txt", "sub/b.txt", "sub/c.txt", ".hidden/d.txt"]).await;
    let outside = library.dir.path().join("outside.txt");
    write(&outside, "Not watched.");
    let at = |file: &str| library.docs.join(file);

    let mixed = [at("a.txt"), at(".hidden/d.txt"), at("gone.txt"), outside];
    let changes = library.changes_at(&mixed).await;
    assert_eq!(names(&changes.files), ["a.txt"]);
    assert!(
        changes.folders.is_empty(),
        "no folder was checked completely"
    );
    let moved_in = library.changes_at(&[at("sub"), at("sub/b.txt")]).await;
    assert_eq!(names(&moved_in.files), ["b.txt", "c.txt"]);

    library.sync().await;
    fs::remove_dir_all(at("sub")).unwrap();
    fs::remove_file(at("a.txt")).unwrap();
    let pruned = library.engine.prune_watched(&[at("sub")]).await.unwrap();
    assert_eq!(pruned.removed.len(), 2);
    assert_eq!(library.documents().await, ["a.txt"]);
}

#[tokio::test]
async fn large_files_and_links_are_left_out() {
    let library = library(&["a.txt"]).await;
    let large = File::create(library.docs.join("large.pdf")).unwrap();
    large.set_len(MAX_DOCUMENT_BYTES + 1).unwrap();
    #[cfg(unix)]
    {
        let outside = library.dir.path().join("outside.txt");
        write(&outside, "Not watched.");
        std::os::unix::fs::symlink(&library.docs, library.docs.join("loop")).unwrap();
        std::os::unix::fs::symlink(&outside, library.docs.join("link.txt")).unwrap();
        let changes = library.changes_at(&[library.docs.join("link.txt")]).await;
        assert!(changes.files.is_empty());
    }
    let changes = library.changes().await;
    assert_eq!(names(&changes.files), ["a.txt"]);
    assert_eq!(changes.folders[0].too_large, 1);
}

#[tokio::test]
async fn only_ordinary_folders_can_be_watched() {
    let library = library(&["a.txt", "sub/b.txt"]).await;
    let engine = &library.engine;
    let by = library.docs.clone();
    let inner = engine
        .watch_folder(&library.docs.join("sub"))
        .await
        .unwrap();
    assert_eq!(inner, Watching::Covered { by });
    let root = library.docs.ancestors().last().unwrap();
    assert_eq!(
        engine.watch_folder(root).await.unwrap(),
        Watching::WholeDrive
    );
    let own = engine
        .watch_folder(&engine.config().data_dir)
        .await
        .unwrap();
    assert_eq!(own, Watching::OwnData);
    assert!(
        engine
            .watch_folder(&library.docs.join("a.txt"))
            .await
            .is_err()
    );
    assert!(
        engine
            .watch_folder(&library.docs.join("none"))
            .await
            .is_err()
    );

    // The folder above holds the index as well, which is passed over.
    let above = engine.watch_folder(library.dir.path()).await.unwrap();
    let Watching::Added { folder, replaced } = above else {
        panic!("{above:?}");
    };
    assert_eq!(replaced, std::slice::from_ref(&library.docs));
    write(&engine.config().data_dir.join("export.txt"), "Our own.");
    let changes = engine.changes(&[folder]).await.unwrap();
    assert_eq!(names(&changes.files), ["a.txt", "b.txt"]);
}

#[tokio::test]
async fn unwatching_can_take_the_documents_along() {
    let library = library(&["a.txt"]).await;
    let outside = library.dir.path().join("outside.txt");
    write(&outside, "Added by hand.");
    library
        .engine
        .ingest(&[outside], |_| ControlFlow::Continue(()))
        .await
        .unwrap();
    library.sync().await;

    let engine = &library.engine;
    assert!(engine.unwatch_folder(&library.docs, false).await.unwrap());
    assert!(library.changes().await.files.is_empty(), "not watched");
    assert_eq!(library.documents().await.len(), 2);

    engine.watch_folder(&library.docs).await.unwrap();
    // The folder can be gone by then.
    fs::remove_dir_all(&library.docs).unwrap();
    assert!(engine.unwatch_folder(&library.docs, true).await.unwrap());
    assert!(!engine.unwatch_folder(&library.docs, true).await.unwrap());
    assert_eq!(library.documents().await, ["outside.txt"]);
}

#[tokio::test]
async fn files_near_the_top_are_read_first() {
    let library = library(&["a/dump/1.txt", "a/dump/2.txt", "b/notes.txt", "letter.txt"]).await;
    let docs = std::slice::from_ref(&library.docs);
    let found = library.engine.changes(docs).await.unwrap();
    let names: Vec<_> = found
        .files
        .iter()
        .map(|file| file.file_name().unwrap().to_str().unwrap())
        .collect();
    assert_eq!(names, ["letter.txt", "notes.txt", "1.txt", "2.txt"]);
}
