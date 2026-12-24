//! What a recording that was cut short leaves for the next one.
#![cfg(feature = "record")]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hiddengems::meetings;
use hiddengems::{Config, Engine, EngineOptions};
use hiddengems_audio::wav::write_wav;
use hiddengems_core::store::{EventRow, SegmentRow, Store};

/// Reads transcripts at once, or with a pause that no test waits for.
fn engine(dir: &Path, store: &Arc<Store>, server: &str, slow: bool) -> Engine {
    let mut config = Config {
        data_dir: dir.to_owned(),
        models_dir_override: Some(dir.join("models")),
        ..Config::default()
    };
    config.audio.asr.provider = "external".into();
    config.providers.external_speech.base_url = Some(server.into());
    config.providers.external_speech.model = Some("test".into());
    if slow {
        config.indexing.batches_before_cooldown = 1;
        config.indexing.cooldown_ms = 600_000;
    }
    let options = EngineOptions {
        fake_search_model: true,
        ..EngineOptions::default()
    };
    Engine::with_store(config, Arc::clone(store), options)
}

const NO_SERVER: &str = "http://127.0.0.1:9/v1";

fn says(store: &Store, event_id: &str, start_ms: i64, text: &str) {
    store
        .insert_segment(&SegmentRow {
            id: None,
            event_id: event_id.into(),
            channel: "Microphone".into(),
            start_ms,
            end_ms: start_ms + 900,
            text: text.into(),
            speaker: "Microphone".into(),
            confidence: None,
        })
        .unwrap();
}

fn meeting(store: &Store, event_id: &str) {
    store
        .upsert_event(&EventRow {
            event_id: event_id.into(),
            name: "Call".into(),
            started_at: 1,
            ended_at: None,
            attendees: Vec::new(),
        })
        .unwrap();
    says(store, event_id, 0, "We ship on Friday.");
}

fn indexed(store: &Store, event_id: &str) -> Option<String> {
    let document = meetings::transcript_document(store, event_id).unwrap()?;
    Some(store.source(&document).unwrap().unwrap().record.content)
}

/// A speech server that hears the same in everything. Ends with the test.
fn speech_server(heard: &'static str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut request = BufReader::new(stream.unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                request.read_line(&mut line).unwrap();
                let line = line.trim().to_lowercase();
                if let Some(value) = line.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if line.is_empty() {
                    break;
                }
            }
            let mut body = vec![0; length];
            request.read_exact(&mut body).unwrap();
            let answer = format!("{{\"text\":\"{heard}\"}}");
            write!(
                request.get_mut(),
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            )
            .unwrap();
        }
    });
    address
}

#[tokio::test]
async fn a_meeting_that_was_never_indexed_is_indexed_with_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    for event in ["cut-short", "new", "running"] {
        meeting(&store, event);
    }
    // As another program that is recording has it.
    let running = dir.path().join("audio").join("running");
    fs::create_dir_all(&running).unwrap();
    let lock = File::create(running.join("lock")).unwrap();
    lock.try_lock().unwrap();

    let engine = engine(dir.path(), &store, NO_SERVER, false);
    let finished = engine.finish_meetings("new").await.unwrap();
    assert_eq!(finished.problems, [""; 0]);
    assert_eq!(finished.indexed, ["new", "cut-short"]);
    assert_eq!(indexed(&store, "running"), None);
    let again = engine.finish_meetings("new").await.unwrap();
    assert_eq!(again.indexed, ["new"], "nothing is left to do");
}

#[tokio::test]
async fn recovered_words_are_found_after_the_next_recording_if_this_one_ends_too_early() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    meeting(&store, "a-new");
    meeting(&store, "b-old");
    let server = speech_server("Priya calls the bank.");
    let quick = engine(dir.path(), &store, &server, false);
    quick.index_meeting("b-old").await.unwrap().unwrap();
    let audio = dir.path().join("audio").join("b-old");
    fs::create_dir_all(&audio).unwrap();
    let piece = audio.join("0000001000-0000002000-Microphone-0.wav");
    write_wav(&piece, 16_000, &[0.1; 16_000]).unwrap();

    // It never gets further than the first of the two.
    let slow = engine(dir.path(), &store, &server, true);
    let out_of_date = async {
        while store.segments_of("b-old").unwrap().len() < 2 || indexed(&store, "b-old").is_some() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        _ = slow.finish_meetings("a-new") => panic!("the pause is longer"),
        () = out_of_date => {}
        () = tokio::time::sleep(Duration::from_secs(20)) => panic!("search has the old text"),
    }
    assert!(!audio.exists(), "nothing else points to this meeting");

    let finished = quick.finish_meetings("a-new").await.unwrap();
    assert_eq!(finished.indexed, ["a-new", "b-old"]);
    let text = indexed(&store, "b-old").unwrap();
    assert_eq!(text, "We ship on Friday.\nPriya calls the bank.");
}

#[tokio::test]
async fn words_stored_before_a_recovery_failed_reach_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    meeting(&store, "new");
    meeting(&store, "old");
    let engine = engine(dir.path(), &store, NO_SERVER, false);
    engine.index_meeting("old").await.unwrap().unwrap();
    // One piece got its text, and then something failed: a folder cannot be a lock file.
    says(&store, "old", 1_000, "Priya calls the bank.");
    fs::create_dir_all(dir.path().join("audio").join("old").join("lock")).unwrap();
    let finished = engine.finish_meetings("new").await.unwrap();
    assert_eq!(finished.problems.len(), 1);
    let text = indexed(&store, "old").unwrap();
    assert_eq!(text, "We ship on Friday.\nPriya calls the bank.");
}

#[tokio::test]
async fn a_sound_file_is_added_once_and_other_files_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let engine = engine(dir.path(), &store, NO_SERVER, false);
    let sound = dir.path().join("Interview.wav");
    write_wav(&sound, 16_000, &[0.1; 1_600]).unwrap();
    let digest = hiddengems_core::index::hex_digest_of_file(&sound).unwrap();
    let id = format!("audio-{}", &digest[..16]);
    meeting(&store, &id);
    let copy = dir.path().join("copy.wav");
    fs::copy(&sound, &copy).unwrap();
    let added = engine.add_recording(&copy, None).await.unwrap();
    assert_eq!((added.event_id, added.is_new), (id, false));

    let song = dir.path().join("song.mp3");
    fs::write(&song, "ID3 and so on, not a WAV").unwrap();
    let error = engine.add_recording(&song, None).await.unwrap_err();
    assert!(error.to_string().contains("not a WAV file"), "{error}");
}

/// Needs the model `silero-vad` in `HG_MODELS_DIR`, ONNX Runtime (`HG_ORT_DYLIB`) and a WAV file
/// with speech, `HG_TEST_SPEECH`. On macOS `say -o speech.wav --data-format=LEI16@22050 "..."`
/// makes one.
#[tokio::test]
#[ignore = "needs a model and a recording"]
async fn real_speech_in_a_file_becomes_an_indexed_meeting() {
    let path = |name: &str| std::path::PathBuf::from(std::env::var_os(name).expect(name));
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let server = speech_server("We ship on Monday.");
    let made = engine(dir.path(), &store, &server, false);
    let config = Config {
        models_dir_override: Some(path("HG_MODELS_DIR")),
        ..Config::clone(made.config())
    };
    let options = EngineOptions {
        fake_search_model: true,
        onnx_runtime: Some(path("HG_ORT_DYLIB")),
        ..EngineOptions::default()
    };
    let engine = Engine::with_store(config, Arc::clone(&store), options);
    let sound = path("HG_TEST_SPEECH");
    let added = engine.add_recording(&sound, Some("Plan")).await.unwrap();
    assert!(added.is_new);
    let finished = engine.finish_meetings(&added.event_id).await.unwrap();
    assert_eq!(finished.problems, [""; 0]);
    assert_eq!(finished.indexed, [&*added.event_id]);
    let text = indexed(&store, &added.event_id).unwrap();
    assert!(text.starts_with("We ship on Monday."), "{text}");
    let event = store.event(&added.event_id).unwrap().unwrap();
    assert_eq!(event.name, "Plan");
    assert!(event.started_at < event.ended_at.unwrap());
    assert!(!engine.add_recording(&sound, None).await.unwrap().is_new);
    assert!(
        !meetings::audio_dir(engine.config())
            .join(&event.event_id)
            .exists()
    );
}
