//! Keeping files and folders out of the library (IDX-22).

use std::fs::{self, File};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use hiddengems::folders::{Reading, Seen};
use hiddengems::{Config, Engine, EngineOptions, IgnoreRule, Ignoring, Watching};

const FILES: [&str; 6] = [
    "keep.txt",
    "list.csv",
    "old/[2024]/a.txt",
    "old/[2024]/deep/b.txt",
    "old/keep.txt",
    "work/drafts/c.txt",
];

struct Library {
    engine: Engine,
    /// Its real path.
    docs: PathBuf,
    _dir: tempfile::TempDir,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    let minute_ago = SystemTime::now() - Duration::from_secs(60);
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(minute_ago).unwrap();
}

/// A folder with [`FILES`], not read yet.
async fn library() -> Library {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    for file in FILES {
        write(&docs.join(file), &format!("The text of {file}."));
    }
    let docs = fs::canonicalize(docs).unwrap();
    let mut config = Config {
        data_dir: dir.path().join("data"),
        ..Config::default()
    };
    // Pauses to cool down.
    config.indexing.batches_before_cooldown = u32::MAX;
    let options = EngineOptions {
        fake_search_model: true,
        ..EngineOptions::default()
    };
    let engine = Engine::open(config, options).await.unwrap();
    Library {
        engine,
        docs,
        _dir: dir,
    }
}

async fn watched() -> Library {
    let library = library().await;
    library.engine.watch_folder(&library.docs).await.unwrap();
    library.sync().await;
    assert_eq!(library.documents().await, FILES);
    library
}

fn pattern(text: &str) -> IgnoreRule {
    IgnoreRule::Pattern(text.into())
}

impl Library {
    fn path(&self, inside: &str) -> IgnoreRule {
        IgnoreRule::Path(self.docs.join(inside))
    }

    fn inside(&self, path: &Path) -> String {
        let inside = path.strip_prefix(&self.docs).unwrap();
        inside.to_string_lossy().replace('\\', "/")
    }

    async fn ignore(&self, rule: &IgnoreRule) -> usize {
        let preview = self.engine.ignore_preview(rule).await.unwrap();
        let done = self.engine.ignore(rule).await.unwrap();
        assert_eq!(preview, done);
        let Ignoring::Ignored { documents } = done else {
            panic!("{rule:?}: {done:?}");
        };
        documents
    }

    async fn ingest(&self, path: &Path) {
        let go_on = |_: hiddengems::IngestEvent<'_>| ControlFlow::Continue(());
        let report = self.engine.ingest(&[path.to_owned()], go_on).await.unwrap();
        assert_eq!(report.failures().count(), 0);
    }

    /// A full round for the watched folder.
    async fn sync(&self) {
        let folders = std::slice::from_ref(&self.docs);
        let changes = self.engine.changes(folders).await.unwrap();
        self.engine
            .sync_files(&changes.files, |_| ControlFlow::Continue(()))
            .await
            .unwrap();
        self.engine.prune_watched(folders).await.unwrap();
    }

    async fn documents(&self) -> Vec<String> {
        let documents = self.engine.list().await.unwrap();
        let mut found = Vec::new();
        for document in documents {
            let source = self.engine.store().source(&document.document_id);
            let link = source.unwrap().unwrap().record.source_link;
            found.push(self.inside(Path::new(&link)));
        }
        found.sort();
        found
    }

    /// What a walk of the watched folder finds, which is also what events are matched with.
    async fn walk(&self) -> Vec<String> {
        let rules = self.engine.rules(Reading::Watched).await.unwrap();
        let mut found = Vec::new();
        rules.walk(&self.docs, |seen| {
            if let Seen::Document(path, _) = seen {
                found.push(self.inside(&path));
            }
        });
        for file in FILES {
            let reached = rules.reaches(&self.docs, &self.docs.join(file));
            assert_eq!(reached, found.iter().any(|at| at == file), "{file}");
        }
        found.sort();
        found
    }
}

#[tokio::test]
async fn an_ignored_folder_leaves_and_stays_out_until_it_is_allowed_again() {
    let library = watched().await;
    // Brackets are a pattern in gitignore, and here only a name.
    let rule = library.path("old/[2024]");
    assert_eq!(library.ignore(&rule).await, 2);
    let rest = ["keep.txt", "list.csv", "old/keep.txt", "work/drafts/c.txt"];
    assert_eq!(library.documents().await, rest);
    assert_eq!(library.walk().await, rest);
    assert!(library.docs.join("old/[2024]/a.txt").exists());

    write(&library.docs.join("old/[2024]/a.txt"), "Edited.");
    write(&library.docs.join("old/[2024]/new.txt"), "New.");
    library.sync().await;
    assert_eq!(library.documents().await, rest);
    // An event that came before the rule did.
    let late = [library.docs.join("old/[2024]/a.txt")];
    assert!(
        library
            .engine
            .changes(&late)
            .await
            .unwrap()
            .files
            .is_empty()
    );
    let report = library
        .engine
        .sync_files(&late, |_| ControlFlow::Continue(()))
        .await;
    assert!(report.unwrap().files.is_empty());

    assert_eq!(
        library.engine.ignored().await.unwrap(),
        std::slice::from_ref(&rule)
    );
    assert!(library.engine.stop_ignoring(&rule).await.unwrap());
    assert!(!library.engine.stop_ignoring(&rule).await.unwrap());
    fs::remove_file(library.docs.join("old/[2024]/new.txt")).unwrap();
    library.sync().await;
    assert_eq!(library.documents().await, FILES);
}

#[tokio::test]
async fn files_and_patterns_work_the_same_way() {
    let library = watched().await;
    assert_eq!(library.ignore(&library.path("keep.txt")).await, 1);
    assert_eq!(library.ignore(&pattern("*.CSV")).await, 1);
    assert_eq!(library.ignore(&pattern(" drafts/ ")).await, 1);
    let rest = ["old/[2024]/a.txt", "old/[2024]/deep/b.txt", "old/keep.txt"];
    assert_eq!(library.documents().await, rest);
    assert_eq!(library.walk().await, rest);
    library.sync().await;
    assert_eq!(library.documents().await, rest);
    let rules = library.engine.ignored().await.unwrap();
    assert_eq!(
        rules,
        [
            library.path("keep.txt"),
            pattern("*.CSV"),
            pattern("drafts/")
        ]
    );
}

#[tokio::test]
async fn a_folder_that_is_read_once_leaves_them_out_too() {
    let library = library().await;
    library.ignore(&library.path("old/[2024]")).await;
    library.ignore(&pattern("drafts/")).await;
    #[cfg(unix)]
    let named = {
        // Rules hold real paths, and this is not one.
        let link = library.docs.with_file_name("link");
        std::os::unix::fs::symlink(&library.docs, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let named = library.docs.clone();
    library.ingest(&named).await;
    let rest = ["keep.txt", "list.csv", "old/keep.txt"];
    assert_eq!(library.documents().await, rest);

    // Who names it wants it.
    library.ingest(&library.docs.join("old/[2024]")).await;
    library
        .ingest(&library.docs.join("work/drafts/c.txt"))
        .await;
    assert_eq!(library.documents().await, FILES);
    // Nothing tells that `drafts` was inside the folder that was read.
    assert_eq!(library.ignore(&pattern("drafts/")).await, 0);
    assert_eq!(library.ignore(&pattern("?.txt")).await, 3);
}

#[tokio::test]
async fn a_document_removed_by_hand_stays_out_after_its_folder_is_allowed_again() {
    let library = watched().await;
    let file = library.docs.join("old/keep.txt");
    let id = library.engine.document_at(&file).await.unwrap().unwrap();
    library.engine.remove(&id).await.unwrap();
    let rule = library.path("old");
    assert_eq!(library.ignore(&rule).await, 2);
    library.engine.stop_ignoring(&rule).await.unwrap();
    library.sync().await;
    assert!(!library.documents().await.contains(&"old/keep.txt".into()));
    assert_eq!(library.documents().await.len(), FILES.len() - 1);
}

#[tokio::test]
async fn what_makes_no_sense_is_refused_and_changes_nothing() {
    let library = watched().await;
    let engine = &library.engine;
    let folder = library.docs.clone();
    let expected = Ignoring::Watched { folder };
    let parent = library.docs.parent().unwrap().to_owned();
    for path in [library.docs.clone(), parent] {
        let answer = engine.ignore(&IgnoreRule::Path(path)).await.unwrap();
        assert_eq!(answer, expected);
    }
    let answer = engine.ignore(&pattern("old/keep.txt")).await.unwrap();
    assert_eq!(answer, Ignoring::BadPattern);
    // A typing mistake must not look like a rule.
    assert!(engine.ignore(&library.path("odl")).await.is_err());
    assert_eq!(engine.ignored().await.unwrap(), []);
    assert_eq!(library.documents().await, FILES);
}

#[tokio::test]
async fn an_ignored_folder_is_not_called_watched() {
    let library = watched().await;
    library.ignore(&library.path("old")).await;
    let inside = library.docs.join("old/[2024]");
    let answer = library.engine.watch_folder(&inside).await.unwrap();
    assert_eq!(answer, Watching::Ignored);
    // Gone from the disk, it can still be taken off the list.
    fs::remove_dir_all(library.docs.join("old")).unwrap();
    assert!(
        library
            .engine
            .stop_ignoring(&library.path("old"))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_drive_that_is_gone_keeps_its_documents() {
    let library = watched().await;
    library.ignore(&library.path("old")).await;
    let away = library.docs.with_file_name("unplugged");
    fs::rename(&library.docs, &away).unwrap();
    library.sync().await;
    let rest = ["keep.txt", "list.csv", "work/drafts/c.txt"];
    assert_eq!(library.documents().await, rest);
    // A pattern needs no disk to find them.
    assert_eq!(library.ignore(&pattern("drafts/")).await, 1);
}
