use super::*;
use hiddengems_core::contract::SourceRecord;

fn segment(event: &str, start_ms: i64, speaker: &str, text: &str) -> SegmentRow {
    SegmentRow {
        id: None,
        event_id: event.into(),
        channel: "Microphone".into(),
        start_ms,
        end_ms: start_ms + 900,
        text: text.into(),
        speaker: speaker.into(),
        confidence: None,
    }
}

fn said(line: &Line) -> (Option<&str>, &str) {
    (line.speaker.as_deref(), &line.text)
}

fn source(id: &str, link: &str, source_type: SourceType) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: "words".into(),
        source_link: link.into(),
        source_type,
        timestamp: 0,
        document_name: Some("A title inside the file".into()),
        image: None,
        mime_type: None,
        user_id: String::new(),
        embedding_model_id: "mock@4".into(),
    }
}

#[test]
fn a_meeting_and_its_transcript_are_one_item() {
    let store = Store::open_in_memory().unwrap();
    for (id, ended_at) in [("m1", Some(61_000)), ("m2", None), ("m3", None)] {
        store
            .upsert_event(&EventRow {
                event_id: id.into(),
                name: format!("Meeting {id}"),
                started_at: 1_000,
                ended_at,
                attendees: Vec::new(),
            })
            .unwrap();
    }
    store
        .insert_segment(&segment("m2", 100, "Microphone", "cut short"))
        .unwrap();
    store
        .insert_source(&source("doc-m1", "note:m1", SourceType::Transcript), "hash")
        .unwrap();
    store.link_event_document("m1", "doc-m1").unwrap();
    store
        .insert_source(
            &source("lease-1", "/home/me/lease.pdf", SourceType::Pdf),
            "hash",
        )
        .unwrap();

    let items = items(&store, Some("m3")).unwrap();
    let ids: Vec<_> = items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, ["lease-1", "doc-m1", "m2"], "m3 is still recording");
    assert_eq!(
        items[0].name, "lease.pdf",
        "the file name, not the inner title"
    );
    assert_eq!(items[0].place.as_deref(), Some("/home/me"));
    assert_eq!(items[1].duration_ms, Some(60_000));
    assert_eq!(items[2].duration_ms, Some(1_000), "from its last words");
    assert!(!items[2].searchable);
}

#[test]
fn lines_mark_the_passage_and_name_speakers_only_when_there_are_several() {
    let one = [
        segment("m", 0, "Microphone", "We ship on Friday."),
        segment("m", 1_000, "Microphone", " "),
        segment("m", 2_000, "Microphone", "Then we rest."),
    ];
    let shown = lines(&one, &Names::default(), Some("We ship\non Friday."), &[]);
    assert_eq!(shown.len(), 2, "a line without words is not a line");
    assert!(shown[0].hit && !shown[1].hit);
    assert_eq!(said(&shown[0]), (None, "We ship on Friday."));

    let two = [
        segment("m", 0, "Ana", "Friday?"),
        segment("m", 1_000, "Ben", "Friday."),
    ];
    // The index stores "Ana: Friday?"; the match must survive the added names.
    let shown = lines(
        &two,
        &Names::default(),
        Some("Ana: Friday?\nBen: Friday."),
        &[],
    );
    assert!(shown.iter().all(|line| line.hit));
    let passage = Some("Ana: Friday?\nBen: Friday.");
    let marked = lines(&two, &Names::default(), passage, &["Ben: Friday.".into()]);
    assert!(!marked[0].hit && marked[1].hit);
    let unmarked = lines(&two, &Names::default(), passage, &["not said".into()]);
    assert!(unmarked.iter().all(|line| line.hit));
    assert_eq!(said(&shown[0]), (Some("Ana"), "Friday?"));

    let call = [
        segment("m", 0, "Microphone", "Friday?"),
        segment("m", 1_000, "Remote", "Friday."),
    ];
    let shown = lines(&call, &Names::default(), None, &[]);
    assert_eq!(said(&shown[0]), (Some("You"), "Friday?"));
    assert_eq!(said(&shown[1]), (Some("Remote"), "Friday."));
}
