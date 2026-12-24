//! The document list a library view shows: metadata only, so listing thousands of
//! documents never reads their text or image bytes.

use rusqlite::OptionalExtension;

use crate::contract::SourceType;
use crate::error::Result;

use super::Store;

/// One indexed document without its content.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceSummary {
    pub document_id: String,
    pub document_name: Option<String>,
    pub source_link: String,
    pub source_type: SourceType,
    pub mime_type: Option<String>,
    /// ms epoch.
    pub indexed_at: i64,
    /// Zero means the document is stored but cannot be found by search (for example a
    /// scanned PDF indexed without OCR).
    pub chunk_count: u64,
}

/// What a document is called, without its content.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceHead {
    pub document_name: Option<String>,
    pub source_type: SourceType,
    /// ms epoch. When a recording began; for a file, only when it was indexed.
    pub timestamp: i64,
}

/// Reads `sources_listing` and never the rows, which hold the text and original bytes. A
/// column added here must be added to that index too.
pub(super) const LIST_SOURCES: &str = "SELECT s.document_id, s.name, s.location, s.kind,
            s.mime_type, s.indexed_at,
            (SELECT count(*) FROM chunks c WHERE c.document_id = s.document_id)
     FROM documents s
     ORDER BY s.indexed_at DESC, s.document_id";

impl Store {
    /// Changes the name of a document and nothing else. Returns whether it had another one.
    pub fn rename_source(&self, document_id: &str, name: &str) -> Result<bool> {
        let changed = self.conn().execute(
            "UPDATE documents SET name = ?2
             WHERE document_id = ?1 AND name IS NOT ?2",
            [document_id, name],
        )?;
        Ok(changed > 0)
    }

    /// The name of a document, see [`Store::source_head`].
    pub fn document_name(&self, document_id: &str) -> Result<Option<String>> {
        Ok(self
            .source_head(document_id)?
            .and_then(|head| head.document_name))
    }

    /// The stored MIME type of a document, without reading its content or image blobs.
    pub fn document_mime(&self, document_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT mime_type FROM documents WHERE document_id = ?1",
                [document_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Whose document it is, see [`SourceRecord::user_id`](crate::SourceRecord::user_id).
    pub fn document_user(&self, document_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT owner FROM documents WHERE document_id = ?1",
                [document_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The ids of every document that belongs to `user_id`.
    pub fn documents_of_user(&self, user_id: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT document_id FROM documents WHERE owner = ?1")?;
        let ids = stmt.query_map([user_id], |row| row.get(0))?;
        ids.collect::<rusqlite::Result<_>>().map_err(Into::into)
    }

    /// The name and time of a document. [`Store::source`] would read its text and original
    /// bytes too.
    pub fn source_head(&self, document_id: &str) -> Result<Option<SourceHead>> {
        let head = self
            .conn()
            .query_row(
                "SELECT name, kind, dated_at FROM documents
                 WHERE document_id = ?1",
                [document_id],
                |row| {
                    Ok(SourceHead {
                        document_name: row.get(0)?,
                        source_type: SourceType::from_u8(row.get::<_, i64>(1)? as u8),
                        timestamp: row.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(head)
    }

    /// Every document, most recently indexed first.
    pub fn list_sources(&self) -> Result<Vec<SourceSummary>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(LIST_SOURCES)?;
        let rows = stmt.query_map([], |row| {
            Ok(SourceSummary {
                document_id: row.get(0)?,
                document_name: row.get(1)?,
                source_link: row.get(2)?,
                source_type: SourceType::from_u8(row.get::<_, i64>(3)? as u8),
                mime_type: row.get(4)?,
                indexed_at: row.get(5)?,
                chunk_count: row.get::<_, i64>(6)? as u64,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }
}
