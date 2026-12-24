//! The meeting tables (AUD-5): `meetings`, `meeting_texts`, `segments` and `meeting_files`.
//! Timestamps are epoch milliseconds (spec 20); segment bounds are offsets
//! in milliseconds from the meeting's start, so a resumed session keeps appending to one
//! shared timeline. `document_id` stays the universal join key via
//! `meeting_files` (invariant 5).
//!
//! Every write is its own small transaction, which is what makes the A2 session
//! manager crash-safe: a closed segment is durable (WAL) before the next frame is
//! processed. Deleting a meeting cascades to its text, segments, answers and
//! document links; `meeting_notes` rows survive with a NULL `meeting_id` (see [`super::notes`]).

use rusqlite::OptionalExtension;

use super::write_tx;
use crate::error::{Result, StoreError};

/// The capture-channel labels the schema CHECK admits (`channel IN`);
/// `hg-audio`'s `Channel::label()` produces them.
pub const CHANNEL_MICROPHONE: &str = "Microphone";
/// The loopback/remote-participant role label.
pub const CHANNEL_REMOTE: &str = "Remote";

/// One recording session: a meeting or ad-hoc capture with its wall-clock bounds.
#[derive(Clone, Debug, PartialEq)]
pub struct EventRow {
    pub event_id: String,
    pub name: String,
    /// ms epoch.
    pub started_at: i64,
    /// ms epoch; `None` while the session runs.
    pub ended_at: Option<i64>,
    /// JSON array of attendee names.
    pub attendees: Vec<String>,
}

/// One `meeting_texts` row: the running (or final) transcript of an event.
/// There is one per event, keyed by its `started_at`, rewritten in
/// place as segments close — crash-safe and cheap to update (A2 session manager).
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptRow {
    pub event_id: String,
    /// ms epoch; the snapshot time (the manager uses the event's `started_at`).
    pub timestamp: i64,
    pub transcript: String,
}

/// New text for an event's running transcript.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TranscriptUpdate<'a> {
    /// ms epoch; the snapshot key, see [`TranscriptRow::timestamp`].
    pub timestamp: i64,
    pub transcript: &'a str,
}

/// One closed, transcribed speech segment. Content is stored once here and indexed
/// by `everything_fts` — the self-describing-row analog of invariant 4 for audio.
#[derive(Clone, Debug, PartialEq)]
pub struct SegmentRow {
    /// Rowid assigned on insert; `None` for a new row.
    pub id: Option<i64>,
    pub event_id: String,
    /// [`CHANNEL_MICROPHONE`] or [`CHANNEL_REMOTE`].
    pub channel: String,
    /// Offset from the event start (ms).
    pub start_ms: i64,
    /// Offset from the event start (ms), `>= start_ms`.
    pub end_ms: i64,
    /// Assembled transcript text (possibly empty when ASR returned nothing).
    pub text: String,
    /// Channel role label or an enrolled speaker name.
    pub speaker: String,
    /// Mean of the per-piece confidences when any are reported.
    pub confidence: Option<f32>,
}

pub(super) fn upsert_event(conn: &rusqlite::Connection, event: &EventRow) -> Result<()> {
    if event.event_id.is_empty() {
        return Err(StoreError::InvalidWrite("event_id must not be empty".into()).into());
    }
    let attendees = serde_json::to_string(&event.attendees)
        .map_err(|e| StoreError::InvalidWrite(format!("attendees: {e}")))?;
    conn.execute(
        "INSERT INTO meetings (meeting_id, name, started_at, ended_at, attendees)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (meeting_id) DO UPDATE SET
             name = excluded.name,
             started_at = excluded.started_at,
             ended_at = excluded.ended_at,
             attendees = excluded.attendees",
        rusqlite::params![
            event.event_id,
            event.name,
            event.started_at,
            event.ended_at,
            attendees
        ],
    )?;
    Ok(())
}

fn read_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventRow> {
    let attendees: String = row.get(4)?;
    Ok(EventRow {
        event_id: row.get(0)?,
        name: row.get(1)?,
        started_at: row.get(2)?,
        ended_at: row.get(3)?,
        attendees: serde_json::from_str(&attendees).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?,
    })
}

const EVENT_COLUMNS: &str = "meeting_id, name, started_at, ended_at, attendees";

pub(super) fn read_event_by_id(
    conn: &rusqlite::Connection,
    event_id: &str,
) -> Result<Option<EventRow>> {
    conn.query_row(
        &format!("SELECT {EVENT_COLUMNS} FROM meetings WHERE meeting_id = ?1"),
        [event_id],
        read_event,
    )
    .optional()
    .map_err(Into::into)
}

pub(super) fn recent_events(conn: &rusqlite::Connection, limit: u32) -> Result<Vec<EventRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {EVENT_COLUMNS} FROM meetings ORDER BY started_at DESC, meeting_id LIMIT ?1"
    ))?;
    let rows = stmt.query_map([limit], read_event)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub(super) fn rename_event(
    conn: &rusqlite::Connection,
    event_id: &str,
    name: &str,
) -> Result<bool> {
    let tx = write_tx(conn)?;
    let changed = tx.execute(
        "UPDATE meetings SET name = ?2 WHERE meeting_id = ?1",
        rusqlite::params![event_id, name],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    tx.execute(
        "UPDATE documents SET name = ?2
         WHERE kind = ?3
           AND document_id IN (SELECT document_id FROM meeting_files WHERE meeting_id = ?1)",
        rusqlite::params![
            event_id,
            name,
            crate::contract::SourceType::Transcript.to_u8()
        ],
    )?;
    tx.commit()?;
    Ok(true)
}

pub(super) fn set_ended_at(
    conn: &rusqlite::Connection,
    event_id: &str,
    ended_at: Option<i64>,
) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE meetings SET ended_at = ?2 WHERE meeting_id = ?1",
        rusqlite::params![event_id, ended_at],
    )?;
    Ok(changed > 0)
}

pub(super) fn upsert_transcript(conn: &rusqlite::Connection, row: &TranscriptRow) -> Result<()> {
    conn.execute(
        "INSERT INTO meeting_texts (meeting_id, started_at, text)
         VALUES (?1, ?2, ?3)
         ON CONFLICT (meeting_id, started_at) DO UPDATE SET
             text = excluded.text",
        rusqlite::params![row.event_id, row.timestamp, row.transcript],
    )?;
    Ok(())
}

pub(super) fn transcripts_of(
    conn: &rusqlite::Connection,
    event_id: &str,
) -> Result<Vec<TranscriptRow>> {
    let mut stmt = conn.prepare(
        "SELECT meeting_id, started_at, text
         FROM meeting_texts WHERE meeting_id = ?1 ORDER BY started_at",
    )?;
    let rows = stmt.query_map([event_id], |row| {
        Ok(TranscriptRow {
            event_id: row.get(0)?,
            timestamp: row.get(1)?,
            transcript: row.get(2)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

fn update_transcript_text(
    conn: &rusqlite::Connection,
    event_id: &str,
    update: TranscriptUpdate<'_>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO meeting_texts (meeting_id, started_at, text) VALUES (?1, ?2, ?3)
         ON CONFLICT (meeting_id, started_at) DO UPDATE SET text = excluded.text",
        rusqlite::params![event_id, update.timestamp, update.transcript],
    )?;
    Ok(())
}

/// Validates a segment write before SQLite sees it (the CHECKs hold regardless;
/// these produce readable errors).
pub(super) fn check_segment(row: &SegmentRow) -> Result<()> {
    let fail =
        |message: String| -> crate::error::Error { StoreError::InvalidWrite(message).into() };
    if row.event_id.is_empty() {
        return Err(fail("segment event_id must not be empty".into()));
    }
    if row.channel != CHANNEL_MICROPHONE && row.channel != CHANNEL_REMOTE {
        return Err(fail(format!(
            "segment channel must be `{CHANNEL_MICROPHONE}` or `{CHANNEL_REMOTE}`, got `{}`",
            row.channel
        )));
    }
    if row.start_ms < 0 || row.end_ms < row.start_ms {
        return Err(fail(format!(
            "segment bounds must satisfy 0 <= start_ms <= end_ms, got [{}, {}]",
            row.start_ms, row.end_ms
        )));
    }
    Ok(())
}

/// Inserts one segment row; returns the assigned rowid. Its own transaction, so the
/// row (and its `everything_fts` entry via trigger) is durable as soon as this returns.
pub(super) fn insert_segment(conn: &rusqlite::Connection, row: &SegmentRow) -> Result<i64> {
    check_segment(row)?;
    conn.execute(
        "INSERT INTO segments (meeting_id, channel, start_ms, end_ms, text, speaker, confidence)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![
            row.event_id,
            row.channel,
            row.start_ms,
            row.end_ms,
            row.text,
            row.speaker,
            row.confidence
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// The session's unit of durability; see [`Store::append_segment`](super::Store).
pub(super) fn append_segment<F: FnOnce(&mut serde_json::Value)>(
    conn: &rusqlite::Connection,
    row: &SegmentRow,
    transcript: Option<TranscriptUpdate<'_>>,
    counter: Option<(&str, F)>,
) -> Result<i64> {
    let tx = write_tx(conn)?;
    let id = insert_segment(&tx, row)?;
    if let Some(update) = transcript {
        update_transcript_text(&tx, &row.event_id, update)?;
    }
    if let Some((key, update)) = counter {
        super::kv::update_in_tx(&tx, key, update)?;
    }
    tx.commit()?;
    Ok(id)
}

pub(super) fn segments_of(conn: &rusqlite::Connection, event_id: &str) -> Result<Vec<SegmentRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, meeting_id, channel, start_ms, end_ms, text, speaker, confidence
         FROM segments WHERE meeting_id = ?1 ORDER BY start_ms, id",
    )?;
    let rows = stmt.query_map([event_id], |row| {
        Ok(SegmentRow {
            id: row.get(0)?,
            event_id: row.get(1)?,
            channel: row.get(2)?,
            start_ms: row.get(3)?,
            end_ms: row.get(4)?,
            text: row.get(5)?,
            speaker: row.get(6)?,
            confidence: row.get(7)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub(super) fn link_event_document(
    conn: &rusqlite::Connection,
    event_id: &str,
    document_id: &str,
) -> Result<()> {
    let tx = write_tx(conn)?;
    tx.execute(
        "INSERT INTO meeting_files (meeting_id, document_id) VALUES (?1, ?2)
         ON CONFLICT (meeting_id, document_id) DO NOTHING",
        rusqlite::params![event_id, document_id],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn documents_of_event(
    conn: &rusqlite::Connection,
    event_id: &str,
) -> Result<Vec<String>> {
    ids(
        conn,
        "SELECT document_id FROM meeting_files WHERE meeting_id = ?1 ORDER BY document_id",
        event_id,
    )
}

pub(super) fn events_of_document(
    conn: &rusqlite::Connection,
    document_id: &str,
) -> Result<Vec<String>> {
    ids(
        conn,
        "SELECT meeting_id FROM meeting_files WHERE document_id = ?1 ORDER BY meeting_id",
        document_id,
    )
}

fn ids(conn: &rusqlite::Connection, sql: &str, arg: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([arg], |row| row.get(0))?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

mod api;
