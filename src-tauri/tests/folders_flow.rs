//! Watched folders through the app's own code: they fill the library in the background and
//! never stand in the way. Only the search model is a stand-in.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use hiddengems::EngineOptions;
use hiddengems_app::folders::{Condition, Folders, list, unwatch, watch};
use hiddengems_app::follow;
use hiddengems_app::ignored::{self, Rule};
use hiddengems_app::ingest::import;
use hiddengems_app::library::{items, remove};
use hiddengems_app::state::App;
use hiddengems_core::config::Config;

struct Running {
    app: Arc<App>,
    /// How often the page was told that the library changed.
    changes: Arc<AtomicUsize>,
    docs: PathBuf,
    dir: tempfile::TempDir,
    background: tokio::task::JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.background.abort();
    }
}

fn run(search_model: bool, files: &[&str]) -> Running {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("Documents");
    std::fs::create_dir(&docs).unwrap();
    let docs = std::fs::canonicalize(docs).unwrap();
    for file in files {
        write(&docs.join(file));
    }
    let config = Config {
        data_dir: dir.path().join("data"),
        // Empty, or the models installed on this computer would count.
        models_dir_override: Some(dir.path().join("models")),
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: search_model,
        ..EngineOptions::default()
    };
    let app = Arc::new(App::new(Ok(config), options));
    let changes = Arc::new(AtomicUsize::new(0));
    let told = Arc::clone(&changes);
    let background = tokio::spawn(follow::run(Arc::clone(&app), move |library_changed| {
        told.fetch_add(usize::from(library_changed), Ordering::SeqCst);
    }));
    Running {
        app,
        changes,
        docs,
        dir,
        background,
    }
}

fn write(path: &Path) {
    std::fs::write(path, format!("The text of {}.", path.display())).unwrap();
    let file = std::fs::File::options().write(true).open(path).unwrap();
    let minute_ago = SystemTime::now() - Duration::from_secs(60);
    file.set_modified(minute_ago).unwrap();
}

impl Running {
    fn library(&self) -> Vec<String> {
        let items = items(&self.app.store().unwrap(), None).unwrap();
        let mut names: Vec<_> = items.into_iter().map(|item| item.name).collect();
        names.sort();
        names
    }

    async fn until(&self, what: &str, done: impl Fn(&Folders) -> bool) -> Folders {
        for _ in 0..400 {
            let folders = list(&self.app).await.unwrap();
            if done(&folders) {
                return folders;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{what}: {:?}", list(&self.app).await.unwrap());
    }

    async fn settled(&self, documents: usize) -> Folders {
        self.until("settled", |now| {
            !now.checking
                && now.left == 0
                && now
                    .folders
                    .iter()
                    .all(|folder| folder.state != Condition::Waiting)
                && now
                    .folders
                    .iter()
                    .map(|folder| folder.documents)
                    .sum::<usize>()
                    == documents
        })
        .await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chosen_folder_fills_the_library_and_stays_current() {
    let running = run(true, &["a.txt", "b.md", "clip.mp4"]);
    let (app, docs) = (&running.app, &running.docs);
    assert!(running.library().is_empty(), "nothing is read unasked");

    let drive = docs.ancestors().last().unwrap().to_owned();
    write(&docs.join("damaged.docx"));
    let refused = watch(app, vec![docs.clone(), drive, docs.join("none")]);
    let refused = refused.await.unwrap();
    assert_eq!(refused.len(), 2, "{refused:?}");
    let now = running.settled(2).await;
    assert_eq!(now.folders[0].state, Condition::Ready);
    assert!(now.problem.is_none() && !now.delayed);
    assert!(running.changes.load(Ordering::SeqCst) > 0);
    running
        .until("the damaged file", |now| now.folders[0].unreadable == 1)
        .await;

    write(&docs.join("new.txt"));
    std::fs::remove_file(docs.join("b.md")).unwrap();
    running
        .until("the changes", |_| running.library() == ["a.txt", "new.txt"])
        .await;

    // Taken out by hand, and the next full check leaves it out.
    let engine = app.engine().await.unwrap();
    let id = engine.document_at(&docs.join("a.txt")).await.unwrap();
    remove(app, id.unwrap(), None).await.unwrap();
    app.following.start_again();
    tokio::time::sleep(Duration::from_millis(500)).await;
    running.settled(1).await;
    assert_eq!(running.library(), ["new.txt"]);

    unwatch(app, docs, true).await.unwrap();
    assert!(running.library().is_empty());
    assert!(docs.join("new.txt").exists(), "the file itself stays");
    let now = running
        .until("no folder", |now| now.folders.is_empty())
        .await;
    assert_eq!(now.left, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn reading_in_the_background_makes_room_for_people() {
    let names: Vec<String> = (0..400).map(|at| format!("{at}.txt")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let running = run(true, &names);
    let app = &running.app;
    watch(app, vec![running.docs.clone()]).await.unwrap();
    running
        .until("reading", |now| {
            now.left > 0 || now.folders[0].documents > 0
        })
        .await;

    let mine = running.dir.path().join("mine.txt");
    write(&mine);
    let added = import(app, vec![mine], |_| {}).await.unwrap();
    assert_eq!(added.added, 1, "not `busy`");

    // Everything waits while a meeting is recorded or saved.
    let saving = app.begin_saving("meeting");
    let turn = app.background_turn().await;
    let before = running.library().len();
    drop(turn);
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let during = running.library().len();
    assert!(during <= before + 1, "{before} -> {during}");
    drop(saving);
    running.settled(400).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_search_model_it_says_so_and_waits() {
    let running = run(false, &["a.txt"]);
    watch(&running.app, vec![running.docs.clone()])
        .await
        .unwrap();
    let now = running
        .until("a problem", |now| now.problem.is_some())
        .await;
    assert_eq!(now.problem.unwrap().kind, "needs_search");
    assert!(!now.checking);
    assert_eq!(now.folders[0].state, Condition::Ready, "found, not read");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_folder_does_not_look_empty_before_its_check() {
    let running = run(true, &["a.txt"]);
    // As if macOS were still asking whether the folder may be read.
    running.background.abort();
    watch(&running.app, vec![running.docs.clone()])
        .await
        .unwrap();
    let now = list(&running.app).await.unwrap();
    assert_eq!(now.folders[0].state, Condition::Waiting);
    assert!(now.checking);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_ignored_leaves_and_comes_back_only_when_asked() {
    let running = run(true, &["a.txt", "list.csv"]);
    let (app, docs) = (&running.app, &running.docs);
    let old = docs.join("old");
    std::fs::create_dir(&old).unwrap();
    write(&old.join("b.txt"));
    watch(app, vec![docs.clone()]).await.unwrap();
    running.settled(3).await;

    let rules = vec![
        Rule::Path(old.clone()),
        Rule::Pattern("*.csv".into()),
        Rule::Path(docs.clone()),
        Rule::Pattern("a/b".into()),
    ];
    let before = ignored::preview(app, rules.clone()).await.unwrap();
    assert_eq!((before.documents, before.refused.len()), (2, 2));
    assert_eq!(before.accepted, rules[..2]);
    assert_eq!(running.library().len(), 3, "only asked");
    let done = ignored::add(app, rules.clone()).await.unwrap();
    assert_eq!((done.documents, done.refused.len()), (2, 2));
    assert_eq!(running.library(), ["a.txt"]);

    // New files show that the folders were looked at since.
    write(&old.join("c.txt"));
    write(&docs.join("more.csv"));
    write(&docs.join("new.txt"));
    running
        .until("the new file", |_| running.library().len() > 1)
        .await;
    running.settled(2).await;
    assert_eq!(running.library(), ["a.txt", "new.txt"]);
    let refused = watch(app, vec![old.clone()]).await.unwrap();
    assert!(refused[0].message.contains("ignored"), "{refused:?}");
    let added = import(app, vec![docs.clone()], |_| {}).await.unwrap();
    assert_eq!((added.added, added.unchanged), (0, 2));

    for rule in &rules[..2] {
        ignored::remove(app, rule.clone()).await.unwrap();
    }
    assert!(ignored::list(app).await.unwrap().is_empty());
    running.settled(6).await;
}
