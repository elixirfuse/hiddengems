//! Embedded schema migrations, run by refinery.
//!
//! The SQL lives in the crate's `migrations/` directory; the path below is
//! relative to this crate's `Cargo.toml`.

use refinery::Runner;
use refinery::error::Kind;
use rusqlite::Connection;

use crate::error::{Error, Result, StoreError};

mod embedded {
    refinery::embed_migrations!("migrations");
}

/// Applies every pending migration. Idempotent: refinery records applied versions in its
/// own `refinery_schema_history` table.
pub fn run(conn: &mut Connection) -> Result<()> {
    run_with(embedded::migrations::runner(), conn)
}

fn run_with(runner: Runner, conn: &mut Connection) -> Result<()> {
    // Grouped: refinery otherwise commits a migration and its history row separately, so a
    // crash between the two leaves an index that can never be opened again.
    let runner = runner.set_grouped(true);
    match runner.run(conn) {
        Ok(_) => Ok(()),
        Err(error) if as_busy(&error).is_some() => Err(store_error(&error)),
        // refinery reads the applied list before it takes the write lock, so another process
        // may have applied the same migrations in between. The failed batch rolled back;
        // a second run reads the list again and, after a lost race, finds nothing to do.
        Err(_) => runner.run(conn).map(|_| ()).map_err(|e| store_error(&e)),
    }
}

/// The SQLite failure behind `error` when the database was merely busy.
fn as_busy(error: &refinery::Error) -> Option<rusqlite::Error> {
    let Kind::Connection(_, source) = error.kind() else {
        return None;
    };
    match source.downcast_ref::<rusqlite::Error>()? {
        rusqlite::Error::SqliteFailure(code, message)
            if code.code == rusqlite::ErrorCode::DatabaseBusy =>
        {
            Some(rusqlite::Error::SqliteFailure(*code, message.clone()))
        }
        _ => None,
    }
}

/// Busy stays a SQLite error, because the open path retries exactly that.
fn store_error(error: &refinery::Error) -> Error {
    match as_busy(error) {
        Some(busy) => StoreError::Sqlite(busy).into(),
        None => StoreError::Migration(error.to_string()).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_upgrade_leaves_nothing_half_applied() {
        let migrations = [
            refinery::Migration::unapplied("V1__good", "CREATE TABLE good (id);").unwrap(),
            refinery::Migration::unapplied("V2__bad", "CREATE TABLE bad (;").unwrap(),
        ];
        let mut conn = Connection::open_in_memory().unwrap();
        assert!(matches!(
            run_with(Runner::new(&migrations), &mut conn),
            Err(Error::Store(StoreError::Migration(_)))
        ));
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'good'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0, "schema change and history row commit together");
    }

    #[test]
    fn a_busy_database_stays_a_retryable_sqlite_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        let holder = Connection::open(&path).unwrap();
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        let mut conn = Connection::open(&path).unwrap();
        conn.busy_timeout(std::time::Duration::ZERO).unwrap();
        assert!(matches!(
            run(&mut conn),
            Err(Error::Store(StoreError::Sqlite(
                rusqlite::Error::SqliteFailure(code, _)
            ))) if code.code == rusqlite::ErrorCode::DatabaseBusy
        ));
    }

    /// A segment is looked up by its number, which is not text as the ids of the others are.
    #[test]
    fn segments_stay_searchable_through_edits_and_leave_with_their_meeting() {
        let mut conn = Connection::open_in_memory().unwrap();
        run(&mut conn).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             INSERT INTO meetings (meeting_id, name, started_at) VALUES ('m', 'Meeting', 0);
             INSERT INTO segments (id, meeting_id, channel, start_ms, end_ms, text, speaker)
             VALUES (1, 'm', 'Remote', 0, 5, 'alpha', 'Remote'),
                    (2, 'm', 'Remote', 5, 9, 'beta', 'Remote');",
        )
        .unwrap();
        let hits = |conn: &Connection, word: &str| -> i64 {
            conn.query_row(
                "SELECT count(*) FROM everything_fts WHERE everything_fts MATCH ?1",
                [word],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert_eq!((hits(&conn, "alpha"), hits(&conn, "beta")), (1, 1));
        conn.execute_batch("UPDATE segments SET text = 'gamma' WHERE id = 1")
            .unwrap();
        assert_eq!((hits(&conn, "alpha"), hits(&conn, "gamma")), (0, 1));
        conn.execute_batch(
            "DELETE FROM meetings;
             INSERT INTO everything_fts (everything_fts, rank) VALUES ('integrity-check', 1);",
        )
        .unwrap();
        assert_eq!((hits(&conn, "beta"), hits(&conn, "gamma")), (0, 0));
    }

    /// The plan is the proof that listing documents stays off the rows: a table scan walks
    /// the text of every one.
    #[test]
    fn documents_are_listed_without_reading_their_text() {
        let mut conn = Connection::open_in_memory().unwrap();
        run(&mut conn).unwrap();
        conn.execute_batch(
            "INSERT INTO documents (document_id, location, kind, dated_at, content_hash, indexed_at)
             VALUES ('a', '/a', 0, 0, 'a', 1), ('c', '/c', 0, 0, 'c', 2), ('b', '/b', 0, 0, 'b', 2);",
        )
        .unwrap();
        let column = |sql: &str, index: usize| -> Vec<String> {
            let mut stmt = conn.prepare(sql).unwrap();
            let rows = stmt.query_map([], |row| row.get(index)).unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        };
        let list = crate::store::listing::LIST_SOURCES;
        assert_eq!(column(list, 0), ["b", "c", "a"]);
        let plan = column(&format!("EXPLAIN QUERY PLAN {list}"), 3);
        assert_eq!(plan[0], "SCAN s USING COVERING INDEX documents_listing");
        assert!(
            !plan.iter().any(|step| step.contains("TEMP B-TREE")),
            "{plan:?}"
        );
    }

    /// An older build does not know what it would leave out or break.
    #[test]
    fn an_older_build_refuses_an_index_from_a_newer_one() {
        let newer = [
            embedded::migrations::runner().get_migrations()[0].clone(),
            refinery::Migration::unapplied("V2__more", "CREATE TABLE more (id);").unwrap(),
        ];
        let mut conn = Connection::open_in_memory().unwrap();
        run_with(Runner::new(&newer), &mut conn).unwrap();
        assert!(matches!(
            run(&mut conn),
            Err(Error::Store(StoreError::Migration(_)))
        ));
    }
}
