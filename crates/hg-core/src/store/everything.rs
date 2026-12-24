//! One word search over documents, segments, meeting texts and notes (`everything_fts`).
//!
//! The index holds no text: it reads the `everything_text` view, by the numbers that
//! `everything_rows` hands out. `fts` goes by the implicit rowids of `documents`, which
//! VACUUM may change; these numbers are a primary key and stay.

use rusqlite::Connection;

use crate::error::Result;

use super::fts::match_expression;

/// Something that holds the words that were searched.
#[derive(Clone, Debug, PartialEq)]
pub struct EverythingHit {
    /// `document`, `segment`, `transcript` or `note`.
    pub kind: String,
    /// The id of the document or note, the number of the segment, or the meeting's id.
    pub id: String,
    /// When the meeting of a transcript started; 0 for everything else.
    pub at: i64,
    /// All of its text.
    pub text: String,
}

/// `f.text` makes FTS5 read the view for the returned rows only. Joining the view instead
/// evaluates all of it for every query.
const SEARCH_SQL: &str = "SELECT r.kind, r.item_id, r.at, f.text
     FROM everything_fts f
     JOIN everything_rows r ON r.id = f.rowid
     WHERE everything_fts MATCH ?1
     ORDER BY f.rank
     LIMIT ?2";

/// Best match first, at most `limit`.
/// Plain text with no searchable word yields no hits.
pub(super) fn search(conn: &Connection, query: &str, limit: u32) -> Result<Vec<EverythingHit>> {
    let Some(expression) = match_expression(query) else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare(SEARCH_SQL)?;
    let rows = stmt.query_map(rusqlite::params![expression, limit], |row| {
        Ok(EverythingHit {
            kind: row.get(0)?,
            id: row.get(1)?,
            at: row.get(2)?,
            text: row.get(3)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

/// Makes the index anew from the view.
pub(super) fn rebuild(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT INTO everything_fts (everything_fts) VALUES ('rebuild')",
        [],
    )?;
    Ok(())
}

/// Fails when the index and the texts disagree.
pub(super) fn integrity_check(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT INTO everything_fts (everything_fts, rank) VALUES ('integrity-check', 1)",
        [],
    )?;
    Ok(())
}

use super::Store;

impl Store {
    /// Finds documents, segments, transcripts and notes by their words, best match first.
    /// `query` is plain text, never FTS5 syntax.
    pub fn search_everything(&self, query: &str, limit: u32) -> Result<Vec<EverythingHit>> {
        search(&self.conn(), query, limit)
    }

    /// Makes the index of [`Store::search_everything`] anew. [`Store::vacuum`] does too.
    pub fn rebuild_everything_fts(&self) -> Result<()> {
        rebuild(&self.conn())
    }

    /// Fails when that index and the texts disagree: a missing trigger, or an edit by hand.
    pub fn check_everything_fts(&self) -> Result<()> {
        integrity_check(&self.conn())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::NoteRow;

    /// Virtual machine steps one search takes on an index of `notes` notes. Counted, not
    /// timed, so a busy machine cannot make this flaky.
    fn search_steps(notes: usize) -> i32 {
        let store = Store::open_in_memory().unwrap();
        for n in 0..notes {
            store
                .upsert_note(&NoteRow {
                    id: format!("n{n}"),
                    event_id: None,
                    heading: format!("title{n}"),
                    draft: "body".into(),
                    finished: None,
                    style: None,
                    created_at: 0,
                    edited_at: None,
                    finished_at: None,
                })
                .unwrap();
        }
        let hits = store.search_everything("title9", 5).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].text.starts_with("title9\n"), "{hits:?}");

        let conn = store.conn();
        let mut stmt = conn.prepare(SEARCH_SQL).unwrap();
        let mut rows = stmt.query(rusqlite::params!["\"title9\"", 5]).unwrap();
        while rows.next().unwrap().is_some() {}
        drop(rows);
        stmt.get_status(rusqlite::StatementStatus::VmStep)
    }

    #[test]
    fn a_search_does_not_read_every_indexed_row() {
        let (small, large) = (search_steps(50), search_steps(400));
        assert!(large < small * 2, "{small} -> {large} steps");
    }
}
