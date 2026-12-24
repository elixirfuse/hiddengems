//! Deleting a meeting takes its text out of the files, not only out of the tables. There is
//! no other copy of a transcript, so whoever deletes one expects it to be gone.

mod common;

use std::collections::HashSet;
use std::path::Path;

use hiddengems_core::contract::SourceType;
use hiddengems_core::store::{EventRow, SegmentRow, Store, TranscriptUpdate};

/// A word that nothing else in the file contains. The start varies as well, because the
/// full-text index stores only the part in which a word differs from the one before it.
fn word(kind: char, n: usize) -> String {
    let mut seed = (n as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(kind);
    let mut word = String::new();
    for _ in 0..12 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        word.push(char::from(b'a' + (seed % 26) as u8));
    }
    word
}

/// The words of which the database or its log still holds a part long enough to be read.
fn found(db: &Path, words: &[String]) -> Vec<String> {
    let mut bytes = std::fs::read(db).unwrap();
    bytes.extend(std::fs::read(db.with_extension("db-wal")).unwrap_or_default());
    let parts: HashSet<&[u8]> = words.iter().map(|word| &word.as_bytes()[4..]).collect();
    let there: HashSet<&[u8]> = bytes.windows(8).filter(|w| parts.contains(w)).collect();
    words
        .iter()
        .filter(|word| there.contains(&word.as_bytes()[4..]))
        .cloned()
        .collect()
}

/// Records a meeting as the app does: each segment rewrites the running transcript, and the
/// finished text becomes a document.
fn record(store: &Store, id: &str, words: &[String]) {
    store
        .upsert_event(&EventRow {
            event_id: id.into(),
            name: "Meeting".into(),
            started_at: 1,
            ended_at: None,
            attendees: Vec::new(),
        })
        .unwrap();
    let mut text = String::new();
    for (n, word) in words.iter().enumerate() {
        let said = format!("we said {word} about the plan");
        text.push_str(&said);
        text.push('\n');
        let row = SegmentRow {
            id: None,
            event_id: id.into(),
            channel: "Remote".into(),
            start_ms: n as i64 * 10,
            end_ms: n as i64 * 10 + 9,
            text: said,
            speaker: "Remote".into(),
            confidence: None,
        };
        let running = TranscriptUpdate {
            timestamp: 1,
            transcript: &text,
        };
        store
            .append_segment(&row, Some(running), None::<(&str, fn(&mut _))>)
            .unwrap();
    }
    let mut document = common::source(&format!("doc-{id}"), Some("Meeting"));
    document.source_type = SourceType::Transcript;
    document.content = text.clone();
    store.insert_source(&document, id).unwrap();
    let mut chunk = common::chunk(&document.document_id, 0, 0);
    chunk.text = text;
    store.insert_chunks(&[chunk]).unwrap();
    store
        .link_event_document(id, &document.document_id)
        .unwrap();
}

#[test]
fn a_deleted_meeting_leaves_no_words_in_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("hiddengems.db");
    let store = Store::open(&db).unwrap();
    let words = |kind: char, count: usize| (0..count).map(|n| word(kind, n)).collect::<Vec<_>>();
    let (gone, kept, file) = (words('g', 300), words('k', 40), words('f', 400));

    // Files indexed before and after it, so that its text is also moved by index merges.
    let add = |n: usize, part: &[String]| {
        let mut source = common::source(&format!("file-{n}"), None);
        source.content = part.join(" ");
        store.insert_source(&source, "h").unwrap();
    };
    for (n, part) in file[..200].chunks(5).enumerate() {
        add(n, part);
    }
    record(&store, "gone", &gone);
    record(&store, "kept", &kept);
    for (n, part) in file[200..].chunks(5).enumerate() {
        add(n + 100, part);
    }
    assert_eq!(
        found(&db, &gone).len(),
        gone.len(),
        "the search finds words"
    );

    assert!(store.delete_meeting("gone", Some("doc-gone")).unwrap());

    let left = found(&db, &gone);
    assert!(
        left.is_empty(),
        "{} of {} words left",
        left.len(),
        gone.len()
    );
    assert_eq!(found(&db, &kept).len(), kept.len());
    assert_eq!(found(&db, &file).len(), file.len());
    store.check_everything_fts().unwrap();
    assert_eq!(store.fts_search(&kept[7], 5).unwrap(), ["doc-kept"]);
    assert_eq!(store.fts_search(&file[3], 5).unwrap(), ["file-0"]);
    assert!(store.fts_search(&gone[7], 5).unwrap().is_empty());
}

/// Earlier versions overwrote nothing, so their libraries hold meetings deleted long ago.
/// `hgem gc` compacts the file, which is the way to get rid of those.
#[test]
fn compacting_removes_what_earlier_versions_left() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("hiddengems.db");
    let gone: Vec<String> = (0..50).map(|n| word('g', n)).collect();
    drop(Store::open(&db).unwrap());
    let old = rusqlite::Connection::open(&db).unwrap();
    old.execute_batch("PRAGMA foreign_keys = ON; PRAGMA secure_delete = OFF")
        .unwrap();
    let sql = "INSERT INTO segments (meeting_id, channel, start_ms, end_ms, text, speaker)
               VALUES ('old', 'Remote', 0, 1, ?1, 'Remote')";
    old.execute_batch("INSERT INTO meetings (meeting_id, name, started_at) VALUES ('old', '', 0)")
        .unwrap();
    for word in &gone {
        old.execute(sql, [word]).unwrap();
    }
    old.execute_batch("DELETE FROM meetings").unwrap();
    drop(old);
    assert!(!found(&db, &gone).is_empty(), "nothing to clean up");

    let store = Store::open(&db).unwrap();
    store.vacuum().unwrap();
    drop(store);
    assert_eq!(found(&db, &gone), Vec::<String>::new());
}
