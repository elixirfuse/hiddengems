//! `hgem speakers` (AUD-10) through the real binary, over a meeting that was not recorded here.
#![cfg(feature = "audio")]

use std::path::Path;
use std::process::Command;

use hiddengems_core::store::{
    EventRow, EventSpeaker, FoundSpeakers, SegmentRow, SpeakerProfile, Store,
};

/// Exit code, stdout, stderr.
fn hg(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command.env_remove("RUST_LOG");
    let output = command
        .env("HG_EMBED_DUMMY", "1")
        .env("HG_DATA_DIR", dir)
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    (
        output.status.code().unwrap(),
        text(output.stdout),
        text(output.stderr),
    )
}

/// Two voices with a nickname in the meeting `call`, each with one line.
fn recorded() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(hg(dir.path(), &["status"]).0, 0);
    let database = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|end| end == "db"))
        .expect("a database");
    let store = Store::open(&database).unwrap();
    store
        .upsert_event(&EventRow {
            event_id: "call".into(),
            name: "Call".into(),
            started_at: 1,
            ended_at: Some(2_000),
            attendees: Vec::new(),
        })
        .unwrap();
    let voices = [("aaaa1111", "Blue Heron"), ("bbbb2222", "Red Starling")];
    let mut found = FoundSpeakers::default();
    for (n, (id, name)) in (0..).zip(voices) {
        let speaker = format!("Speaker {}", n + 1);
        let mut centroid = vec![0.0; 256];
        centroid[n as usize] = 1.0;
        found.lines.push(SegmentRow {
            id: None,
            event_id: "call".into(),
            channel: "Remote".into(),
            start_ms: n * 1_000,
            end_ms: n * 1_000 + 900,
            text: format!("This is line {n}."),
            speaker: speaker.clone(),
            confidence: None,
        });
        found.speakers.push(EventSpeaker {
            speaker,
            profile_id: Some(id.into()),
            talk_ms: 61_000,
        });
        found.new_profiles.push(SpeakerProfile {
            id: id.into(),
            name: name.into(),
            named: false,
            consent: true,
            embedding_model_id: "test/voice@256".into(),
            centroid: Some(centroid),
        });
    }
    store.store_speakers("call", &found).unwrap();
    dir
}

#[test]
fn a_new_name_is_in_the_list_and_in_the_index() {
    let dir = recorded();
    let run = |args: &[&str]| hg(dir.path(), args);
    let (code, list, _) = run(&["speakers", "list"]);
    assert_eq!(code, 0);
    assert!(
        list.contains("aaaa1111  Blue Heron  (1 meeting, nickname, remembered)"),
        "{list}"
    );

    let (code, out, error) = run(&["speakers", "rename", "blue heron", "Ana"]);
    assert_eq!((code, &*out), (0, "updated call\n"), "{error}");
    let (code, out, error) = run(&[
        "speakers",
        "rename",
        "--meeting",
        "call",
        "Red Starling",
        "Ben",
    ]);
    assert_eq!((code, &*out), (0, "updated call\n"), "{error}");
    let (_, list, _) = run(&["speakers", "list", "--meeting", "call"]);
    assert!(
        list.contains("Ana  (1:01)\n") && list.contains("Ben  (1:01)\n"),
        "{list}"
    );
    let (_, hits, _) = run(&["search", "line", "--json"]);
    assert!(
        hits.contains("Ana: This is line 0.") && hits.contains("Ben: This is line 1."),
        "{hits}"
    );
}

#[test]
fn a_name_that_is_taken_or_unknown_changes_nothing() {
    let dir = recorded();
    let run = |args: &[&str]| hg(dir.path(), args);
    assert_eq!(run(&["speakers", "rename", "aaaa", "Ana"]).0, 0);
    let (code, _, error) = run(&["speakers", "rename", "bbbb", "Ana"]);
    assert_eq!(code, 1);
    assert!(error.contains("hgem speakers merge"), "{error}");
    let (code, _, error) = run(&["speakers", "forget", "Ana", "nobody"]);
    assert_eq!(code, 1);
    assert!(error.contains("no voice nobody"), "{error}");
    let (_, list, _) = run(&["speakers", "list"]);
    assert_eq!(list.matches("remembered").count(), 2, "{list}");
}

#[test]
fn voices_are_merged_and_forgotten() {
    let dir = recorded();
    let run = |args: &[&str]| hg(dir.path(), args);
    let (code, out, error) = run(&["speakers", "merge", "bbbb", "aaaa"]);
    assert_eq!((code, &*out), (0, "updated call\n"), "{error}");
    let (_, list, _) = run(&["speakers", "list"]);
    assert_eq!(list.lines().count(), 1, "{list}");
    let (code, _, error) = run(&["speakers", "forget", "--all"]);
    assert_eq!(code, 0, "{error}");
    let (_, list, _) = run(&["speakers", "list"]);
    assert!(!list.contains("remembered"), "{list}");
}
