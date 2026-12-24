use hiddengems::EngineOptions;
use hiddengems_audio::speakers::YOU_ID;
use hiddengems_core::store::{EventRow, EventSpeaker, FoundSpeakers, SpeakerProfile};

use super::*;

fn app(dir: &std::path::Path) -> App {
    let file = dir.join("hiddengems.toml");
    let data = dir.join("data").display().to_string();
    std::fs::write(&file, format!("data_dir = {data:?}\n")).unwrap();
    App::with_user_file(file, EngineOptions::default())
}

fn event(store: &Store, event_id: &str) {
    store
        .upsert_event(&EventRow {
            event_id: event_id.into(),
            name: "Call".into(),
            started_at: 1,
            ended_at: None,
            attendees: Vec::new(),
        })
        .unwrap();
}

fn voice(id: &str, name: &str, at: usize) -> SpeakerProfile {
    let mut centroid = vec![0.0; 256];
    centroid[at] = 1.0;
    SpeakerProfile {
        id: id.into(),
        name: name.into(),
        named: false,
        consent: true,
        embedding_model_id: "test/voice@256".into(),
        centroid: Some(centroid),
    }
}

#[test]
fn a_choice_is_saved_and_used_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    assert_eq!(read(&app).unwrap().choice, "", "nobody was asked");
    choose(&app, "remember").unwrap();
    assert_eq!(read(&app).unwrap().choice, "remember");
    let saved = std::fs::read_to_string(app.user_file().unwrap()).unwrap();
    assert!(saved.contains("speakers = \"remember\""), "{saved}");
    assert!(choose(&app, "sell").is_err());
    assert!(
        choose(&app, "").is_err(),
        "a choice cannot be taken back to a question"
    );
    choose(&app, "off").unwrap();
    assert!(!meetings::finds_speakers(&app.config().unwrap()));
}

#[test]
fn a_page_gets_names_and_no_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let (store, config) = (app.store().unwrap(), app.config().unwrap());
    event(&store, "m1");
    let heron = voice("a", "Blue Heron", 0);
    let speaker = |label: &str, profile_id: Option<&str>, talk_ms| EventSpeaker {
        speaker: label.into(),
        profile_id: profile_id.map(str::to_owned),
        talk_ms,
    };
    let found = FoundSpeakers {
        speakers: vec![speaker(YOU, None, 5), speaker("Speaker 1", Some("a"), 9)],
        new_profiles: vec![heron],
        ..FoundSpeakers::default()
    };
    store.store_speakers("m1", &found).unwrap();
    let samples = meetings::samples_dir(&config);
    std::fs::create_dir_all(&samples).unwrap();
    std::fs::write(sample_path(&samples, "a"), "sound").unwrap();
    let speakers = of_meeting(&store, &config, "m1").unwrap();
    assert_eq!(
        (&*speakers[0].name, speakers[0].remembered),
        ("Blue Heron", true)
    );
    assert_eq!(speakers[0].sample.as_deref(), Some("a"));
    assert!(speakers[1].you && speakers[1].sample.is_none());
}

/// The pass has the settings it began with, and stores what it heard at its end.
#[test]
fn a_running_pass_remembers_no_voice_after_that_was_turned_off() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    choose(&app, "remember").unwrap();
    let (store, config) = (app.store().unwrap(), app.config().unwrap());
    store
        .upsert_speaker_profile(&voice(YOU_ID, YOU, 0))
        .unwrap();
    let remembered = || read(&app).unwrap().voices;
    let hears = |meeting: &str, voices: Vec<SpeakerProfile>| {
        event(&store, meeting);
        let found = FoundSpeakers {
            new_profiles: voices,
            ..FoundSpeakers::default()
        };
        store.store_speakers(meeting, &found).unwrap();
    };

    as_chosen(&app, &store, &config, |go_on| {
        assert!(go_on("m1"));
        hears("m1", vec![voice("a", "Blue Heron", 1)]);
    })
    .unwrap();
    assert_eq!(remembered(), 2, "as chosen");

    let second = as_chosen(&app, &store, &config, |go_on| {
        assert!(go_on("m2"));
        choose(&app, "meeting").unwrap();
        meetings::forget_all(&store, &config).unwrap();
        hears(
            "m2",
            vec![voice(YOU_ID, YOU, 2), voice("b", "Red Finch", 3)],
        );
        go_on("m3")
    });
    assert_eq!(remembered(), 0);
    assert!(!second.unwrap(), "its speech waits for the new choice");

    // Who only turns it off keeps the voices from before.
    choose(&app, "remember").unwrap();
    hears("m3", vec![voice("a", "Blue Heron", 1)]);
    as_chosen(&app, &store, &config, |_| {
        choose(&app, "off").unwrap();
        hears("m4", vec![voice("c", "Green Owl", 4)]);
    })
    .unwrap();
    let kept = store.speaker_profile("a").unwrap().unwrap();
    assert_eq!((remembered(), kept.centroid.is_some()), (1, true));
}
