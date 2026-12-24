//! Speakers of meetings: naming, merging, and what deleting leaves behind.

use hiddengems_core::store::{
    EventRow, EventSpeaker, Forgotten, FoundSpeakers, SegmentRow, SpeakerProfile, Store,
    TranscriptRow,
};

fn line(event_id: &str, start_ms: i64, end_ms: i64, text: &str, speaker: &str) -> SegmentRow {
    SegmentRow {
        id: None,
        event_id: event_id.into(),
        channel: "Remote".into(),
        start_ms,
        end_ms,
        text: text.into(),
        speaker: speaker.into(),
        confidence: None,
    }
}

fn voice(id: &str, name: &str, at: usize) -> SpeakerProfile {
    let mut centroid = vec![0.0; 256];
    centroid[at] = 1.0;
    SpeakerProfile {
        id: id.into(),
        name: name.into(),
        named: false,
        consent: true,
        embedding_model_id: "local/voice@256".into(),
        centroid: Some(centroid),
    }
}

/// A meeting with one recorded segment, in which `profile` then speaks.
fn meeting(store: &Store, event_id: &str, profile: &SpeakerProfile) {
    store
        .upsert_event(&EventRow {
            event_id: event_id.into(),
            name: "Call".into(),
            started_at: 1,
            ended_at: None,
            attendees: Vec::new(),
        })
        .unwrap();
    store
        .insert_segment(&line(event_id, 0, 9_000, "Friday? Yes.", "Remote"))
        .unwrap();
    store
        .insert_segment(&line(
            event_id,
            9_000,
            9_500,
            "Its audio was lost.",
            "Remote",
        ))
        .unwrap();
    store
        .upsert_transcript(&TranscriptRow {
            event_id: event_id.into(),
            timestamp: 1,
            transcript: "old".into(),
        })
        .unwrap();
    let speaker = |speaker: &str, profile_id: Option<&str>, talk_ms| EventSpeaker {
        speaker: speaker.into(),
        profile_id: profile_id.map(str::to_owned),
        talk_ms,
    };
    let found = FoundSpeakers {
        replaced: vec![("Remote".into(), 0, 9_000)],
        lines: vec![
            line(event_id, 0, 1_000, "Friday?", "Speaker 1"),
            line(event_id, 1_200, 9_000, "Yes.", "Speaker 2"),
        ],
        speakers: vec![
            speaker("Speaker 1", None, 1_000),
            speaker("Speaker 2", Some(&profile.id), 7_800),
        ],
        new_profiles: vec![profile.clone()],
    };
    store.store_speakers(event_id, &found).unwrap();
}

#[test]
fn lines_with_speakers_replace_the_recorded_ones() {
    let store = Store::open_in_memory().unwrap();
    meeting(&store, "m", &voice("a", "Blue Heron", 0));
    let lines = store.segments_of("m").unwrap();
    let shown: Vec<_> = lines.iter().map(|l| (&*l.speaker, &*l.text)).collect();
    assert_eq!(
        shown,
        [
            ("Speaker 1", "Friday?"),
            ("Speaker 2", "Yes."),
            ("Remote", "Its audio was lost.")
        ]
    );
    let transcript = store.transcripts_of("m").unwrap().remove(0);
    assert_eq!(transcript.transcript, "Friday? Yes. Its audio was lost.");
    store.check_everything_fts().unwrap();
    assert_eq!(store.speakers_of("m").unwrap()[0].speaker, "Speaker 2");

    // A failure in the middle leaves everything as it was.
    let bad = FoundSpeakers {
        replaced: vec![("Remote".into(), 0, 1_000)],
        lines: vec![line("m", 5, 1, "ends before it starts", "Speaker 1")],
        ..FoundSpeakers::default()
    };
    assert!(store.store_speakers("m", &bad).is_err());
    assert_eq!(store.segments_of("m").unwrap(), lines);
}

#[test]
fn a_new_name_reaches_every_meeting_of_the_voice() {
    let store = Store::open_in_memory().unwrap();
    let heron = voice("a", "Blue Heron", 0);
    meeting(&store, "m1", &heron);
    meeting(&store, "m2", &heron);
    assert!(store.rename_speaker("a", "Ana").unwrap());
    assert!(!store.rename_speaker("nobody", "Ana").unwrap());
    assert_eq!(store.events_of_speaker("a").unwrap(), ["m1", "m2"]);
    for event in ["m1", "m2"] {
        assert_eq!(store.speaker_names(event).unwrap()["Speaker 2"], "Ana");
    }
    assert!(store.speaker_profile("a").unwrap().unwrap().named);

    // A name without a fingerprint, for one meeting.
    let ben = SpeakerProfile {
        centroid: None,
        consent: false,
        named: true,
        ..voice("b", "Ben", 0)
    };
    assert!(store.assign_speaker("m1", "Speaker 1", &ben).unwrap());
    assert_eq!(store.speaker_names("m1").unwrap()["Speaker 1"], "Ben");
    assert!(!store.speaker_names("m2").unwrap().contains_key("Speaker 1"));
    let nobody = voice("c", "Nobody", 2);
    assert!(!store.assign_speaker("m1", "Speaker 9", &nobody).unwrap());
    assert!(store.speaker_profile("c").unwrap().is_none(), "undone");
}

#[test]
fn merged_voices_keep_the_chosen_name_and_a_fingerprint() {
    let store = Store::open_in_memory().unwrap();
    meeting(&store, "m1", &voice("a", "Blue Heron", 0));
    meeting(&store, "m2", &voice("b", "Red Finch", 1));
    store.rename_speaker("a", "Ana").unwrap();
    store.forget_speaker("b").unwrap();
    assert!(!store.merge_speakers("a", "nobody").unwrap());
    assert!(store.merge_speakers("a", "b").unwrap());
    let kept = store.speaker_profiles().unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!((&*kept[0].id, &*kept[0].name), ("b", "Ana"));
    assert_eq!(kept[0].centroid.as_ref().unwrap()[0], 1.0);
    assert_eq!(store.events_of_speaker("b").unwrap(), ["m1", "m2"]);
}

#[test]
fn a_nameless_voice_goes_with_its_last_meeting() {
    let store = Store::open_in_memory().unwrap();
    let heron = voice("a", "Blue Heron", 0);
    meeting(&store, "m1", &heron);
    meeting(&store, "m2", &heron);
    store.delete_meeting("m1", None).unwrap();
    assert_eq!(store.speaker_profiles().unwrap().len(), 1, "m2 has it");
    store.rename_speaker("a", "Ana").unwrap();
    store.delete_meeting("m2", None).unwrap();
    assert_eq!(
        store.speaker_profiles().unwrap().len(),
        1,
        "someone named it"
    );
    meeting(&store, "m3", &voice("b", "Red Finch", 1));
    store.delete_meeting("m3", None).unwrap();
    assert_eq!(
        store.speaker_profiles().unwrap().len(),
        1,
        "nobody named it"
    );
}

/// Whoever names a speaker read the voices a moment earlier.
#[test]
fn naming_a_speaker_brings_no_erased_fingerprint_back() {
    let store = Store::open_in_memory().unwrap();
    let ana = voice("a", "Ana", 0);
    meeting(&store, "m1", &ana);
    meeting(&store, "m2", &voice("b", "Red Finch", 1));
    store.rename_speaker("a", "Anna").unwrap();
    store.forget_speaker("a").unwrap();
    assert!(store.assign_speaker("m2", "Speaker 1", &ana).unwrap());
    let kept = store.speaker_profile("a").unwrap().unwrap();
    assert!(kept.centroid.is_none() && !kept.consent);
    assert_eq!((&*kept.name, kept.named), ("Anna", true));

    // The same for a voice that is another one's by now.
    assert!(store.merge_speakers("a", "b").unwrap());
    assert!(store.assign_speaker("m2", "Speaker 1", &ana).unwrap());
    let back = store.speaker_profile("a").unwrap().unwrap();
    assert!(back.centroid.is_none() && !back.consent);
}

/// RV-42: while another program reads, the log cannot be emptied. Saying "erased" would be
/// wrong then.
#[test]
fn forgetting_says_when_a_reader_keeps_the_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.db");
    let store = Store::open(&path).unwrap();
    store
        .upsert_speaker_profile(&voice("a", "Blue Heron", 0))
        .unwrap();
    let reader = rusqlite::Connection::open(&path).unwrap();
    reader
        .execute_batch("BEGIN; SELECT count(*) FROM speaker_profiles;")
        .unwrap();
    let forgotten = store.forget_speaker("a").unwrap();
    assert_eq!(forgotten, Forgotten::ErasedLater);
    let profile = store.speaker_profile("a").unwrap().unwrap();
    assert_eq!(profile.centroid, None, "but it is not used any more");
    reader.execute_batch("COMMIT").unwrap();
    assert_eq!(store.forget_speaker("a").unwrap(), Forgotten::Erased);
}
