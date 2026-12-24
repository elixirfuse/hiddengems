//! Watched folders and file stamps.

use std::path::{MAIN_SEPARATOR_STR, Path};

use hiddengems_core::contract::{SourceRecord, SourceType};
use hiddengems_core::store::{FileStamp, IgnoreKind, StampOutcome, Store, Watching};

/// A path in the form of this system.
fn path(parts: &str) -> String {
    let root = if cfg!(windows) { r"\\?\C:\" } else { "/" };
    format!("{root}{}", parts.replace('/', MAIN_SEPARATOR_STR))
}

fn stamp(outcome: StampOutcome) -> FileStamp {
    FileStamp {
        size_bytes: 5,
        modified_ns: 1_700_000_000_123_456_789,
        reader: "1".into(),
        outcome,
    }
}

fn add_file(store: &Store, id: &str, uri: &str) {
    let record = SourceRecord {
        document_id: id.into(),
        content: "text".into(),
        source_link: uri.into(),
        source_type: SourceType::Text,
        timestamp: 0,
        document_name: None,
        image: None,
        mime_type: None,
        user_id: String::new(),
        embedding_model_id: String::new(),
    };
    store.insert_source(&record, "h").unwrap();
    store.record_file_location(uri, id, "h").unwrap();
}

#[test]
fn no_watched_folder_is_inside_another() {
    let store = Store::open_in_memory().unwrap();
    let added = |replaced: &[&str]| Watching::Added {
        replaced: replaced.iter().map(|at| path(at)).collect(),
    };
    assert_eq!(store.watch_folder(&path("u/docs/a")).unwrap(), added(&[]));
    assert_eq!(store.watch_folder(&path("u/docs/b")).unwrap(), added(&[]));
    // Not inside `docs`, only named like it.
    assert_eq!(store.watch_folder(&path("u/docs-old")).unwrap(), added(&[]));

    let covered = Watching::Covered {
        by: path("u/docs/a"),
    };
    assert_eq!(store.watch_folder(&path("u/docs/a")).unwrap(), covered);
    assert_eq!(store.watch_folder(&path("u/docs/a/deep")).unwrap(), covered);
    assert_eq!(
        store.watch_folder(&path("u/docs")).unwrap(),
        added(&["u/docs/a", "u/docs/b"])
    );
    assert_eq!(
        store.watched_folders().unwrap(),
        [path("u/docs"), path("u/docs-old")]
    );
}

#[test]
fn unwatching_forgets_the_stamps_below_and_no_others() {
    let store = Store::open_in_memory().unwrap();
    store.watch_folder(&path("u/docs")).unwrap();
    for file in ["u/docs/a.txt", "u/docs/sub/b.txt", "u/docs-old/c.txt"] {
        store
            .put_file_stamp(&path(file), &stamp(StampOutcome::Indexed))
            .unwrap();
    }
    add_file(&store, "a", &path("u/docs/a.txt"));
    add_file(&store, "c", &path("u/docs-old/c.txt"));
    let below = store.file_locations_below(&path("u/docs")).unwrap();
    assert_eq!(below.len(), 1, "{below:?}");

    assert!(!store.unwatch_folder(&path("u/other")).unwrap());
    assert!(store.unwatch_folder(&path("u/docs")).unwrap());
    assert!(store.stamped_below(&path("u/docs")).unwrap().is_empty());
    assert_eq!(
        store.file_stamp(&path("u/docs-old/c.txt")).unwrap(),
        Some(stamp(StampOutcome::Indexed)),
        "nanoseconds included"
    );
    assert!(store.source("a").unwrap().is_some(), "documents stay");
}

#[test]
fn a_document_removed_by_hand_is_marked_only_in_a_watched_folder() {
    let store = Store::open_in_memory().unwrap();
    store.watch_folder(&path("u/docs")).unwrap();
    let (inside, outside) = (path("u/docs/a.txt"), path("u/b.txt"));
    add_file(&store, "a", &inside);
    add_file(&store, "b", &outside);

    assert!(store.remove_document("a").unwrap());
    assert!(store.remove_document("b").unwrap());
    assert!(!store.remove_document("b").unwrap());
    let mark = store.file_stamp(&inside).unwrap().unwrap();
    assert_eq!(mark.outcome, StampOutcome::Removed);
    assert_eq!(store.file_stamp(&outside).unwrap(), None);

    store.forget_file_stamp(&inside).unwrap();
    assert_eq!(store.file_stamp(&inside).unwrap(), None);
}

#[test]
fn the_top_of_a_drive_holds_everything_on_it() {
    let store = Store::open_in_memory().unwrap();
    let (root, file) = (path(""), path("a.txt"));
    assert!(Path::new(&file).starts_with(&root));
    add_file(&store, "a", &file);
    assert_eq!(store.file_locations_below(&root).unwrap().len(), 1);
}

#[test]
fn ignoring_takes_the_documents_along_and_can_be_undone() {
    let store = Store::open_in_memory().unwrap();
    store.watch_folder(&path("u/docs")).unwrap();
    let file = path("u/docs/[2024]/a.txt");
    add_file(&store, "a", &file);
    add_file(&store, "b", &path("u/docs/b.txt"));
    let folder = path("u/docs/[2024]");

    let gone = store.ignore(IgnoreKind::Path, &folder, &["a".into()]);
    assert_eq!(gone.unwrap(), 1);
    store.ignore(IgnoreKind::Pattern, "*.csv", &[]).unwrap();
    // Saying it twice is no error.
    store.ignore(IgnoreKind::Path, &folder, &[]).unwrap();
    assert!(store.source("a").unwrap().is_none());
    assert!(store.source("b").unwrap().is_some());
    assert_eq!(store.file_location(&file).unwrap(), None);
    assert_eq!(
        store.file_stamp(&file).unwrap(),
        None,
        "not removed by hand"
    );
    assert_eq!(
        store.ignored().unwrap(),
        [
            (IgnoreKind::Path, folder.clone()),
            (IgnoreKind::Pattern, "*.csv".to_owned())
        ]
    );

    assert!(!store.stop_ignoring(IgnoreKind::Pattern, &folder).unwrap());
    assert!(store.stop_ignoring(IgnoreKind::Path, &folder).unwrap());
    assert!(!store.stop_ignoring(IgnoreKind::Path, &folder).unwrap());
    assert_eq!(store.ignored().unwrap().len(), 1);
}

#[test]
fn a_mark_made_while_the_file_was_read_is_not_overwritten() {
    let store = Store::open_in_memory().unwrap();
    store.watch_folder(&path("u/docs")).unwrap();
    let file = path("u/docs/a.txt");
    let indexed = stamp(StampOutcome::Indexed);
    let put = |stamp| store.put_file_stamp_unless_removed(&file, stamp).unwrap();
    let outcome = || store.file_stamp(&file).unwrap().map(|stamp| stamp.outcome);

    for new in [Some(&indexed), None] {
        // Removed after the new text was stored.
        add_file(&store, "a", &file);
        assert!(store.remove_document("a").unwrap());
        assert!(!put(new));
        assert_eq!(outcome(), Some(StampOutcome::Removed));
        // Removed before that, so the document came back.
        add_file(&store, "a", &file);
        add_file(&store, "b", &path("u/docs/b.txt"));
        assert!(!put(new));
        assert_eq!(outcome(), Some(StampOutcome::Removed));
        assert!(store.source("a").unwrap().is_none());
        assert!(store.source("b").unwrap().is_some());
    }

    store.forget_file_stamp(&file).unwrap();
    add_file(&store, "a", &file);
    assert!(put(Some(&indexed)));
    assert_eq!(outcome(), Some(StampOutcome::Indexed));
    assert!(put(None));
    assert_eq!(outcome(), None);
    assert!(store.source("a").unwrap().is_some());
}
