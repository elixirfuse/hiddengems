//! The public [`Store`] methods over the audio tables (events, transcripts,
//! segments, event-document links). The row types and CRUD helpers live in
//! [`super`]; this is the consumer-facing surface (the A2 session manager and the
//! AUD-7/8/9 consumers all go through here).

use super::{EventRow, SegmentRow, TranscriptRow, TranscriptUpdate};
use crate::error::Result;
use crate::store::Store;

impl Store {
    /// Inserts or replaces an event row (the session record itself, not its audio).
    pub fn upsert_event(&self, event: &EventRow) -> Result<()> {
        super::upsert_event(&self.conn(), event)
    }

    pub fn event(&self, event_id: &str) -> Result<Option<EventRow>> {
        super::read_event_by_id(&self.conn(), event_id)
    }

    /// Most recently started events first (A3's `hgem insights last`).
    pub fn recent_events(&self, limit: u32) -> Result<Vec<EventRow>> {
        super::recent_events(&self.conn(), limit)
    }

    /// Renames an event atomically, updating any linked transcript source's `document_name`.
    /// Returns whether the event exists.
    pub fn rename_event(&self, event_id: &str, name: &str) -> Result<bool> {
        super::rename_event(&self.conn(), event_id, name)
    }

    /// Marks the session ended (`ended_at`, ms epoch). Returns whether the event exists.
    pub fn finalize_event(&self, event_id: &str, ended_at: i64) -> Result<bool> {
        super::set_ended_at(&self.conn(), event_id, Some(ended_at))
    }

    /// Marks the session running again (clears `ended_at`), for a resumed recording.
    /// Returns whether the event exists.
    pub fn reopen_event(&self, event_id: &str) -> Result<bool> {
        super::set_ended_at(&self.conn(), event_id, None)
    }

    /// [`Store::delete_meeting`] for one whose transcript is not in the library.
    pub fn delete_event(&self, event_id: &str) -> Result<bool> {
        self.delete_meeting(event_id, None)
    }

    /// Inserts or replaces a transcript snapshot (PK `(event_id, timestamp)`).
    pub fn upsert_transcript(&self, row: &TranscriptRow) -> Result<()> {
        super::upsert_transcript(&self.conn(), row)
    }

    /// Transcript snapshots of an event, oldest first.
    pub fn transcripts_of(&self, event_id: &str) -> Result<Vec<TranscriptRow>> {
        super::transcripts_of(&self.conn(), event_id)
    }

    /// Appends one closed segment to a recording: the segment row, the running
    /// transcript including its text, and a `kv` counter update (as in
    /// [`Store::update_kv`]). One transaction, so after a crash or a failed write the
    /// three still agree. Returns the segment's rowid.
    pub fn append_segment<F: FnOnce(&mut serde_json::Value)>(
        &self,
        row: &SegmentRow,
        transcript: Option<TranscriptUpdate<'_>>,
        counter: Option<(&str, F)>,
    ) -> Result<i64> {
        super::append_segment(&self.conn(), row, transcript, counter)
    }

    /// Inserts one closed speech segment on its own and returns its assigned rowid;
    /// durable (WAL) as soon as this returns. The segment's text enters `everything_fts` via trigger.
    pub fn insert_segment(&self, row: &SegmentRow) -> Result<i64> {
        super::insert_segment(&self.conn(), row)
    }

    /// Segments of an event in event-timeline order.
    pub fn segments_of(&self, event_id: &str) -> Result<Vec<SegmentRow>> {
        super::segments_of(&self.conn(), event_id)
    }

    // -- event <-> document links (AUD-5, consumed by AUD-7) ------------------

    /// Links an event to an indexed document (`meeting_files`; idempotent).
    pub fn link_event_document(&self, event_id: &str, document_id: &str) -> Result<()> {
        super::link_event_document(&self.conn(), event_id, document_id)
    }

    pub fn documents_of_event(&self, event_id: &str) -> Result<Vec<String>> {
        super::documents_of_event(&self.conn(), event_id)
    }

    pub fn events_of_document(&self, document_id: &str) -> Result<Vec<String>> {
        super::events_of_document(&self.conn(), document_id)
    }
}
