//! AUD-5 acceptance: event -> transcript ->
//! segments round-trip in event-timeline order with ms-epoch stamps; notes and
//! answers persist; `document_id` join integrity holds through
//! `meeting_files`; the unified FTS finds transcript text alongside documents.
//! Offline and deterministic (in-memory stores only).

use hiddengems_core::contract::{SourceRecord, SourceType};
use hiddengems_core::store::{
    AnswerRow, EventRow, NoteRow, SegmentRow, Store, TranscriptRow, TranscriptUpdate,
};

const MODEL: &str = "local/embeddinggemma-2-onnx@768";

fn source(id: &str, content: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: content.into(),
        source_link: format!("/docs/{id}.md"),
        source_type: SourceType::File,
        timestamp: 1_797_773_774_000,
        document_name: Some(format!("{id}.md")),
        image: None,
        mime_type: None,
        user_id: String::new(),
        embedding_model_id: MODEL.into(),
    }
}

fn event(id: &str, started_at: i64) -> EventRow {
    EventRow {
        event_id: id.into(),
        name: format!("Meeting {id}"),
        started_at,
        ended_at: None,
        attendees: vec!["alice".into(), "bob".into()],
    }
}

fn segment(event_id: &str, start_ms: i64, end_ms: i64, text: &str, speaker: &str) -> SegmentRow {
    SegmentRow {
        id: None,
        event_id: event_id.into(),
        channel: speaker_label(speaker),
        start_ms,
        end_ms,
        text: text.into(),
        speaker: speaker.into(),
        confidence: Some(0.8),
    }
}

fn speaker_label(speaker: &str) -> String {
    if speaker == "Remote" {
        "Remote".into()
    } else {
        "Microphone".into()
    }
}

#[test]
fn a_fresh_store_applies_the_audio_schema_cleanly() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.schema_version().unwrap(), 1);
    // The audio tables exist and start empty.
    assert!(store.event("ev-1").unwrap().is_none());
    assert!(store.segments_of("ev-1").unwrap().is_empty());
    assert!(store.transcripts_of("ev-1").unwrap().is_empty());
    assert!(store.recent_events(10).unwrap().is_empty());
    assert!(store.speaker_profiles().unwrap().is_empty());
}

#[test]
fn events_transcripts_and_segments_round_trip_in_order() {
    let store = Store::open_in_memory().unwrap();
    store
        .upsert_event(&event("ev-1", 1_700_000_000_000))
        .unwrap();

    // Segments persist one at a time (the session manager's crash-safety unit) and
    // come back in event-timeline order regardless of insertion order.
    let late = store
        .insert_segment(&segment("ev-1", 5_000, 6_500, "second utterance", "Remote"))
        .unwrap();
    let early = store
        .insert_segment(&segment("ev-1", 0, 2_000, "first utterance", "Microphone"))
        .unwrap();
    assert!(early > late, "rowids follow insertion order");

    let segments = store.segments_of("ev-1").unwrap();
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[0].id, Some(early));
    assert_eq!(segments[0].start_ms, 0);
    assert_eq!(segments[0].channel, "Microphone");
    assert_eq!(segments[0].speaker, "Microphone");
    assert_eq!(segments[1].text, "second utterance");
    assert_eq!(segments[1].channel, "Remote");
    assert_eq!(segments[1].confidence, Some(0.8));

    // The running transcript snapshot upserts in place (one row per event).
    let snapshot = |text: &str| TranscriptRow {
        event_id: "ev-1".into(),
        timestamp: 1_700_000_000_000,
        transcript: text.into(),
    };
    store.upsert_transcript(&snapshot("first")).unwrap();
    store.upsert_transcript(&snapshot("first second")).unwrap();
    let transcripts = store.transcripts_of("ev-1").unwrap();
    assert_eq!(transcripts.len(), 1, "snapshot semantics: updated in place");
    assert_eq!(transcripts[0].transcript, "first second");

    // Event read-back: ms-epoch stamps, attendees JSON round-trip, finalize.
    let stored = store.event("ev-1").unwrap().unwrap();
    assert_eq!(stored.started_at, 1_700_000_000_000);
    assert_eq!(stored.attendees, ["alice", "bob"]);
    assert_eq!(stored.ended_at, None);
    assert!(store.finalize_event("ev-1", 1_700_000_060_000).unwrap());
    assert_eq!(
        store.event("ev-1").unwrap().unwrap().ended_at,
        Some(1_700_000_060_000)
    );
    assert!(!store.finalize_event("missing", 0).unwrap());
    assert_eq!(store.recent_events(5).unwrap()[0].event_id, "ev-1");
}

#[test]
fn notes_and_answers_round_trip() {
    let store = Store::open_in_memory().unwrap();
    store.upsert_event(&event("ev-1", 1_000)).unwrap();
    store
        .upsert_note(&NoteRow {
            id: "note-1".into(),
            event_id: Some("ev-1".into()),
            heading: "Shorthand".into(),
            draft: "raw notes".into(),
            finished: None,
            style: None,
            created_at: 1_000,
            finished_at: None,
            edited_at: None,
        })
        .unwrap();
    // A standalone note (no event) is the AUD-8 shape.
    store
        .upsert_note(&NoteRow {
            id: "note-2".into(),
            event_id: None,
            heading: "Standalone".into(),
            draft: "just notes".into(),
            finished: Some("* **[Topic]:** point".into()),
            style: Some("normal".into()),
            created_at: 2_000,
            finished_at: Some(3_000),
            edited_at: Some(2_500),
        })
        .unwrap();

    let enhanced = store.note("note-2").unwrap().unwrap();
    assert_eq!(enhanced.finished.as_deref(), Some("* **[Topic]:** point"));
    assert_eq!(enhanced.style.as_deref(), Some("normal"));

    // An unknown style is rejected before SQLite (readable error, not a CHECK dump).
    let bad = NoteRow {
        style: Some("Purple".into()),
        ..store.note("note-2").unwrap().unwrap()
    };
    assert!(store.upsert_note(&bad).is_err());

    // Insights: PK (event_id, timestamp, query), upsert on the same key.
    let insight = |text: &str| AnswerRow {
        event_id: "ev-1".into(),
        asked_at: 4_000,
        question: "decisions".into(),
        answer: text.into(),
    };
    store.insert_answer(&insight("none yet")).unwrap();
    store
        .insert_answer(&insight("the vendor deadline"))
        .unwrap();
    assert_eq!(store.answers_of("ev-1").unwrap().len(), 1);
    assert_eq!(
        store.answers_of("ev-1").unwrap()[0].answer,
        "the vendor deadline"
    );
    assert!(store.answers_of("nope").unwrap().is_empty());
}

#[test]
fn event_document_links_keep_the_join_key_integrity() {
    let store = Store::open_in_memory().unwrap();
    store
        .insert_source(&source("doc-1", "indexed file"), "hash")
        .unwrap();
    store.upsert_event(&event("ev-1", 0)).unwrap();
    store.upsert_event(&event("ev-2", 1_000)).unwrap();

    store.link_event_document("ev-1", "doc-1").unwrap();
    store.link_event_document("ev-1", "doc-1").unwrap(); // idempotent
    store.link_event_document("ev-2", "doc-1").unwrap();
    assert_eq!(store.documents_of_event("ev-1").unwrap(), ["doc-1"]);
    assert_eq!(store.events_of_document("doc-1").unwrap(), ["ev-1", "ev-2"]);

    // Deleting the source removes the links (cascade), not the events.
    store.delete_source("doc-1").unwrap();
    assert!(store.documents_of_event("ev-1").unwrap().is_empty());
    assert!(store.event("ev-1").unwrap().is_some());

    // Deleting an event removes its links, not the source. The earlier cascade
    // dropped both links, so re-link before comparing.
    store
        .insert_source(&source("doc-1", "indexed file"), "hash")
        .unwrap();
    store.link_event_document("ev-1", "doc-1").unwrap();
    store.link_event_document("ev-2", "doc-1").unwrap();
    store.delete_event("ev-2").unwrap();
    assert_eq!(store.events_of_document("doc-1").unwrap(), ["ev-1"]);
}

/// The AUD-5 acceptance: the unified FTS finds a spoken phrase in transcript text
/// AND segment text alongside the indexed source hits, ranked and capped.
#[test]
fn unified_fts_finds_transcripts_alongside_sources() {
    let store = Store::open_in_memory().unwrap();
    store
        .insert_source(&source("doc-1", "quarterly budgets are confidential"), "h")
        .unwrap();
    store.upsert_event(&event("ev-1", 0)).unwrap();
    store
        .upsert_transcript(&TranscriptRow {
            event_id: "ev-1".into(),
            timestamp: 0,
            transcript: "we discussed the quarterly budgets today".into(),
        })
        .unwrap();
    store
        .insert_segment(&segment("ev-1", 0, 1_000, "quarterly numbers", "Remote"))
        .unwrap();

    let hits = store.search_everything("quarterly", 10).unwrap();
    let mut kinds: Vec<&str> = hits.iter().map(|h| h.kind.as_str()).collect();
    kinds.sort_unstable();
    assert_eq!(kinds, ["document", "segment", "transcript"]);
    let transcript = hits.iter().find(|h| h.kind == "transcript").unwrap();
    assert_eq!(transcript.id, "ev-1");
    assert_eq!(transcript.at, 0);
    assert!(transcript.text.contains("quarterly budgets"));

    // Notes participate too; the limit caps the result set.
    store
        .upsert_note(&NoteRow {
            id: "note-1".into(),
            event_id: None,
            heading: "quarterly".into(),
            draft: String::new(),
            finished: None,
            style: None,
            created_at: 0,
            finished_at: None,
            edited_at: None,
        })
        .unwrap();
    assert_eq!(store.search_everything("quarterly", 2).unwrap().len(), 2);
    // Plain-text query rules still apply (no FTS syntax injection).
    assert!(store.search_everything("(", 10).unwrap().is_empty());
}

/// Resume semantics (AUD-6 decision): a new session bound to the same event_id
/// derives its per-channel base offsets from the stored segments, so appended
/// segments continue the shared event timeline.
#[test]
fn resumed_segments_continue_the_event_timeline() {
    let store = Store::open_in_memory().unwrap();
    store.upsert_event(&event("ev-1", 0)).unwrap();
    store
        .insert_segment(&segment("ev-1", 0, 30_000, "first stretch", "Microphone"))
        .unwrap();

    // The resume base is the highest end_ms per channel; the next session appends.
    let base = store
        .segments_of("ev-1")
        .unwrap()
        .iter()
        .filter(|s| s.channel == "Microphone")
        .map(|s| s.end_ms)
        .max()
        .unwrap_or(0);
    assert_eq!(base, 30_000);
    store
        .insert_segment(&segment(
            "ev-1",
            base + 500,
            base + 2_000,
            "after resume",
            "Microphone",
        ))
        .unwrap();
    let segments = store.segments_of("ev-1").unwrap();
    assert_eq!(segments.len(), 2);
    assert!(segments[1].start_ms > segments[0].end_ms);
}

/// The append is all or nothing: a write that fails after the segment went in takes the
/// segment and the transcript with it, and a later append still works.
#[test]
fn append_segment_is_atomic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.db");
    let store = Store::open(&path).unwrap();
    store.upsert_event(&event("ev", 1_000)).unwrap();
    store
        .upsert_transcript(&TranscriptRow {
            event_id: "ev".into(),
            timestamp: 1_000,
            transcript: "before".into(),
        })
        .unwrap();
    let append = || {
        store.append_segment(
            &segment("ev", 0, 500, "after", "Remote"),
            Some(TranscriptUpdate {
                timestamp: 1_000,
                transcript: "before after",
            }),
            Some(("counter", |value: &mut serde_json::Value| {
                value["n"] = 1.into();
            })),
        )
    };

    let other = rusqlite::Connection::open(&path).unwrap();
    other
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON kv BEGIN SELECT RAISE(ABORT, 'refused'); END",
        )
        .unwrap();
    append().unwrap_err();
    assert!(store.segments_of("ev").unwrap().is_empty());
    assert_eq!(store.transcripts_of("ev").unwrap()[0].transcript, "before");

    other.execute_batch("DROP TRIGGER refuse").unwrap();
    append().unwrap();
    assert_eq!(store.segments_of("ev").unwrap().len(), 1);
    let row = store.transcripts_of("ev").unwrap().remove(0);
    assert_eq!(row.transcript, "before after");
    assert_eq!(store.kv_get("counter").unwrap().unwrap()["n"], 1);
}
