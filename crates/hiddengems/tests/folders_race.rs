//! Watched folders while another program works in the same library.

use std::fs::{self, File};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, SystemTime};

use hiddengems::{Config, Engine, EngineOptions, FileOutcome, IngestEvent};
use hiddengems_core::store::{IgnoreKind, StampOutcome, Store};

struct Library {
    engine: Engine,
    /// In a watched folder.
    files: Vec<PathBuf>,
    _dir: tempfile::TempDir,
}

/// A watched folder with these files. `rest_ms` is how long each file waits between its
/// vectors and the moment it is stored.
async fn library(names: &[&str], rest_ms: u64) -> Library {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    fs::create_dir(&docs).unwrap();
    let docs = fs::canonicalize(docs).unwrap();
    let files: Vec<_> = names.iter().map(|name| docs.join(name)).collect();
    write(&files, "First");
    let mut config = Config {
        data_dir: dir.path().join("data"),
        ..Config::default()
    };
    config.indexing.batches_before_cooldown = 1;
    config.indexing.cooldown_ms = rest_ms;
    let options = EngineOptions {
        fake_search_model: true,
        ..EngineOptions::default()
    };
    let engine = Engine::open(config, options).await.unwrap();
    engine.watch_folder(&docs).await.unwrap();
    Library {
        engine,
        files,
        _dir: dir,
    }
}

/// Written a minute ago, as far as anyone can tell.
fn write(files: &[PathBuf], text: &str) {
    for path in files {
        fs::write(path, format!("{text}: {}", path.display())).unwrap();
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(60))
            .unwrap();
    }
}

impl Library {
    async fn ids(&self) -> Vec<Option<String>> {
        let mut ids = Vec::new();
        for file in &self.files {
            ids.push(self.engine.document_at(file).await.unwrap());
        }
        ids
    }

    /// As another program sees the library.
    fn elsewhere(&self) -> Store {
        Store::open(self.engine.config().db_path()).unwrap()
    }

    fn mark(&self, at: usize) -> Option<StampOutcome> {
        let uri = self.files[at].to_string_lossy();
        let stamp = self.engine.store().file_stamp(&uri).unwrap();
        stamp.map(|stamp| stamp.outcome)
    }
}

#[tokio::test]
async fn a_document_removed_before_its_turn_stays_out() {
    let library = library(&["a.txt", "b.txt"], 0).await;
    let (engine, files) = (&library.engine, &library.files);
    let go_on = |_: IngestEvent<'_>| ControlFlow::Continue(());
    engine.sync_files(files, go_on).await.unwrap();
    let b = library.ids().await.remove(1).expect("indexed");
    write(files, "Edited");

    let other = library.elsewhere();
    let report = engine
        .sync_files(files, |event| {
            if matches!(event, IngestEvent::Finished(file) if file.path == files[0]) {
                assert!(other.remove_document(&b).unwrap());
            }
            ControlFlow::Continue(())
        })
        .await
        .unwrap();
    assert_eq!(library.ids().await[1], None);
    assert_eq!(library.mark(1), Some(StampOutcome::Removed));
    assert_eq!(report.files.len(), 1, "{report:?}");
    assert!(!report.stopped, "nothing is left to do");
}

/// `hgem ignore` in a terminal, while the app reads a long folder.
#[tokio::test]
async fn a_file_that_is_ignored_during_the_run_stays_out() {
    let library = library(&["a.txt", "b.txt", "c.txt"], 500).await;
    let other = library.elsewhere();
    let report = library
        .engine
        .sync_files(&library.files, |event| {
            // The first is being read, the others wait.
            if matches!(event, IngestEvent::Started { path } if path == library.files[0]) {
                other.ignore(IgnoreKind::Pattern, "a.*", &[]).unwrap();
                let b = library.files[1].to_string_lossy();
                other.ignore(IgnoreKind::Path, &b, &[]).unwrap();
            }
            ControlFlow::Continue(())
        })
        .await
        .unwrap();
    let ids = library.ids().await;
    assert!(ids[0].is_none() && ids[1].is_none(), "{ids:?}");
    assert!(ids[2].is_some());
    assert_eq!(
        library.mark(0),
        None,
        "read again when it is not ignored any more"
    );
    assert_eq!(report.files.len(), 1, "{report:?}");
}

#[tokio::test]
async fn a_document_removed_while_its_file_is_read_stays_out_unless_added_by_hand() {
    let library = library(&["a.txt"], 1_000).await;
    let (engine, files) = (&library.engine, &library.files);
    let go_on = |_: IngestEvent<'_>| ControlFlow::Continue(());
    engine.sync_files(files, go_on).await.unwrap();

    let other = Arc::new(library.elsewhere());
    for by_hand in [false, true] {
        engine.ingest(files, go_on).await.unwrap();
        let id = library.ids().await.remove(0).expect("indexed");
        write(files, &format!("Edited {by_hand}"));
        let mut removing = None;
        let remove = |event: IngestEvent<'_>| {
            if matches!(event, IngestEvent::Started { .. }) {
                let (other, id) = (Arc::clone(&other), id.clone());
                removing = Some(thread::spawn(move || {
                    thread::sleep(Duration::from_millis(300));
                    other.remove_document(&id).unwrap()
                }));
            }
            ControlFlow::Continue(())
        };
        let report = if by_hand {
            engine.ingest(files, remove).await.unwrap()
        } else {
            engine.sync_files(files, remove).await.unwrap()
        };
        assert!(removing.unwrap().join().unwrap(), "there was a document");
        assert_eq!(library.ids().await[0].is_some(), by_hand);
        let expected = if by_hand {
            StampOutcome::Indexed
        } else {
            StampOutcome::Removed
        };
        assert_eq!(library.mark(0), Some(expected));
        assert_eq!(report.files.len(), usize::from(by_hand), "{report:?}");
        assert!(!report.stopped);
    }
}

/// Takes 15 seconds, because each write waits that long in all before it gives up.
#[tokio::test]
async fn a_library_locked_by_another_program_does_not_end_the_run() {
    let library = library(&["a.txt", "b.txt"], 0).await;
    let (engine, files) = (&library.engine, &library.files);
    let other = library.elsewhere();
    let (release, released) = mpsc::channel::<()>();
    let (locked, is_locked) = mpsc::channel();
    let holder = thread::spawn(move || {
        other.update_kv("test.lock", |_| {
            locked.send(()).unwrap();
            // The end of the test releases it too.
            let _ = released.recv();
        })
    });

    let mut release = Some(release);
    let mut holder = Some(holder);
    is_locked.recv().unwrap();
    let report = engine
        .ingest(files, |event| {
            if matches!(event, IngestEvent::Started { path } if path == files[1]) {
                release = None;
                holder.take().unwrap().join().unwrap().unwrap();
            }
            ControlFlow::Continue(())
        })
        .await
        .unwrap();
    let outcomes: Vec<_> = report.files.iter().map(|file| &file.outcome).collect();
    assert!(
        matches!(
            outcomes[..],
            [FileOutcome::Failed(_), FileOutcome::Indexed { .. }]
        ),
        "{report:?}"
    );
}
