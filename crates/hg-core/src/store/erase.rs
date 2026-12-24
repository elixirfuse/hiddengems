//! Deleting so that the bytes leave the files as well, for what has no other copy.
//!
//! Three things keep deleted text readable in a SQLite file. Free space is the first:
//! `store::open` sets `secure_delete`, which overwrites it. The full-text indexes are the
//! second: FTS5 only notes that an entry is gone, until a merge drops both. The third is the
//! write-ahead log, which has its own copy of each page.

use std::time::{Duration, Instant};

use rusqlite::Connection;

use crate::error::Result;

use super::{Store, write_tx};

impl Store {
    /// Deletes a meeting and `document_id`, its transcript in the library. Segments,
    /// transcripts, insights and document links cascade; notes stay, without the meeting.
    /// Voices that only this meeting had go too, unless someone named them.
    /// Returns whether there was such a meeting.
    ///
    /// Merging both full-text indexes takes time that grows with the library, about a second
    /// for 100 MB of text. All or nothing, so a deletion that failed can be repeated.
    pub fn delete_meeting(&self, event_id: &str, document_id: Option<&str>) -> Result<bool> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        if let Some(document_id) = document_id {
            tx.execute(
                "DELETE FROM documents WHERE document_id = ?1",
                [document_id],
            )?;
        }
        let removed = tx.execute("DELETE FROM meetings WHERE meeting_id = ?1", [event_id])?;
        // The fingerprint of a voice that nobody named and that no other meeting has.
        super::speakers::delete_unused(&tx)?;
        tx.execute_batch(
            "INSERT INTO fts (fts) VALUES ('optimize');
             INSERT INTO everything_fts (everything_fts) VALUES ('optimize');",
        )?;
        tx.commit()?;
        clear_log(&conn);
        Ok(removed > 0)
    }
}

/// How long to wait for another program that is reading.
const PATIENCE: Duration = Duration::from_secs(2);

/// Empties the write-ahead log. What was deleted is already gone from the tables, so a
/// failure is not an error: the next checkpoint or the last program to close clears it.
/// Returns whether it is empty now.
pub(super) fn clear_log(conn: &Connection) -> bool {
    let begun = Instant::now();
    loop {
        let blocked = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            row.get::<_, i64>(0)
        });
        if matches!(blocked, Ok(0)) {
            return true;
        }
        if begun.elapsed() > PATIENCE {
            tracing::warn!(target: "store", "deleted data stays in the write-ahead log for now");
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
