//! Opening an index at a path that already holds somebody's file (`--db letter.txt`).

use hiddengems_core::store::Store;

/// Content, and on Unix the mode.
fn state(path: &std::path::Path) -> (Vec<u8>, u32) {
    #[cfg(unix)]
    let mode = std::os::unix::fs::PermissionsExt::mode(&path.metadata().unwrap().permissions());
    #[cfg(not(unix))]
    let mode = 0;
    (std::fs::read(path).unwrap(), mode)
}

fn readable_by_all(path: &std::path::Path) {
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
    #[cfg(not(unix))]
    let _ = path;
}

fn left_alone(path: &std::path::Path) -> String {
    readable_by_all(path);
    let before = state(path);
    let error = Store::open(path).err().expect("refused").to_string();
    assert!(state(path) == before, "{} was changed", path.display());
    error
}

#[test]
fn a_file_that_is_no_database_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in [
        ("short.txt", "Hi".into()),
        ("long.txt", "Hello ".repeat(900)),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        let error = left_alone(&path);
        assert!(error.contains("not a database"), "{error}");
    }
}

#[test]
fn the_database_of_another_program_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    for (name, sql) in [
        (
            "photos.db",
            "CREATE TABLE photos (id); INSERT INTO photos VALUES (1);",
        ),
        (
            "wal.db",
            "PRAGMA journal_mode = WAL; CREATE TABLE photos (id);",
        ),
        // Another Rust program with the same migration library.
        (
            "refinery.db",
            "CREATE TABLE refinery_schema_history (version); CREATE TABLE photos (id);",
        ),
    ] {
        let path = dir.path().join(name);
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        let error = left_alone(&path);
        assert!(error.contains("another program"), "{error}");
    }
}

#[test]
fn an_index_and_an_unfinished_one_still_open() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty.db");
    std::fs::write(&empty, "").unwrap();
    Store::open(&empty).unwrap();
    Store::open(&empty).unwrap();

    // What a crash in the first setup leaves.
    let begun = dir.path().join("begun.db");
    rusqlite::Connection::open(&begun)
        .unwrap()
        .execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE refinery_schema_history (
                 version int4 PRIMARY KEY, name VARCHAR(255),
                 applied_on VARCHAR(255), checksum VARCHAR(255));",
        )
        .unwrap();
    Store::open(&begun).unwrap();
}

/// A library from before the first release holds other tables under the same version number.
/// Refinery would only say that a migration has another checksum.
#[test]
fn a_library_from_before_the_first_release_is_refused_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hiddengems.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE refinery_schema_history (version INTEGER PRIMARY KEY);
             CREATE TABLE chunks (id INTEGER); CREATE TABLE doc_state (id INTEGER);
             CREATE TABLE older (id INTEGER)",
        )
        .unwrap();
    let error = left_alone(&path);
    assert!(error.contains("before the first release"), "{error}");
}
