//! The `file_locations` table (IDX-8): one document per canonical URI. The stored
//! `content_hash` is the hash of the indexed
//! text — the same value `doc_state` carries — so "same URI, same bytes" is a pure skip
//! and changed bytes re-index in place.

use rusqlite::{OptionalExtension, Row, Transaction};

use crate::error::Result;

use super::{Store, now_ms, write_tx};

/// One row of `file_locations`.
#[derive(Clone, Debug, PartialEq)]
pub struct FileLocation {
    pub canonical_uri: String,
    pub document_id: String,
    pub content_hash: String,
    /// ms epoch.
    pub indexed_at: i64,
}

impl Store {
    // -- file_locations -------------------------------------------------------

    /// The document a canonical URI was ingested as, with the hash of the indexed text
    /// (IDX-8).
    pub fn file_location(&self, canonical_uri: &str) -> Result<Option<FileLocation>> {
        self.conn()
            .query_row(
                "SELECT uri, document_id, content_hash, indexed_at
                 FROM file_locations WHERE uri = ?1",
                [canonical_uri],
                read_row,
            )
            .optional()
            .map_err(Into::into)
    }

    /// Every URI mapping, ordered by URI. For finding files that are gone from disk.
    pub fn file_locations(&self) -> Result<Vec<FileLocation>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT uri, document_id, content_hash, indexed_at
             FROM file_locations ORDER BY uri",
        )?;
        let rows = stmt.query_map([], read_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Whether `document_id` is what a file other than `canonical_uri` was indexed as. An id
    /// is made from a path and stays when the file moves, so another file can come to have
    /// the same one.
    pub fn is_document_of_another_file(
        &self,
        document_id: &str,
        canonical_uri: &str,
    ) -> Result<bool> {
        self.conn()
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM file_locations
                                WHERE document_id = ?1 AND uri != ?2)",
                [document_id, canonical_uri],
                |row| row.get(0),
            )
            .map_err(Into::into)
    }

    /// URI mappings whose recorded payload hash matches `content_hash`. Used to detect
    /// renamed or moved files without re-embedding.
    pub fn file_locations_by_hash(&self, content_hash: &str) -> Result<Vec<FileLocation>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT uri, document_id, content_hash, indexed_at
             FROM file_locations WHERE content_hash = ?1 ORDER BY indexed_at DESC",
        )?;
        let rows = stmt.query_map([content_hash], read_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Moves a document's URI record, source link and display name in one transaction,
    /// clearing the old path's file stamp. Returns `false` if the old mapping no longer
    /// matches `document_id`.
    pub fn relocate_document(
        &self,
        document_id: &str,
        old_uri: &str,
        new_uri: &str,
        new_name: &str,
    ) -> Result<bool> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        let content_hash: Option<String> = tx
            .query_row(
                "SELECT content_hash FROM file_locations
                 WHERE uri = ?1 AND document_id = ?2",
                [old_uri, document_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(content_hash) = content_hash else {
            return Ok(false);
        };
        tx.execute(
            "UPDATE documents SET location = ?2, name = ?3 WHERE document_id = ?1",
            [document_id, new_uri, new_name],
        )?;
        tx.execute("DELETE FROM file_locations WHERE uri = ?1", [old_uri])?;
        record_in_tx(&tx, new_uri, document_id, &content_hash)?;
        tx.execute("DELETE FROM file_stamps WHERE uri = ?1", [old_uri])?;
        tx.commit()?;
        Ok(true)
    }

    /// Records (or updates) the URI -> document mapping after a successful index.
    /// Standalone, so only for callers that have no document write to pair it with —
    /// the ingest pipeline uses [`Store::replace_document_with_uri`] instead, which
    /// commits the mapping in the same transaction as the document it names.
    pub fn record_file_location(
        &self,
        canonical_uri: &str,
        document_id: &str,
        content_hash: &str,
    ) -> Result<()> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        record_in_tx(&tx, canonical_uri, document_id, content_hash)?;
        tx.commit()?;
        Ok(())
    }

    /// Forgets a URI mapping (used when its document was deleted).
    pub fn forget_file_location(&self, canonical_uri: &str) -> Result<bool> {
        let removed = self
            .conn()
            .execute("DELETE FROM file_locations WHERE uri = ?1", [canonical_uri])?;
        Ok(removed > 0)
    }

    /// The embedding space of the index (invariant 1), for `hgem status`. The chunks decide:
    /// a document without text keeps the model it was last seen with, which may be retired.
    /// `None` when the index is empty.
    pub fn index_model_id(&self) -> Result<Option<String>> {
        self.conn()
            .query_row(
                "SELECT coalesce(
                     (SELECT embedding_model_id FROM chunks LIMIT 1),
                     (SELECT embedding_model_id FROM documents WHERE embedding_model_id != '' LIMIT 1))",
                [],
                |row| row.get(0),
            )
            .map_err(Into::into)
    }

    /// The model id and dimensions of the chunks that do not belong to `document_id`, or
    /// `None` when there are none. A document being replaced does not count: re-indexing
    /// the only document is how a small index moves to a new model.
    pub(crate) fn space_besides(&self, document_id: &str) -> Result<Option<(String, u32)>> {
        self.conn()
            .query_row(
                "SELECT embedding_model_id, length(embedding) / 4 FROM chunks
                 WHERE document_id != ?1 LIMIT 1",
                [document_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(Into::into)
    }

    /// Document counts grouped by `source_type` (the stored u8), for `hgem status`.
    pub fn source_counts(&self) -> Result<Vec<(u8, u64)>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT kind, count(*) FROM documents GROUP BY kind ORDER BY kind")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)? as u8, row.get::<_, i64>(1)? as u64))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }
}

pub(super) fn read_row(row: &Row<'_>) -> rusqlite::Result<FileLocation> {
    Ok(FileLocation {
        canonical_uri: row.get(0)?,
        document_id: row.get(1)?,
        content_hash: row.get(2)?,
        indexed_at: row.get(3)?,
    })
}

/// The mapping step of a document replace. Text that did not come from a file forgets the
/// file: a row that stayed would make the next ingest call that file unchanged (RV-20).
pub(super) fn replace_in_tx(
    tx: &Transaction<'_>,
    document_id: &str,
    file_location: Option<(&str, &str)>,
) -> Result<()> {
    match file_location {
        Some((canonical_uri, content_hash)) => {
            record_in_tx(tx, canonical_uri, document_id, content_hash)
        }
        None => {
            tx.execute(
                "DELETE FROM file_locations WHERE document_id = ?1",
                [document_id],
            )?;
            Ok(())
        }
    }
}

/// The INSERT ... ON CONFLICT upsert of one URI mapping, shared by the standalone
/// recorder and the atomic document replace. Runs inside the caller's transaction.
fn record_in_tx(
    tx: &Transaction<'_>,
    canonical_uri: &str,
    document_id: &str,
    content_hash: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO file_locations (uri, document_id, content_hash, indexed_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (uri) DO UPDATE SET
             document_id  = excluded.document_id,
             content_hash = excluded.content_hash,
             indexed_at   = excluded.indexed_at",
        rusqlite::params![canonical_uri, document_id, content_hash, now_ms()],
    )?;
    Ok(())
}
