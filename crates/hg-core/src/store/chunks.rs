//! Chunk rows: insert, read back and delete, with the column codecs in between.

use rusqlite::Connection;

use crate::contract::{Chunk, ChunkId, ChunkKind};
use crate::error::{Result, StoreError};
use crate::store::blob::{decode_f32_le, encode_f32_le, validate_embedding};

/// `chunks.kind` as text: `text`, `image:<vision_tokens>` or `audio`.
fn encode_kind(kind: ChunkKind) -> String {
    match kind {
        ChunkKind::Text => "text".to_owned(),
        ChunkKind::Image { vision_tokens } => format!("image:{vision_tokens}"),
        ChunkKind::Audio => "audio".to_owned(),
    }
}

/// Whether the vector of a row with this `kind` was made by looking at a picture.
pub(super) fn is_picture(kind: &str) -> bool {
    kind.starts_with("image:")
}

fn decode_kind(text: &str) -> Result<ChunkKind> {
    match text {
        "text" => Ok(ChunkKind::Text),
        "audio" => Ok(ChunkKind::Audio),
        other => other
            .strip_prefix("image:")
            .and_then(|tokens| tokens.parse().ok())
            .map(|vision_tokens| ChunkKind::Image { vision_tokens })
            .ok_or_else(|| StoreError::Corrupt(format!("unknown chunk kind `{other}`")).into()),
    }
}

/// A chunk row as SQLite returns it, before the blobs and JSON are decoded.
pub(super) struct ChunkRow {
    chunk_id: ChunkId,
    ordinal: i64,
    text: String,
    embedding: Vec<u8>,
    kind: String,
    metadata: String,
    expires_at: Option<i64>,
    embedding_model_id: String,
}

/// SQLite integers are `i64`; a chunk id is a rowid, which is always positive.
fn read_chunk_id(value: i64) -> rusqlite::Result<ChunkId> {
    u64::try_from(value).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Integer, Box::new(e))
    })
}

impl ChunkRow {
    pub(super) fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            chunk_id: read_chunk_id(row.get(0)?)?,
            ordinal: row.get(1)?,
            text: row.get(2)?,
            embedding: row.get(3)?,
            kind: row.get(4)?,
            metadata: row.get(5)?,
            expires_at: row.get(6)?,
            embedding_model_id: row.get(7)?,
        })
    }

    pub(super) fn into_chunk(self, document_id: &str) -> Result<Chunk> {
        let ordinal = u32::try_from(self.ordinal)
            .map_err(|e| StoreError::Corrupt(format!("chunks.ordinal is {}: {e}", self.ordinal)))?;
        Ok(Chunk {
            chunk_id: self.chunk_id,
            document_id: document_id.to_owned(),
            ordinal,
            text: self.text,
            embedding: decode_f32_le(&self.embedding)?,
            kind: decode_kind(&self.kind)?,
            metadata: super::parse_json(&self.metadata, "chunks.metadata")?,
            expires_at: self.expires_at,
            embedding_model_id: self.embedding_model_id,
        })
    }
}

pub(super) fn insert(conn: &Connection, chunks: &[Chunk]) -> Result<Vec<ChunkId>> {
    // One statement per chunk; the IMMEDIATE transaction keeps a failed batch from
    // leaving partial rows behind and waits out concurrent writers (busy_timeout).
    let tx = super::write_tx(conn)?;
    super::sources::check_embedding_space(&tx, chunks)?;
    let ids = insert_in_tx(&tx, chunks)?;
    tx.commit()?;
    Ok(ids)
}

pub(super) fn insert_in_tx(conn: &Connection, chunks: &[Chunk]) -> Result<Vec<ChunkId>> {
    let mut stmt = conn.prepare(
        "INSERT INTO chunks (document_id, ordinal, text, embedding, kind, metadata,
                             expires_at, embedding_model_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         RETURNING chunk_id",
    )?;
    let mut ids = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        // Never persist a 0-d or non-finite vector, whichever path writes it.
        validate_embedding(&chunk.embedding)?;
        let id = stmt.query_row(
            rusqlite::params![
                chunk.document_id,
                chunk.ordinal,
                chunk.text,
                encode_f32_le(&chunk.embedding),
                encode_kind(chunk.kind),
                chunk.metadata.to_string(),
                chunk.expires_at,
                chunk.embedding_model_id,
            ],
            |row| read_chunk_id(row.get(0)?),
        )?;
        ids.push(id);
    }
    Ok(ids)
}

pub(super) fn list_for_document(conn: &Connection, document_id: &str) -> Result<Vec<Chunk>> {
    let mut stmt = conn.prepare(
        "SELECT chunk_id, ordinal, text, embedding, kind, metadata, expires_at,
                embedding_model_id
         FROM chunks WHERE document_id = ?1 ORDER BY ordinal",
    )?;
    let rows = stmt.query_map([document_id], ChunkRow::from_row)?;
    rows.map(|row| row?.into_chunk(document_id)).collect()
}

pub(super) fn count(conn: &Connection, document_id: Option<&str>) -> Result<u64> {
    let count: i64 = match document_id {
        Some(document_id) => conn.query_row(
            "SELECT count(*) FROM chunks WHERE document_id = ?1",
            [document_id],
            |row| row.get(0),
        )?,
        None => conn.query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))?,
    };
    u64::try_from(count)
        .map_err(|e| StoreError::Corrupt(format!("chunks count {count}: {e}")).into())
}

pub(super) fn delete_for_document(conn: &Connection, document_id: &str) -> Result<usize> {
    let removed = conn.execute("DELETE FROM chunks WHERE document_id = ?1", [document_id])?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_kind_round_trips_through_its_text_form() {
        for kind in [
            ChunkKind::Text,
            ChunkKind::Audio,
            ChunkKind::Image { vision_tokens: 256 },
        ] {
            assert_eq!(decode_kind(&encode_kind(kind)).unwrap(), kind);
        }
        assert_eq!(
            encode_kind(ChunkKind::Image { vision_tokens: 256 }),
            "image:256"
        );
        assert!(matches!(
            decode_kind("image:many"),
            Err(crate::error::Error::Store(StoreError::Corrupt(_)))
        ));
        assert!(decode_kind("video").is_err());
    }
}
