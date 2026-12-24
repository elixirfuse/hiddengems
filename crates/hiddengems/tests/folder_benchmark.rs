//! Prints how long the checks of a large watched folder take, for docs/benchmarks.md:
//! `cargo test --release -p hiddengems --test folder_benchmark -- --ignored --nocapture`

use std::ops::ControlFlow;
use std::time::{Duration, Instant, SystemTime};

use hiddengems::{Config, Engine, EngineOptions, IgnoreRule};

const FILES: usize = 10_000;
const PER_FOLDER: usize = 100;

#[tokio::test]
#[ignore = "a measurement"]
async fn checking_ten_thousand_files() {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    let minute_ago = SystemTime::now() - Duration::from_secs(60);
    for at in 0..FILES {
        let folder = docs.join((at / PER_FOLDER).to_string());
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{at}.txt"));
        std::fs::write(&path, format!("Note number {at}.")).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(minute_ago).unwrap();
    }
    let mut config = Config {
        data_dir: dir.path().join("data"),
        ..Config::default()
    };
    // The app does without the pauses for cooling too, which would take most of the time.
    config.indexing.batches_before_cooldown = u32::MAX;
    let options = EngineOptions {
        fake_search_model: true,
        ..EngineOptions::default()
    };
    let engine = Engine::open(config, options).await.unwrap();
    engine.watch_folder(&docs).await.unwrap();
    let folders = engine.watched_folders().await.unwrap();

    println!("memory at the start: {}", memory());
    let started = Instant::now();
    let changes = engine.changes(&folders).await.unwrap();
    println!("first check: {:?}, {}", started.elapsed(), memory());
    assert_eq!(changes.files.len(), FILES);

    let started = Instant::now();
    let read = engine.sync_files(&changes.files, |_| ControlFlow::Continue(()));
    read.await.unwrap();
    println!("reading, stand-in model: {:?}", started.elapsed());
    drop((changes, engine));

    // As after a restart.
    let config = Config {
        data_dir: dir.path().join("data"),
        ..Config::default()
    };
    let engine = Engine::open(config, EngineOptions::default())
        .await
        .unwrap();
    let before = memory();
    for _ in 0..3 {
        let started = Instant::now();
        let changes = engine.changes(&folders).await.unwrap();
        let checked = started.elapsed();
        assert!(changes.files.is_empty());
        let pruned = engine.prune_watched(&folders).await.unwrap();
        assert!(pruned.removed.is_empty());
        let total = started.elapsed();
        println!("repeat: check {checked:?}, with deleted files {total:?}");
    }
    println!("memory: {before} before, {} after", memory());

    // None of them matches, so that every file is still compared with all.
    for at in 0..10 {
        let folder = dir.path().join(format!("elsewhere-{at}"));
        std::fs::create_dir(&folder).unwrap();
        let pattern = IgnoreRule::Pattern(format!("*.none{at}"));
        for rule in [IgnoreRule::Path(folder), pattern] {
            engine.ignore(&rule).await.unwrap();
        }
    }
    for _ in 0..3 {
        let started = Instant::now();
        let changes = engine.changes(&folders).await.unwrap();
        println!("unchanged, 20 ignore rules: {:?}", started.elapsed());
        assert!(changes.files.is_empty());
    }
}

/// What this process holds now, where `ps` can say.
fn memory() -> String {
    let id = std::process::id().to_string();
    let ps = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &id])
        .output();
    let kb = ps.ok().and_then(|ps| {
        String::from_utf8(ps.stdout)
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()
    });
    kb.map_or("unknown".to_owned(), |kb| format!("{} MB", kb / 1024))
}
