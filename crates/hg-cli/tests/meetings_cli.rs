//! `hgem meetings`, `insights` and `transcribe` through the real binary. The answer model is a
//! local mock server.
#![cfg(feature = "audio")]

use std::path::Path;
use std::process::{Command, Stdio};

use hiddengems_core::store::{EventRow, SegmentRow, Store};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Exit code, stdout, stderr.
fn hg(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    let output = command
        .env_remove("RUST_LOG")
        .env("HOME", dir)
        .env("HG_EMBED_DUMMY", "1")
        .env("HG_DATA_DIR", dir)
        .current_dir(dir)
        .stdin(Stdio::null())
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

/// Two meetings, `old` from 2001 and `new` from today, in which one line is said.
fn recorded() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("hiddengems.db")).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    for (id, started_at) in [("old", 1_000_000_000_000), ("new", now - 1_000)] {
        let event = EventRow {
            event_id: id.into(),
            name: format!("The {id} call"),
            started_at,
            ended_at: Some(started_at + 90_000),
            attendees: Vec::new(),
        };
        store.upsert_event(&event).unwrap();
        let line = SegmentRow {
            id: None,
            event_id: id.into(),
            channel: "Microphone".into(),
            start_ms: 0,
            end_ms: 900,
            text: format!("We ship the {id} version on Friday."),
            speaker: "Microphone".into(),
            confidence: None,
        };
        store.insert_segment(&line).unwrap();
    }
    dir
}

async fn answers(text: &str) -> MockServer {
    let delta = serde_json::json!({ "choices": [{ "delta": { "content": text } }] });
    let reply = format!("data: {delta}\n\ndata: [DONE]\n\n");
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(reply, "text/event-stream"))
        .mount(&server)
        .await;
    server
}

#[test]
fn meetings_are_listed_shown_renamed_and_deleted() {
    let dir = recorded();
    let run = |args: &[&str]| hg(dir.path(), &[&["meetings"], args].concat());
    let (code, all, _) = run(&["list"]);
    assert_eq!(code, 0);
    let lines: Vec<&str> = all.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("new ") && lines[0].ends_with("2 min  The new call"));
    assert!(lines[1].starts_with("old ") && lines[1].contains("2001-09-"));
    assert_eq!(run(&["list", "last 3 days"]).1.lines().count(), 1);
    assert_eq!(run(&["list", "2001-01-01"]).1, "no meetings\n");
    assert!(run(&["list", "soon"]).2.contains("not a time"));

    let (_, shown, _) = run(&["show", "last"]);
    assert!(shown.contains("We ship the new version on Friday."));
    let (code, _, error) = run(&["show", "all"]);
    assert!(code == 1 && error.contains("more than one meeting") && error.contains("old "));

    assert_eq!(run(&["rename", "old", " Kick-off "]).0, 0);
    assert!(run(&["show", "old"]).1.contains("Kick-off\n"));
    assert_eq!(run(&["rename", "old", " "]).0, 1);

    let (code, _, error) = run(&["delete", "old"]);
    assert!(code == 1 && error.contains("add --yes"), "{error}");
    assert_eq!(run(&["delete", "old", "--yes"]).0, 0);
    assert_eq!(run(&["list"]).1.lines().count(), 1);
    assert!(run(&["show", "old"]).2.contains("no meeting old"));
}

#[tokio::test(flavor = "multi_thread")]
async fn notes_are_saved_and_completed() {
    let dir = recorded();
    let server = answers("* **Release:** The new version ships on Friday.").await;
    let with = ["--answer-url", &server.uri(), "--answer-model", "gemma"];
    let run = |args: &[&str]| {
        hg(
            dir.path(),
            &[&with[..], &["meetings", "notes"], args].concat(),
        )
    };
    assert!(run(&["new"]).2.contains("has no notes"));
    assert!(run(&["new", "--enhance"]).2.contains("has no notes"));
    std::fs::write(dir.path().join("notes.txt"), "- release date\n").unwrap();
    assert_eq!(run(&["new", "notes.txt"]).0, 0);
    assert_eq!(run(&["new"]).1, "- release date\n");
    let (code, enhanced, error) = run(&["new", "--enhance", "--style", "short"]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(
        enhanced,
        "* **Release:** The new version ships on Friday.\n"
    );
    assert_eq!(run(&["new"]).1, "- release date\n", "stays as written");
    let shown = hg(dir.path(), &["meetings", "show", "new"]).1;
    assert!(shown.contains("## Notes\n\n* **Release:**"), "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_about_a_meeting_is_kept_with_it() {
    let dir = recorded();
    let server = answers("On Friday.").await;
    let with = |server: &MockServer, args: &[&str]| {
        let uri = server.uri();
        let servers = ["--answer-url", &uri, "--answer-model", "gemma", "insights"];
        hg(dir.path(), &[&servers[..], args].concat())
    };
    let (code, answer, error) = with(&server, &["last 2 days", "When do we ship?"]);
    assert_eq!(code, 0, "{error}");
    assert!(answer.starts_with("# The new call ("), "{answer}");
    assert!(answer.contains("## When do we ship?\n\nOn Friday.\n"));
    let request = server.received_requests().await.unwrap().pop().unwrap();
    let request = String::from_utf8(request.body).unwrap();
    assert!(request.contains("the new version") && !request.contains("the old version"));
    let shown = hg(dir.path(), &["meetings", "show", "new"]).1;
    assert!(shown.contains("## When do we ship?\n\nOn Friday."));

    let silent = answers("NO_ANSWER_FOUND").await;
    let (code, answer, _) = with(&silent, &["old", "Who pays?"]);
    assert_eq!(code, 0);
    assert!(answer.contains("## Who pays?\n\nThe meeting does not say.\n"));
    let shown = hg(dir.path(), &["meetings", "show", "old"]).1;
    assert!(!shown.contains("Who pays?"));
    // Three questions of its own, for each meeting.
    let (_, answer, _) = with(&server, &["all"]);
    assert_eq!(answer.matches("On Friday.").count(), 6);
    assert_eq!(with(&server, &["yesteryear"]).0, 1);
}

#[test]
fn transcribing_says_what_is_missing_before_there_is_a_meeting() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.wav"), "RIFF").unwrap();
    let (code, _, error) = hg(dir.path(), &["transcribe", "a.wav"]);
    assert!(
        code == 1 && error.contains("hgem models download"),
        "{error}"
    );
    let (code, _, error) = hg(dir.path(), &["transcribe", "a.wav", "b.wav", "--name", "x"]);
    assert!(code == 1 && error.contains("single file"), "{error}");
    assert_eq!(hg(dir.path(), &["meetings", "list"]).1, "no meetings\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn config_check_tries_the_server_for_recordings() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    let settings = format!(
        "[audio.asr]\nprovider = \"external\"\n\
         [providers.external_speech]\nbase_url = \"{}/v1\"\nmodel = \"whisper-1\"\n",
        server.uri()
    );
    std::fs::write(dir.path().join("own.toml"), settings).unwrap();
    let check = || hg(dir.path(), &["--config", "own.toml", "config", "check"]);
    let (code, text, _) = check();
    assert!(code == 1 && text.contains("recordings"), "{text}");
    Mock::given(method("POST"))
        .and(wiremock::matchers::path("/v1/audio/transcriptions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "text": "" })))
        .mount(&server)
        .await;
    let (code, text, error) = check();
    assert!(code == 0 && text.contains("whisper-1"), "{text}{error}");
}
