//! Search over everything in the library: the tables of meetings, notes and voices together
//! with `everything_fts`, through the APIs of a live [`Store`]. Edits reach the index, deletes
//! cascade, notes survive their meeting, and a voice needs consent.
//!
//! Segment rows are insert-only through the store API (the session manager only ever
//! appends), so what is covered here is insert, search and cascade cleanup.
use hiddengems_core::contract::{SourceRecord, SourceType};
use hiddengems_core::store::{
    AnswerRow, EventRow, Forgotten, NoteRow, SegmentRow, SpeakerProfile, Store, TranscriptRow,
};

fn store() -> Store {
    Store::open_in_memory().unwrap()
}

fn event() -> EventRow {
    EventRow {
        event_id: "ev-1".into(),
        name: "Meeting".into(),
        started_at: 1_000,
        ended_at: None,
        attendees: vec!["alice".into()],
    }
}

fn source(id: &str, content: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: content.into(),
        source_link: "file".into(),
        source_type: SourceType::File,
        timestamp: 0,
        document_name: Some(format!("{id}.md")),
        image: None,
        mime_type: None,
        user_id: String::new(),
        embedding_model_id: String::new(),
    }
}

fn segment(event_id: &str, start_ms: i64, text: &str) -> SegmentRow {
    SegmentRow {
        id: None,
        event_id: event_id.into(),
        channel: "Remote".into(),
        start_ms,
        end_ms: start_ms + 10,
        text: text.into(),
        speaker: "Remote".into(),
        confidence: Some(0.9),
    }
}

fn note() -> NoteRow {
    NoteRow {
        id: "note-1".into(),
        event_id: Some("ev-1".into()),
        heading: "title".into(),
        draft: "original note".into(),
        finished: None,
        style: None,
        created_at: 1,
        finished_at: None,
        edited_at: None,
    }
}

fn hits(store: &Store, term: &str) -> Vec<String> {
    let mut kinds: Vec<String> = store
        .search_everything(term, 20)
        .unwrap()
        .into_iter()
        .map(|hit| hit.kind)
        .collect();
    kinds.sort();
    kinds
}

/// The AUD-5 acceptance chain: an indexed source, an event with transcript +
/// segments, and a note are all searchable through the unified index; edits
/// propagate in both directions; deleting the event and the source cleans up every
/// derived entry (notes survive) and leaves the FTS index internally consistent.
#[test]
fn search_tracks_all_four_kinds_and_preserves_notes() {
    let store = store();
    store
        .insert_source(&source("doc-1", "original source"), "hash")
        .unwrap();
    store.upsert_event(&event()).unwrap();
    store
        .upsert_transcript(&TranscriptRow {
            event_id: "ev-1".into(),
            timestamp: 1_000,
            transcript: "original transcript".into(),
        })
        .unwrap();
    store
        .insert_segment(&segment("ev-1", 0, "original segment"))
        .unwrap();
    store.upsert_note(&note()).unwrap();
    store
        .insert_answer(&AnswerRow {
            event_id: "ev-1".into(),
            asked_at: 0,
            question: "question".into(),
            answer: "answer".into(),
        })
        .unwrap();
    assert_eq!(
        hits(&store, "original"),
        ["document", "note", "segment", "transcript"]
    );
    assert_eq!(hits(&store, "title"), ["note"]);

    // Document edit: the upsert fires the update trigger, so the old text
    // stops matching and the new text matches exactly once.
    store
        .insert_source(&source("doc-1", "edited"), "hash-b")
        .unwrap();
    assert_eq!(hits(&store, "edited"), ["document"]);
    assert_eq!(hits(&store, "original"), ["note", "segment", "transcript"]);
    store.check_everything_fts().unwrap();

    // Transcript rows are keyed (event_id, timestamp): the manager upserts the
    // running snapshot in place, and the DO UPDATE fires the trigger pair.
    store
        .upsert_transcript(&TranscriptRow {
            event_id: "ev-1".into(),
            timestamp: 1_000,
            transcript: "edited transcript".into(),
        })
        .unwrap();
    assert_eq!(hits(&store, "edited"), ["document", "transcript"]);
    assert_eq!(hits(&store, "original"), ["note", "segment"]);
    store.check_everything_fts().unwrap();

    // Notes: enhancement content is indexed the moment it lands, while the original
    // body text keeps matching until the row is rewritten.
    store
        .upsert_note(&NoteRow {
            finished: Some("edited".into()),
            style: Some("short".into()),
            finished_at: Some(2),
            ..note()
        })
        .unwrap();
    assert_eq!(hits(&store, "edited"), ["document", "note", "transcript"]);
    store.check_everything_fts().unwrap();

    // Delete the event: transcripts/segments/answers/links cascade and their
    // search entries go with them; the note survives with a NULL event id.
    assert!(store.delete_event("ev-1").unwrap());
    assert!(store.segments_of("ev-1").unwrap().is_empty());
    assert!(store.transcripts_of("ev-1").unwrap().is_empty());
    assert!(store.answers_of("ev-1").unwrap().is_empty());
    assert_eq!(
        store.documents_of_event("ev-1").unwrap(),
        Vec::<String>::new()
    );
    let note_row = store.note("note-1").unwrap().unwrap();
    assert_eq!(note_row.event_id, None, "notes survive event deletion");
    assert_eq!(hits(&store, "edited"), ["document", "note"]);
    store.check_everything_fts().unwrap();

    // Delete the document: its search entry goes with it (the note is standalone
    // now and unaffected).
    assert!(store.delete_source("doc-1").unwrap());
    assert_eq!(hits(&store, "edited"), ["note"]);
    store.check_everything_fts().unwrap();

    // Notes are deletable on their own lifecycle.
    assert!(store.delete_note("note-1").unwrap());
    assert!(store.note("note-1").unwrap().is_none());
    assert!(hits(&store, "edited").is_empty());
    store.check_everything_fts().unwrap();
}

/// Rebuilding the index gives what the triggers gave.
#[test]
fn a_rebuilt_index_finds_the_same() {
    let store = store();
    store
        .insert_source(&source("doc-1", "original source"), "hash")
        .unwrap();
    assert_eq!(hits(&store, "original"), ["document"]);
    store.rebuild_everything_fts().unwrap();
    assert_eq!(
        hits(&store, "original"),
        ["document"],
        "rebuild is lossless"
    );
    store.check_everything_fts().unwrap();
}

/// Voiceprint storage is consent-gated end to end: the store API refuses a centroid
/// without consent, refuses a wrong-dimension centroid with it, round-trips a
/// consented profile, and revocation clears the voiceprint (schema constraint).
#[test]
fn voiceprint_requires_consent_and_256_floats() {
    let store = store();
    let centroid = vec![0.5f32; 256];
    // Without consent: refused before the schema CHECK sees it.
    let err = store
        .upsert_speaker_profile(&SpeakerProfile {
            id: "sp-1".into(),
            name: "speaker".into(),
            named: false,
            consent: false,
            embedding_model_id: "local/voice@256".into(),
            centroid: Some(centroid.clone()),
        })
        .unwrap_err();
    assert!(err.to_string().contains("consent"), "{err}");
    assert!(store.speaker_profile("sp-1").unwrap().is_none());

    // With consent but the wrong dimensionality: refused.
    let err = store
        .upsert_speaker_profile(&SpeakerProfile {
            id: "sp-1".into(),
            name: "speaker".into(),
            named: false,
            consent: true,
            embedding_model_id: "local/voice@256".into(),
            centroid: Some(vec![0.5f32; 255]),
        })
        .unwrap_err();
    assert!(err.to_string().contains("256"), "{err}");

    // A consented 256-float profile round-trips through the blob codec.
    store
        .upsert_speaker_profile(&SpeakerProfile {
            id: "sp-1".into(),
            name: "speaker".into(),
            named: false,
            consent: true,
            embedding_model_id: "local/voice@256".into(),
            centroid: Some(centroid.clone()),
        })
        .unwrap();
    let stored = store.speaker_profile("sp-1").unwrap().unwrap();
    assert!(stored.consent);
    assert_eq!(stored.centroid.as_deref(), Some(&centroid[..]));
    assert_eq!(store.speaker_profiles().unwrap().len(), 1);

    // Revocation clears the centroid; a revoked profile cannot retain a voiceprint.
    assert_eq!(store.forget_speaker("sp-1").unwrap(), Forgotten::Erased);
    let revoked = store.speaker_profile("sp-1").unwrap().unwrap();
    assert!(!revoked.consent);
    assert_eq!(revoked.centroid, None);
    assert_eq!(store.forget_speaker("missing").unwrap(), Forgotten::Unknown);
}

/// The segment pre-checks and schema CHECKs agree: bad channels, inverted bounds and
/// segments referencing missing events are readable errors (a foreign-key failure,
/// never a panic).
#[test]
fn segment_writes_are_validated() {
    let store = store();
    let mut row = segment("ev-1", 0, "text");
    row.channel = "LineIn".into();
    let err = store.insert_segment(&row).unwrap_err();
    assert!(err.to_string().contains("Microphone"), "{err}");

    let mut row = segment("ev-1", 10, "text");
    row.end_ms = 5;
    assert!(store.insert_segment(&row).is_err());

    let err = store
        .insert_segment(&segment("ghost-event", 0, "ghost audio"))
        .unwrap_err();
    assert!(
        matches!(err, hiddengems_core::Error::Store(_)),
        "expected a foreign-key failure, got {err:?}"
    );
}
