//! Names of voices, and the transcripts that carry them.
#![cfg(feature = "meetings")]

use std::path::Path;
use std::time::Duration;

use hiddengems::meetings::{self, Names};
use hiddengems::{Config, Engine, EngineOptions, SourceType};
use hiddengems_core::store::{
    EventRow, EventSpeaker, FoundSpeakers, SegmentRow, SpeakerProfile, Store,
};

fn config(dir: &Path) -> Config {
    Config {
        data_dir: dir.to_owned(),
        models_dir_override: Some(dir.join("models")),
        embedding_provider: "mock".into(),
        ..Config::default()
    }
}

fn print(at: &[(usize, f32)]) -> Option<Vec<f32>> {
    let mut print = vec![0.0; 256];
    at.iter().for_each(|(n, value)| print[*n] = *value);
    Some(print)
}

fn voice(id: &str, name: &str, centroid: Option<Vec<f32>>) -> SpeakerProfile {
    SpeakerProfile {
        id: id.into(),
        name: name.into(),
        named: false,
        consent: centroid.is_some(),
        embedding_model_id: "test/voice@256".into(),
        centroid,
    }
}

/// A meeting in which each voice, or nobody known, says one line.
fn meeting(store: &Store, event_id: &str, voices: &[Option<SpeakerProfile>]) {
    store
        .upsert_event(&EventRow {
            event_id: event_id.into(),
            name: format!("Call {event_id}"),
            started_at: 1,
            ended_at: None,
            attendees: Vec::new(),
        })
        .unwrap();
    let label = |n: usize| format!("Speaker {}", n + 1);
    let found = FoundSpeakers {
        lines: (0..voices.len())
            .map(|n| SegmentRow {
                id: None,
                event_id: event_id.into(),
                channel: "Microphone".into(),
                start_ms: n as i64 * 1_000,
                end_ms: n as i64 * 1_000 + 900,
                text: format!("line {n}"),
                speaker: label(n),
                confidence: None,
            })
            .collect(),
        speakers: (0..)
            .zip(voices)
            .map(|(n, voice)| EventSpeaker {
                speaker: label(n),
                profile_id: voice.as_ref().map(|voice| voice.id.clone()),
                talk_ms: 900,
            })
            .collect(),
        new_profiles: voices.iter().flatten().cloned().collect(),
        ..FoundSpeakers::default()
    };
    store.store_speakers(event_id, &found).unwrap();
}

struct Shelf {
    dir: tempfile::TempDir,
    store: Store,
}

impl Shelf {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            store: Store::open_in_memory().unwrap(),
        }
    }

    fn name(&self, event: &str, speaker: &str, name: &str) -> Vec<String> {
        let config = config(self.dir.path());
        meetings::name_speaker(&self.store, &config, event, speaker, name)
            .unwrap()
            .expect("the meeting has the speaker")
    }

    fn text(&self, event: &str) -> String {
        meetings::transcript(&self.store, event).unwrap()
    }
}

#[test]
fn a_nickname_that_gets_a_name_has_it_everywhere() {
    let shelf = Shelf::new();
    let heron = voice("a", "Blue Heron", print(&[(0, 1.0)]));
    let finch = voice("b", "Red Finch", print(&[(1, 1.0)]));
    meeting(
        &shelf.store,
        "m1",
        &[Some(heron.clone()), Some(finch.clone())],
    );
    meeting(&shelf.store, "m2", &[None, Some(heron)]);
    assert_eq!(shelf.text("m1"), "Blue Heron: line 0\nRed Finch: line 1");
    assert_eq!(shelf.name("m1", "Speaker 1", " Ana "), ["m1", "m2"]);
    assert_eq!(shelf.text("m2"), "Speaker 1: line 0\nAna: line 1");

    // A second voice with that name is the same person.
    assert_eq!(shelf.name("m1", "Speaker 2", "ana"), ["m1", "m2"]);
    assert_eq!(meetings::voices(&shelf.store).unwrap().len(), 1);
    // Another spelling is a new name, the same one is nothing new.
    assert_eq!(shelf.name("m1", "Speaker 1", "ANA").len(), 2);
    assert!(shelf.name("m1", "Speaker 1", "ANA").is_empty());
    let config = config(shelf.dir.path());
    for bad in ["  ", "two\nlines", &"long".repeat(40)] {
        meetings::name_speaker(&shelf.store, &config, "m1", "Speaker 1", bad).unwrap_err();
    }
}

#[test]
fn putting_right_a_wrong_name_leaves_both_people_alone() {
    let shelf = Shelf::new();
    let ana = voice("a", "Blue Heron", print(&[(0, 1.0)]));
    let ben = voice("b", "Red Finch", print(&[(1, 1.0)]));
    meeting(&shelf.store, "m1", &[Some(ana), Some(ben)]);
    shelf.name("m1", "Speaker 1", "Ana");
    shelf.name("m1", "Speaker 2", "Ben");
    let known = |id| shelf.store.speaker_profile(id).unwrap();
    meeting(&shelf.store, "m2", &[known("a"), None]);
    assert_eq!(shelf.name("m2", "Speaker 1", "Ben"), ["m2"]);
    assert_eq!(shelf.text("m2"), "Ben: line 0\nSpeaker 2: line 1");
    assert_eq!(shelf.text("m1"), "Ana: line 0\nBen: line 1");
    assert_eq!(known("a").unwrap().centroid, print(&[(0, 1.0)]));

    assert!(meetings::split_speaker(&shelf.store, "m2", "Speaker 1").unwrap());
    assert_eq!(shelf.text("m2"), "Speaker 1: line 0\nSpeaker 2: line 1");
    assert_eq!(meetings::voices(&shelf.store).unwrap().len(), 2);
}

#[test]
fn a_voice_can_be_the_user() {
    let shelf = Shelf::new();
    let heron = voice("a", "Blue Heron", print(&[(0, 1.0)]));
    meeting(&shelf.store, "m1", &[Some(heron.clone()), None]);
    meeting(&shelf.store, "m2", &[Some(heron), None]);
    assert_eq!(shelf.name("m1", "Speaker 1", "you"), ["m1", "m2"]);
    assert_eq!(shelf.text("m2"), "You: line 0\nSpeaker 2: line 1");
    let voices = meetings::voices(&shelf.store).unwrap();
    assert_eq!((voices.len(), &*voices[0].id), (1, "you"));
    assert!(voices[0].remembered, "the next room is recognized");
}

#[test]
fn a_name_without_a_fingerprint_stays_in_its_meeting() {
    let shelf = Shelf::new();
    meeting(&shelf.store, "m1", &[None, None]);
    assert_eq!(shelf.name("m1", "Speaker 2", "Ana"), ["m1"]);
    assert_eq!(shelf.text("m1"), "Speaker 1: line 0\nAna: line 1");
    assert!(!meetings::voices(&shelf.store).unwrap()[0].remembered);
}

#[test]
fn a_likeness_is_only_suggested_and_never_within_a_meeting() {
    let shelf = Shelf::new();
    let ana = voice("a", "Blue Heron", print(&[(0, 1.0)]));
    let like_ana = |id: &str| voice(id, id, print(&[(0, 0.6), (1, 0.8)]));
    meeting(&shelf.store, "m1", &[Some(ana), Some(like_ana("b"))]);
    meeting(&shelf.store, "m2", &[Some(like_ana("c"))]);
    let suggested = |id| meetings::suggestion(&shelf.store, id).unwrap();
    assert_eq!(suggested("c"), None, "nobody has a name");
    shelf.name("m1", "Speaker 1", "Ana");
    assert_eq!(suggested("c").unwrap().name, "Ana");
    assert_eq!(suggested("b"), None, "both spoke in m1");
    assert_eq!(suggested("a"), None, "has a name");
}

#[test]
fn recorded_seconds_go_with_the_name_the_fingerprint_or_the_meeting() {
    let shelf = Shelf::new();
    let config = config(shelf.dir.path());
    let samples = meetings::samples_dir(&config);
    std::fs::create_dir_all(&samples).unwrap();
    let left = || {
        let entries = std::fs::read_dir(&samples).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let voices = ["a", "b", "c"].map(|id| Some(voice(id, id, print(&[(0, 1.0)]))));
    meeting(&shelf.store, "m1", &voices);
    for id in ["a", "b", "c"] {
        std::fs::write(samples.join(format!("{id}.wav")), "sound").unwrap();
    }
    shelf.name("m1", "Speaker 1", "Ana");
    assert_eq!(left(), ["b.wav", "c.wav"]);
    meetings::forget_voice(&shelf.store, &config, "b").unwrap();
    assert_eq!(left(), ["c.wav"]);
    assert!(meetings::delete_meeting(&shelf.store, &config, "m1").unwrap());
    assert!(left().is_empty());
    let voices = meetings::voices(&shelf.store).unwrap();
    assert_eq!((voices.len(), &*voices[0].name), (1, "Ana"));
    assert_eq!(meetings::forget_all(&shelf.store, &config).unwrap().0, 1);
    assert!(!meetings::voices(&shelf.store).unwrap()[0].remembered);
}

#[test]
fn a_channel_only_stands_for_the_user_until_the_speakers_are_known() {
    let shelf = Shelf::new();
    let mut line = SegmentRow {
        id: None,
        event_id: "m1".into(),
        channel: "Microphone".into(),
        start_ms: 0,
        end_ms: 1,
        text: "um".into(),
        speaker: "Microphone".into(),
        confidence: None,
    };
    assert_eq!(Names::default().of(&line), Some("You"));
    meeting(&shelf.store, "m1", &[None]);
    let names = Names::load(&shelf.store, "m1").unwrap();
    assert_eq!(names.of(&line), None);
    line.speaker = "Speaker 1".into();
    assert_eq!(names.of(&line), Some("Speaker 1"));
}

#[tokio::test]
async fn a_renamed_transcript_is_indexed_again() {
    let dir = tempfile::tempdir().unwrap();
    let options = EngineOptions {
        fake_search_model: true,
        ..EngineOptions::default()
    };
    let engine = Engine::open(config(dir.path()), options).await.unwrap();
    let store = engine.store().clone();
    let heron = voice("a", "Blue Heron", print(&[(0, 1.0)]));
    meeting(&store, "m1", &[Some(heron), None]);
    engine.index_meeting("m1").await.unwrap().unwrap();
    let document = meetings::transcript_document(&store, "m1")
        .unwrap()
        .unwrap();
    let source = store.source(&document).unwrap().unwrap().record;
    assert_eq!(source.source_type, SourceType::Transcript);
    assert!(source.content.starts_with("Blue Heron: line 0"));

    meetings::rename_voice(&store, engine.config(), "a", "Ana")
        .unwrap()
        .unwrap();
    assert_eq!(meetings::transcript_document(&store, "m1").unwrap(), None);
    engine.index_meeting("m1").await.unwrap().unwrap();
    let source = store.source(&document).unwrap().unwrap().record;
    assert!(source.content.starts_with("Ana: line 0"));
    assert_eq!(engine.index_meeting("nothing").await.unwrap(), None);
}

/// An engine that takes `pause_ms` to read a transcript.
async fn slow_engine(dir: &Path, pause_ms: u64) -> Engine {
    let mut config = config(dir);
    config.indexing.batches_before_cooldown = 1;
    config.indexing.cooldown_ms = pause_ms;
    let options = EngineOptions {
        fake_search_model: true,
        ..EngineOptions::default()
    };
    Engine::open(config, options).await.unwrap()
}

fn indexed(store: &Store, event_id: &str) -> Option<String> {
    let document = meetings::transcript_document(store, event_id).unwrap()?;
    Some(store.source(&document).unwrap().unwrap().record.content)
}

#[tokio::test]
async fn a_speaker_who_changes_while_the_transcript_is_read_is_right_in_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let engine = slow_engine(dir.path(), 800).await;
    let store = engine.store();
    let heron = voice("a", "Blue Heron", print(&[(0, 1.0)]));
    meeting(store, "m1", &[Some(heron), None]);
    let while_reading = |change: fn(&Engine)| {
        let engine = &engine;
        async move {
            let later = async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                assert_eq!(indexed(engine.store(), "m1"), None, "not too late");
                change(engine);
            };
            let (status, ()) = tokio::join!(engine.index_meeting("m1"), later);
            status.unwrap().unwrap();
            indexed(engine.store(), "m1")
        }
    };
    let named = while_reading(|engine| {
        let (store, config) = (engine.store(), engine.config());
        meetings::name_speaker(store, config, "m1", "Speaker 2", "Ben").unwrap();
    });
    let text = named.await;
    assert_eq!(text.as_deref(), Some("Blue Heron: line 0\nBen: line 1"));

    meetings::leave_index(store, "m1").unwrap();
    let split = while_reading(|engine| {
        assert!(meetings::split_speaker(engine.store(), "m1", "Speaker 1").unwrap());
    });
    let text = split.await;
    assert_eq!(text.as_deref(), Some("Speaker 1: line 0\nBen: line 1"));
}

#[tokio::test]
async fn a_transcript_that_never_rests_stays_out_of_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let engine = slow_engine(dir.path(), 400).await;
    let heron = voice("a", "Blue Heron", print(&[(0, 1.0)]));
    meeting(engine.store(), "m1", &[Some(heron), None]);
    let renames = async {
        for n in 0..1_000 {
            meetings::rename_voice(engine.store(), engine.config(), "a", &format!("Ana {n}"))
                .unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let status = tokio::select! {
        status = engine.index_meeting("m1") => status,
        () = renames => unreachable!(),
        () = tokio::time::sleep(Duration::from_secs(30)) => panic!("goes on for ever"),
    };
    status.unwrap_err();
    assert_eq!(indexed(engine.store(), "m1"), None, "counts as waiting");
}

#[tokio::test]
async fn an_old_name_leaves_the_index_also_when_a_sample_cannot_be_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let engine = slow_engine(dir.path(), 1).await;
    let (store, config) = (engine.store(), engine.config());
    let samples = meetings::samples_dir(config);
    // Deleting a folder as a file fails, like a sample that is open on Windows.
    std::fs::create_dir_all(samples.join("stuck.wav")).unwrap();
    let old = ["0.wav", "z.wav"].map(|name| samples.join(name));
    let voices = [("a", "Blue Heron"), ("b", "Red Finch")];
    let voices = voices.map(|(id, name)| Some(voice(id, name, print(&[(0, 1.0)]))));
    meeting(store, "m1", &voices);
    // A new name, and then a voice that is merged into it.
    for speaker in ["Speaker 1", "Speaker 2"] {
        old.iter()
            .for_each(|path| std::fs::write(path, "sound").unwrap());
        engine.index_meeting("m1").await.unwrap().unwrap();
        meetings::name_speaker(store, config, "m1", speaker, "Ana").unwrap_err();
        assert_eq!(indexed(store, "m1"), None, "{speaker}");
        assert!(!old.iter().any(|path| path.exists()), "the others can go");
    }
}
