//! Concurrency follow-up: simultaneous first opens of one fresh database file. The
//! initial setup (WAL switch, first migration) takes the database write lock before
//! the per-connection `busy_timeout` guards it, so six racing opens used to fail with
//! `SQLITE_BUSY`. They now serialize per path and retry transient busy errors on a
//! bounded deadline.

use std::path::PathBuf;
use std::sync::Arc;

use hiddengems_core::store::Store;

#[test]
fn simultaneous_first_opens_of_a_fresh_database_all_succeed() {
    // Several fresh databases: one lucky run proves nothing.
    for database in 0..3 {
        let dir = tempfile::tempdir().unwrap();
        let path: Arc<PathBuf> = Arc::new(dir.path().join("index.db"));

        let handles: Vec<_> = (0..8)
            .map(|_| {
                let path = Arc::clone(&path);
                std::thread::spawn(move || Store::open(&*path))
            })
            .collect();
        for handle in handles {
            handle
                .join()
                .unwrap()
                .expect("every concurrent first open must succeed");
        }

        // The winner's setup holds for everyone: schema applied, WAL on.
        let check = Store::open(&*path).unwrap();
        assert_eq!(check.pragmas().unwrap().journal_mode, "wal");
        assert!(check.schema_version().unwrap() >= 1);
        assert!(
            check
                .object_names("table")
                .unwrap()
                .contains(&"documents".to_owned())
        );
        drop(check);
        drop(dir);
        let _ = database;
    }
}

/// The open path also survives a later thread joining while others already hold
/// connections (the per-path lock is per open, never a permanent grab).
#[test]
fn opens_after_the_first_wave_succeed_too() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.db");
    let first = Store::open(&path).unwrap();
    let handles: Vec<_> = (0..6)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || Store::open(&path))
        })
        .collect();
    for handle in handles {
        handle.join().unwrap().expect("later opens succeed");
    }
    assert!(first.schema_version().unwrap() >= 1);
}
