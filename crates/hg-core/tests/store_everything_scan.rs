//! Work done per segment write must not grow with the size of the index.
//! Counted with SQLite's own statement counters (trigger programs included) instead of
//! timed, so a busy machine cannot make it flaky.

use hiddengems_core::store::{EventRow, SegmentRow, Store};
use rusqlite::{Connection, StatementStatus};

fn seeded(path: &std::path::Path, segments: i64) -> Store {
    let store = Store::open(path).unwrap();
    store
        .upsert_event(&EventRow {
            event_id: "ev".into(),
            name: "Meeting".into(),
            started_at: 0,
            ended_at: None,
            attendees: Vec::new(),
        })
        .unwrap();
    for n in 0..segments {
        store
            .insert_segment(&SegmentRow {
                id: None,
                event_id: "ev".into(),
                channel: "Microphone".into(),
                start_ms: n * 10,
                end_ms: n * 10 + 5,
                text: format!("utterance word{n}"),
                speaker: "Microphone".into(),
                confidence: None,
            })
            .unwrap();
    }
    store
}

/// Virtual machine steps of `sql`, run to completion on an index of `segments` segments.
fn steps(sql: &str, segments: i64) -> i32 {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.db");
    drop(seeded(&path, segments));
    let conn = Connection::open(&path).unwrap();
    let mut statement = conn.prepare(sql).unwrap();
    let mut rows = statement.query([]).unwrap();
    while rows.next().unwrap().is_some() {}
    drop(rows);
    statement.get_status(StatementStatus::VmStep)
}

/// Eight times the rows must not cost anywhere near eight times the steps.
fn assert_cost_is_flat(sql: &str) {
    let (small, large) = (steps(sql, 50), steps(sql, 400));
    assert!(large < small * 2, "{small} -> {large} steps: {sql}");
}

#[test]
fn segment_writes_do_not_walk_every_indexed_segment() {
    assert_cost_is_flat("DELETE FROM segments WHERE id = 7");
    assert_cost_is_flat("UPDATE segments SET text = 'edited' WHERE id = 7");
}

#[test]
fn segment_edits_and_deletes_keep_the_index_in_step() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.db");
    let store = seeded(&path, 20);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "DELETE FROM segments WHERE id = 7;
         UPDATE segments SET text = 'edited phrase' WHERE id = 8;",
    )
    .unwrap();
    let hits = |query: &str| store.search_everything(query, 5).unwrap().len();
    store.check_everything_fts().unwrap();
    // Row ids start at 1, so id 7 held `word6` and id 8 held `word7`.
    assert_eq!((hits("word6"), hits("word7")), (0, 0));
    assert_eq!((hits("edited"), hits("word9")), (1, 1));
}
