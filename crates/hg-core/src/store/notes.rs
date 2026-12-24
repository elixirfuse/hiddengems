//! Notes and answers of a meeting. A note holds what someone typed (the draft) beside what a
//! model made of it, so that neither ever overwrites the other. It outlives its meeting.

use rusqlite::{Connection, OptionalExtension};

use crate::error::{Error, Result, StoreError};

/// The values of `meeting_notes.style`, see [`crate::rag::NoteStyle`].
pub const NOTE_STYLES: [&str; 3] = ["short", "normal", "detailed"];

/// One note. Times are ms epoch.
#[derive(Clone, Debug, PartialEq)]
pub struct NoteRow {
    pub id: String,
    /// `None` for a note of no meeting, or of one that was deleted.
    pub event_id: Option<String>,
    pub heading: String,
    /// What someone typed.
    pub draft: String,
    /// What a model made of the draft.
    pub finished: Option<String>,
    /// One of [`NOTE_STYLES`]; `None` until there is a finished text.
    pub style: Option<String>,
    pub created_at: i64,
    pub edited_at: Option<i64>,
    pub finished_at: Option<i64>,
}

/// A question about a meeting and the answer it got.
#[derive(Clone, Debug, PartialEq)]
pub struct AnswerRow {
    pub event_id: String,
    /// ms epoch.
    pub asked_at: i64,
    pub question: String,
    pub answer: String,
}

fn validate_note(note: &NoteRow) -> Result<()> {
    let fail = |message: String| -> Error { StoreError::InvalidWrite(message).into() };
    if note.id.is_empty() {
        return Err(fail("note id must not be empty".into()));
    }
    if let Some(style) = &note.style
        && !NOTE_STYLES.contains(&style.as_str())
    {
        return Err(fail(format!(
            "the style of a note must be one of {:?}, got `{style}`",
            NOTE_STYLES
        )));
    }
    Ok(())
}

pub(super) fn upsert_note(conn: &Connection, note: &NoteRow) -> Result<()> {
    validate_note(note)?;
    conn.execute(
        "INSERT INTO meeting_notes (id, meeting_id, heading, draft, finished, style,
                                    created_at, edited_at, finished_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (id) DO UPDATE SET
             meeting_id = excluded.meeting_id,
             heading = excluded.heading,
             draft = excluded.draft,
             finished = excluded.finished,
             style = excluded.style,
             created_at = excluded.created_at,
             edited_at = excluded.edited_at,
             finished_at = excluded.finished_at",
        rusqlite::params![
            note.id,
            note.event_id,
            note.heading,
            note.draft,
            note.finished,
            note.style,
            note.created_at,
            note.edited_at,
            note.finished_at
        ],
    )?;
    Ok(())
}

fn read_note(row: &rusqlite::Row<'_>) -> rusqlite::Result<NoteRow> {
    Ok(NoteRow {
        id: row.get(0)?,
        event_id: row.get(1)?,
        heading: row.get(2)?,
        draft: row.get(3)?,
        finished: row.get(4)?,
        style: row.get(5)?,
        created_at: row.get(6)?,
        edited_at: row.get(7)?,
        finished_at: row.get(8)?,
    })
}

const NOTE_COLUMNS: &str =
    "id, meeting_id, heading, draft, finished, style, created_at, edited_at, finished_at";

pub(super) fn read_note_by_id(conn: &Connection, id: &str) -> Result<Option<NoteRow>> {
    conn.query_row(
        &format!("SELECT {NOTE_COLUMNS} FROM meeting_notes WHERE id = ?1"),
        [id],
        read_note,
    )
    .optional()
    .map_err(Into::into)
}

pub(super) fn notes_of_event(conn: &Connection, event_id: &str) -> Result<Vec<NoteRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {NOTE_COLUMNS} FROM meeting_notes WHERE meeting_id = ?1 ORDER BY created_at, id"
    ))?;
    let rows = stmt.query_map([event_id], read_note)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub(super) fn delete_note(conn: &Connection, id: &str) -> Result<bool> {
    let changed = conn.execute("DELETE FROM meeting_notes WHERE id = ?1", [id])?;
    Ok(changed > 0)
}

pub(super) fn insert_answer(conn: &Connection, row: &AnswerRow) -> Result<()> {
    if row.event_id.is_empty() || row.question.is_empty() {
        return Err(StoreError::InvalidWrite(
            "an answer needs its meeting and its question".into(),
        )
        .into());
    }
    conn.execute(
        "INSERT INTO meeting_answers (meeting_id, asked_at, question, answer)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (meeting_id, asked_at, question) DO UPDATE SET answer = excluded.answer",
        rusqlite::params![row.event_id, row.asked_at, row.question, row.answer],
    )?;
    Ok(())
}

pub(super) fn answers_of(conn: &Connection, event_id: &str) -> Result<Vec<AnswerRow>> {
    let mut stmt = conn.prepare(
        "SELECT meeting_id, asked_at, question, answer
         FROM meeting_answers WHERE meeting_id = ?1 ORDER BY asked_at, question",
    )?;
    let rows = stmt.query_map([event_id], |row| {
        Ok(AnswerRow {
            event_id: row.get(0)?,
            asked_at: row.get(1)?,
            question: row.get(2)?,
            answer: row.get(3)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

use super::Store;

impl Store {
    /// Inserts or replaces a note.
    pub fn upsert_note(&self, note: &NoteRow) -> Result<()> {
        upsert_note(&self.conn(), note)
    }

    pub fn note(&self, id: &str) -> Result<Option<NoteRow>> {
        read_note_by_id(&self.conn(), id)
    }

    /// Saves what someone wrote. The finished text stays, older than this edit: the times of
    /// the two always tell which is newer, also after the clock was set back. False when nothing
    /// changed.
    pub fn save_note_text(
        &self,
        id: &str,
        event_id: Option<&str>,
        heading: &str,
        draft: &str,
        at_ms: i64,
    ) -> Result<bool> {
        let changed = self.conn().execute(
            "INSERT INTO meeting_notes (id, meeting_id, heading, draft, created_at, edited_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT (id) DO UPDATE SET
                 heading = excluded.heading,
                 draft = excluded.draft,
                 edited_at = max(?5, coalesce(finished_at, 0) + 1)
             WHERE draft <> excluded.draft",
            rusqlite::params![id, event_id, heading, draft, at_ms],
        )?;
        Ok(changed > 0)
    }

    /// Saves what a model made of `draft`. False when the note says something else by now,
    /// or is gone.
    pub fn save_finished_note(
        &self,
        id: &str,
        draft: &str,
        finished: &str,
        style: &str,
        at_ms: i64,
    ) -> Result<bool> {
        let changed = self.conn().execute(
            "UPDATE meeting_notes SET finished = ?3, style = ?4,
                 finished_at = max(?5, coalesce(edited_at, 0) + 1)
             WHERE id = ?1 AND draft = ?2",
            rusqlite::params![id, draft, finished, style, at_ms],
        )?;
        Ok(changed > 0)
    }

    /// Notes belonging to an event, oldest first.
    pub fn notes_of_event(&self, event_id: &str) -> Result<Vec<NoteRow>> {
        notes_of_event(&self.conn(), event_id)
    }

    /// Deletes a note. Returns whether there was one.
    pub fn delete_note(&self, id: &str) -> Result<bool> {
        delete_note(&self.conn(), id)
    }

    /// Records an answer. The same question at the same time replaces it.
    pub fn insert_answer(&self, row: &AnswerRow) -> Result<()> {
        insert_answer(&self.conn(), row)
    }

    /// Answers about an event, oldest first.
    pub fn answers_of(&self, event_id: &str) -> Result<Vec<AnswerRow>> {
        answers_of(&self.conn(), event_id)
    }
}
