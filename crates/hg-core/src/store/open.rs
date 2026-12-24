//! Opening the index file with owner-only permissions.
//!
//! The index holds plaintext document content, images and (later) transcripts, so on
//! Unix the directory `Store::open` creates is `0700` and the database files are
//! `0600`. SQLite creates `-wal` / `-shm` / `-journal` with the main file's mode, so
//! pre-creating the main file owner-only covers them; files left more permissive by an
//! older build are tightened on open. Other platforms rely on the per-user ACLs of the
//! platform data directory.
//!
//! Initial setup (the WAL switch and the first migration) also takes the database
//! write lock, and it runs before the connection's `busy_timeout` guards every later
//! statement. Concurrent first opens therefore serialize on a process-global mutex
//! keyed per database path, and transient `SQLITE_BUSY` from a *different* process
//! setting up the same file retries on a bounded deadline (concurrency follow-up).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::Connection;

use crate::error::{Error, Result, StoreError};

/// Suffixes SQLite appends to the main database path for its side files.
const SIDE_FILE_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Total budget for retrying a busy database during initial setup; generous but
/// finite, so a wedged writer still surfaces as an error instead of hanging the open.
const SETUP_RETRY_BUDGET: Duration = Duration::from_secs(10);

/// Pause between two attempts on a locked index.
const BUSY_RETRY_PAUSE: Duration = Duration::from_millis(25);

/// One init mutex per database path, created on first open and kept for the process
/// lifetime (`Store::open` is a cold path; the map stays small).
static SETUP_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

/// The per-path lock serializing this process's first-open sequence for `path`. Keyed
/// by the resolved directory, so different spellings of one file share a lock; the
/// directory must exist by now, the file itself may not.
fn setup_lock(path: &Path) -> Arc<Mutex<()>> {
    let key = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => {
            let parent = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            std::fs::canonicalize(parent)
                .map(|parent| parent.join(name))
                .unwrap_or_else(|_| path.to_path_buf())
        }
        _ => path.to_path_buf(),
    };
    let registry = SETUP_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut locks = registry
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// `true` when `error` is SQLite's transient "database is locked".
fn is_busy(error: &Error) -> bool {
    matches!(
        error,
        Error::Store(StoreError::Sqlite(rusqlite::Error::SqliteFailure(code, _)))
            if code.code == rusqlite::ffi::ErrorCode::DatabaseBusy
    )
}

/// Opens `path` with the full initial setup: owner-only file creation, the PRAGMAs and
/// any pending migration. The setup sequence runs under the per-path lock, so N
/// threads opening the same fresh file all succeed instead of racing at the WAL
/// switch or inside the migration sequence; a busy error from another process retries
/// until the deadline.
pub(super) fn open_file(path: &Path) -> Result<Connection> {
    prepare_parent(path)?;
    // The GUARD, not the `Arc`, must be bound here: holding only the `Arc` keeps the
    // mutex alive but never locks it, and racing setups then read each other's
    // mid-migration state (an empty `refinery_schema_history` beside an already
    // migrated schema makes refinery re-apply applied migrations).
    let lock = setup_lock(path);
    let _setup = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    create_db_file(path)?;
    retry_busy(SETUP_RETRY_BUDGET, || refuse_foreign_file(path))?;
    tighten_db_files(path)?;
    let mut conn = Connection::open(path)?;
    retry_busy(SETUP_RETRY_BUDGET, || initialize(&mut conn))?;
    Ok(conn)
}

/// Fails when `path` holds something other than an index, for example after `--db letter.txt`.
/// Runs before anything is changed: the next steps set the mode, switch to WAL and migrate.
fn refuse_foreign_file(path: &Path) -> Result<()> {
    let read_only = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    let foreign = match Connection::open_with_flags(path, read_only).and_then(holds_other_tables) {
        // A crash left a journal, which only a writer may roll back.
        Err(error) if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ReadOnly) => {
            holds_other_tables(Connection::open(path)?)?
        }
        outcome => outcome?,
    };
    if let Some(reason) = foreign {
        return Err(Error::config(
            "db_path",
            format!(
                "{} {reason}; choose another file for the index",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Why this is not an index, if it is not. No tables at all is a new one. The history table
/// alone is one whose setup was cut short.
fn holds_other_tables(conn: Connection) -> rusqlite::Result<Option<&'static str>> {
    conn.busy_timeout(super::BUSY_TIMEOUT)?;
    let (tables, ours, history): (i64, i64, i64) = conn.query_row(
        "SELECT count(*) FILTER (WHERE name <> 'refinery_schema_history'),
                count(*) FILTER (WHERE name IN ('documents', 'chunks', 'doc_state')),
                count(*) FILTER (WHERE name IN ('chunks', 'doc_state', 'refinery_schema_history'))
         FROM sqlite_master WHERE type = 'table'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(match (tables, ours, history) {
        (0, _, _) | (_, 3, _) => None,
        // Refinery would only say that a migration has another checksum.
        (_, _, 3) => Some("was made by a version of hiddengems from before the first release"),
        _ => Some("is the database of another program"),
    })
}

/// Runs `write` again for as long as another connection holds the lock, but starts no new
/// attempt after `budget`. Every attempt already waits [`super::BUSY_TIMEOUT`] by itself.
/// Blocks the calling thread.
pub fn retry_busy<T>(budget: Duration, mut write: impl FnMut() -> Result<T>) -> Result<T> {
    let deadline = Instant::now() + budget;
    loop {
        match write() {
            Err(error) if is_busy(&error) && Instant::now() < deadline => {
                tracing::warn!(target: "store", "the index is locked by another process; retrying");
                std::thread::sleep(BUSY_RETRY_PAUSE);
            }
            outcome => return outcome,
        }
    }
}

/// Creates the parent directory (owner-only) when missing.
fn prepare_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        create_private_dir_all(parent)?;
    }
    Ok(())
}

/// The PRAGMAs and migration sequence every connection runs once, before any other
/// statement. With the default 0 ms timeout a concurrent open would fail with
/// `SQLITE_BUSY` instead of waiting, so `busy_timeout` is installed first.
pub(super) fn initialize(conn: &mut Connection) -> Result<()> {
    // First: switching to WAL takes a write lock, and with the default 0 ms timeout
    // a concurrent `Store::open` would fail with SQLITE_BUSY instead of waiting.
    conn.busy_timeout(super::BUSY_TIMEOUT)?;
    // Any `transaction()` on this connection (refinery's included) is IMMEDIATE.
    conn.set_transaction_behavior(rusqlite::TransactionBehavior::Immediate);
    // Before any transaction: journal_mode cannot change inside one, and the
    // migrations rely on foreign_keys being on for this connection.
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    // On every connection and for every write: a running transcript is rewritten with each
    // segment, so by the time a meeting is deleted, free pages hold older copies of it.
    conn.pragma_update(None, "secure_delete", "ON")?;
    super::migrations::run(conn)
}

#[cfg(unix)]
fn create_private_dir_all(dir: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    // `mode` applies to every directory the recursive builder creates; directories
    // that already exist higher up are left as they are.
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    Ok(())
}

#[cfg(not(unix))]
fn create_private_dir_all(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    Ok(())
}

/// Creates the database file (owner-only) when missing.
#[cfg(unix)]
fn create_db_file(path: &Path) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Takes existing database files away from other users.
#[cfg(unix)]
pub(super) fn tighten_db_files(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    // SQLite follows a symlinked database and keeps the side files next to the target.
    let path = &std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut files = vec![path.to_path_buf()];
    files.extend(SIDE_FILE_SUFFIXES.iter().map(|suffix| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        std::path::PathBuf::from(name)
    }));
    for file in files {
        let Ok(meta) = std::fs::symlink_metadata(&file) else {
            continue;
        };
        if meta.is_file() && meta.permissions().mode() & 0o077 != 0 {
            match std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)) {
                Ok(()) => {}
                // SQLite may unlink `-wal`/`-shm`/`-journal` between `symlink_metadata` and here.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn create_db_file(path: &Path) -> Result<()> {
    let _ = SIDE_FILE_SUFFIXES;
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?;
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn tighten_db_files(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The serialization itself, not just its outcome: racing opens also succeed through
    /// the busy retry, which is how an unlocked mutex went unnoticed here.
    #[test]
    fn an_open_waits_for_the_setup_lock_of_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        let lock = setup_lock(&path);
        let held = lock.lock().unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        // Another spelling of the same file must find the same lock.
        let alias = dir.path().join(".").join("index.db");
        let opener = std::thread::spawn(move || tx.send(open_file(&alias).is_ok()).unwrap());
        assert!(
            rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "the open ran without taking the lock"
        );
        drop(held);
        assert!(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        opener.join().unwrap();
    }

    #[test]
    fn only_a_locked_index_is_retried_and_only_within_the_budget() {
        let failing = |code| -> Result<()> {
            Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None).into())
        };
        let attempts = |budget, code, succeed_on: usize| {
            let mut attempt = 0;
            let outcome = retry_busy(budget, || {
                attempt += 1;
                if attempt == succeed_on {
                    return Ok(());
                }
                failing(code)
            });
            (attempt, outcome.is_ok())
        };
        let long = Duration::from_secs(60);
        assert_eq!(attempts(long, rusqlite::ffi::SQLITE_BUSY, 3), (3, true));
        assert_eq!(
            attempts(long, rusqlite::ffi::SQLITE_CONSTRAINT, 3),
            (1, false)
        );
        assert_eq!(
            attempts(Duration::ZERO, rusqlite::ffi::SQLITE_BUSY, 3),
            (1, false)
        );
    }
}
