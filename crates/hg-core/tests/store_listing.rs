//! `Store::list_sources`: what a library view shows about each document.

use hiddengems_core::contract::{SourceRecord, SourceType};
use hiddengems_core::store::Store;

fn record(id: &str, timestamp: i64) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: format!("text of {id}"),
        source_link: format!("/files/{id}.txt"),
        source_type: SourceType::Text,
        timestamp,
        document_name: Some(format!("{id}.txt")),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: "mock@4".into(),
    }
}

#[test]
fn lists_newest_first_and_reports_documents_search_cannot_find() {
    let store = Store::open_in_memory().unwrap();
    assert!(store.list_sources().unwrap().is_empty());
    store
        .insert_source(&record("older", 1_000), "older")
        .unwrap();
    // `indexed_at` is the wall clock in ms, so the two writes need different ones.
    std::thread::sleep(std::time::Duration::from_millis(5));
    store
        .insert_source(&record("newer", 2_000), "newer")
        .unwrap();

    let listed = store.list_sources().unwrap();
    let ids: Vec<_> = listed.iter().map(|row| row.document_id.as_str()).collect();
    assert_eq!(ids, ["newer", "older"]);
    assert_eq!(listed[0].source_link, "/files/newer.txt");
    assert_eq!(listed[0].source_type, SourceType::Text);
    assert_eq!(listed[0].chunk_count, 0, "stored without chunks");
}
