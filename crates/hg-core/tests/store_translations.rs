//! Saved translations: one per language beside the original, with its document's lifetime.

use hiddengems_core::contract::{SourceRecord, SourceType};
use hiddengems_core::store::{EventRow, Store};

const LEASE: &str = "Die Kündigungsfrist beträgt drei Monate.";

fn record(id: &str, content: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: content.into(),
        source_link: format!("/files/{id}.txt"),
        source_type: SourceType::Text,
        timestamp: 1,
        document_name: Some(format!("{id}.txt")),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: "mock@4".into(),
    }
}

fn save(store: &Store, id: &str, language: &str, text: &str) -> bool {
    store
        .save_translation(id, language, LEASE, text, "mock/script")
        .unwrap()
        .is_some()
}

#[test]
fn each_language_has_one_translation_and_the_original_stays() {
    let store = Store::open_in_memory().unwrap();
    store.insert_source(&record("lease", LEASE), "h").unwrap();
    assert!(store.translation("lease", "en").unwrap().is_none());

    assert!(save(&store, "lease", "en", "first try"));
    assert!(save(&store, "lease", "en", "Three months' notice."));
    assert!(save(&store, "lease", "fr", "Trois mois."));

    let english = store.translation("lease", "en").unwrap().unwrap();
    assert_eq!(english.text, "Three months' notice.");
    assert_eq!(english.model_id, "mock/script");
    assert!(english.current && english.created_at > 0);
    let french = store.translation("lease", "fr").unwrap().unwrap();
    assert_eq!(french.text, "Trois mois.");

    assert_eq!(
        store.source("lease").unwrap().unwrap().record.content,
        LEASE
    );
    assert!(store.fts_search("notice", 5).unwrap().is_empty());
}

#[test]
fn a_changed_document_makes_its_translation_out_of_date() {
    let store = Store::open_in_memory().unwrap();
    store.insert_source(&record("lease", LEASE), "h").unwrap();
    save(&store, "lease", "en", "Three months.");

    // Indexed again with the same text, as after a change of settings.
    store.insert_source(&record("lease", LEASE), "h2").unwrap();
    assert!(store.translation("lease", "en").unwrap().unwrap().current);

    store
        .insert_source(&record("lease", "Sechs Monate."), "h3")
        .unwrap();
    let old = store.translation("lease", "en").unwrap().unwrap();
    assert!(!old.current);
    assert_eq!(old.text, "Three months.");

    // The document changed while the model was still reading the earlier text.
    save(&store, "lease", "en", "Three months.");
    assert!(!store.translation("lease", "en").unwrap().unwrap().current);
}

#[test]
fn a_translation_goes_with_its_document_and_cannot_outlive_it() {
    let store = Store::open_in_memory().unwrap();
    store.insert_source(&record("lease", LEASE), "h").unwrap();
    save(&store, "lease", "en", "Three months.");
    assert!(store.delete_source("lease").unwrap());
    assert!(store.translation("lease", "en").unwrap().is_none());

    assert!(!save(&store, "lease", "en", "Three months."));
    store.insert_source(&record("lease", LEASE), "h").unwrap();
    assert!(store.translation("lease", "en").unwrap().is_none());
}

#[test]
fn deleting_a_meeting_erases_its_translation_from_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("hiddengems.db");
    let store = Store::open(&db).unwrap();
    store
        .upsert_event(&EventRow {
            event_id: "ev".into(),
            name: "Meeting".into(),
            started_at: 1,
            ended_at: None,
            attendees: Vec::new(),
        })
        .unwrap();
    store.insert_source(&record("ev", LEASE), "h").unwrap();
    save(&store, "ev", "en", "zugzwangquixotry");
    let holds = || {
        let mut bytes = std::fs::read(&db).unwrap();
        bytes.extend(std::fs::read(db.with_extension("db-wal")).unwrap_or_default());
        bytes.windows(16).any(|part| part == b"zugzwangquixotry")
    };
    assert!(holds());
    assert!(store.delete_meeting("ev", Some("ev")).unwrap());
    assert!(!holds());
}
