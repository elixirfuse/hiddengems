//! The app is killed in the middle of a meeting, as by a crash, and opened again. With the
//! real voice detector, whisper.cpp and search. Ignored because it needs those models, which
//! `real_meeting.rs` downloads.
//! `cargo test --test real_crash -- --ignored --nocapture`
#![cfg(target_os = "macos")]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hiddengems_app::record::{Sources, start};
use hiddengems_app::state::App;
use hiddengems_app::transcript::{catch_up, index_waiting};
use hiddengems_core::config::Config;

mod sample;
mod spoken;

use spoken::{Player, SAID, speech};

const VICTIM: &str = "HG_TEST_VICTIM_DATA_DIR";

/// The installed models with the library in `data_dir`.
fn app_in(data_dir: &Path) -> Arc<App> {
    let (_dir, _files, app) = sample::library();
    let config = Config {
        data_dir: data_dir.to_owned(),
        ..Config::clone(&*app.config().unwrap())
    };
    Arc::new(App::with_config(Ok(config)))
}

/// Records in the process that the test below kills. Does nothing when it is run by itself.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "part of the test below"]
async fn victim() {
    let Some(data_dir) = std::env::var_os(VICTIM) else {
        return;
    };
    let app = app_in(data_dir.as_ref());
    let samples = speech();
    start(&app, "Cut short".into(), move |_| {
        Ok(Sources {
            microphone: Box::new(Player {
                samples,
                at: 0,
                ended: None,
            }),
            system: None,
        })
    })
    .await
    .unwrap();
    std::future::pending::<()>().await;
}

/// The recording plays much faster than whisper.cpp transcribes, so all sentences are waiting
/// when the process is killed.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the downloaded models"]
async fn the_words_of_a_killed_app_are_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let audio = dir.path().join("audio");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "victim"])
        .env(VICTIM, dir.path())
        .spawn()
        .unwrap();
    let kept = || {
        let meetings = std::fs::read_dir(&audio).into_iter().flatten();
        let files = meetings.flat_map(|meeting| std::fs::read_dir(meeting.unwrap().path()));
        let names = files.flatten().map(|file| file.unwrap().file_name());
        names
            .filter(|name| name.to_string_lossy().ends_with(".wav"))
            .count()
    };
    let begun = Instant::now();
    while kept() < SAID.len() {
        assert!(
            begun.elapsed() < Duration::from_secs(60),
            "nothing was kept"
        );
        assert!(child.try_wait().unwrap().is_none(), "ended by itself");
        std::thread::sleep(Duration::from_millis(1));
    }
    child.kill().unwrap();
    child.wait().unwrap();

    let app = app_in(dir.path());
    let store = app.store().unwrap();
    let meeting = store.recent_events(2).unwrap().remove(0);
    let before = store.segments_of(&meeting.event_id).unwrap().len();
    println!("killed with {before} of {} sentences as text", SAID.len());
    let begun = Instant::now();
    let caught_up = catch_up(&app).await.unwrap();
    println!("recovered in {:?}", begun.elapsed());
    assert_eq!((caught_up.added, caught_up.problem), (1, None));
    assert_eq!(index_waiting(&app).await.unwrap().added, 1);

    let segments = store.segments_of(&meeting.event_id).unwrap();
    let transcript = segments
        .iter()
        .map(|segment| segment.text.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    println!("{transcript}");
    let at = |word: &str| {
        transcript
            .find(word)
            .unwrap_or_else(|| panic!("no {word:?}"))
    };
    assert!(at("release") < at("march") && at("march") < at("friday"));
    assert_eq!(std::fs::read_dir(&audio).unwrap().count(), 0);
}
