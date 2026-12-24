//! `documents` and `doc_state` rows, plus the write-time checks every chunk write runs:
//! argument consistency and invariant 1 (one embedding space per index).

use rusqlite::{Connection, OptionalExtension};

use super::{DocState, SourceRow};
use crate::contract::{Chunk, DEFAULT_USER_ID, SourceRecord, SourceType};
use crate::error::{Error, Result, StoreError};

pub(super) fn read_source(conn: &Connection, document_id: &str) -> Result<Option<SourceRow>> {
    conn.query_row(
        "SELECT document_id, text, location, kind, dated_at,
                name, picture, mime_type, owner, embedding_model_id,
                content_hash, indexed_at
         FROM documents WHERE document_id = ?1",
        [document_id],
        |row| {
            let source_type = row.get::<_, i64>(3)?;
            let source_type = u8::try_from(source_type).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Integer,
                    Box::new(e),
                )
            })?;
            Ok(SourceRow {
                record: SourceRecord {
                    document_id: row.get(0)?,
                    content: row.get(1)?,
                    source_link: row.get(2)?,
                    source_type: SourceType::from_u8(source_type),
                    timestamp: row.get(4)?,
                    document_name: row.get(5)?,
                    image: row.get(6)?,
                    mime_type: row.get(7)?,
                    user_id: row.get(8)?,
                    embedding_model_id: row.get(9)?,
                },
                content_hash: row.get(10)?,
                indexed_at: row.get(11)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

pub(super) fn upsert_source(
    conn: &Connection,
    record: &SourceRecord,
    content_hash: &str,
) -> Result<()> {
    let user_id = if record.user_id.is_empty() {
        DEFAULT_USER_ID
    } else {
        record.user_id.as_str()
    };
    // A picture or PDF is only needed while it is indexed, and ingest reads it from disk again.
    // Keeping a copy would double the space of every folder of them.
    let image = record
        .image
        .as_ref()
        .filter(|_| !matches!(record.source_type, SourceType::Image | SourceType::Pdf));
    conn.execute(
        "INSERT INTO documents (document_id, text, location, kind, dated_at,
                              name, picture, mime_type, owner, content_hash,
                              embedding_model_id, indexed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT (document_id) DO UPDATE SET
             text            = excluded.text,
             location        = excluded.location,
             kind        = excluded.kind,
             dated_at          = excluded.dated_at,
             name      = excluded.name,
             picture              = excluded.picture,
             mime_type          = excluded.mime_type,
             owner            = excluded.owner,
             content_hash       = excluded.content_hash,
             embedding_model_id = excluded.embedding_model_id,
             indexed_at         = excluded.indexed_at",
        rusqlite::params![
            record.document_id,
            record.content,
            record.source_link,
            record.source_type.to_u8(),
            record.timestamp,
            record.document_name,
            image,
            record.mime_type,
            user_id,
            content_hash,
            record.embedding_model_id,
            super::now_ms(),
        ],
    )?;
    Ok(())
}

pub(super) fn upsert_doc_state(conn: &Connection, state: &DocState) -> Result<()> {
    conn.execute(
        "INSERT INTO doc_state (document_id, rag_engine, content_hash, embedding_model_id,
                                format_version, max_tokens_per_chunk, chunk_overlap, chunker)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (document_id, rag_engine) DO UPDATE SET
             content_hash       = excluded.content_hash,
             embedding_model_id = excluded.embedding_model_id,
             format_version     = excluded.format_version,
             max_tokens_per_chunk = excluded.max_tokens_per_chunk,
             chunk_overlap      = excluded.chunk_overlap,
             chunker            = excluded.chunker",
        rusqlite::params![
            state.document_id,
            state.rag_engine,
            state.content_hash,
            state.embedding_model_id,
            state.format_version,
            state.max_tokens_per_chunk,
            state.chunk_overlap,
            state.chunker,
        ],
    )?;
    Ok(())
}

fn invalid(message: String) -> Error {
    StoreError::InvalidWrite(message).into()
}

/// Every chunk (and the `doc_state` row, when given) must belong to `document_id`, and
/// the state must name the chunks' embedding model.
pub(super) fn check_document_args(
    document_id: &str,
    chunks: &[Chunk],
    state: Option<&DocState>,
) -> Result<()> {
    if let Some(chunk) = chunks.iter().find(|c| c.document_id != document_id) {
        return Err(invalid(format!(
            "chunk {} belongs to `{}`, not to `{document_id}`",
            chunk.ordinal, chunk.document_id
        )));
    }
    if let Some(state) = state {
        if state.document_id != document_id {
            return Err(invalid(format!(
                "doc_state belongs to `{}`, not to `{document_id}`",
                state.document_id
            )));
        }
        if let Some(chunk) = chunks.first()
            && chunk.embedding_model_id != state.embedding_model_id
        {
            return Err(invalid(format!(
                "doc_state records `{}` but the chunks were embedded with `{}`",
                state.embedding_model_id, chunk.embedding_model_id
            )));
        }
    }
    Ok(())
}

/// Invariant 1 at write time: the new chunks are finite, non-empty, agree with each
/// other on model id and dimensions, and agree with the rows already stored. Run it
/// inside the write transaction, after any delete of the rows being replaced.
pub(super) fn check_embedding_space(conn: &Connection, chunks: &[Chunk]) -> Result<()> {
    let Some(first) = chunks.first() else {
        return Ok(());
    };
    let dims = first.embedding.len();
    for chunk in chunks {
        super::validate_embedding(&chunk.embedding)?;
        if chunk.embedding_model_id != first.embedding_model_id || chunk.embedding.len() != dims {
            return Err(Error::DimMismatch {
                expected_model: first.embedding_model_id.clone(),
                expected: dims as u32,
                got_model: chunk.embedding_model_id.clone(),
                got: chunk.embedding.len() as u32,
            });
        }
    }
    // Rows already in the index share one space (this check keeps it so), so any one
    // of them speaks for all.
    let stored: Option<(String, i64)> = conn
        .query_row(
            "SELECT embedding_model_id, length(embedding) FROM chunks LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((model, bytes)) = stored {
        let stored_dims = (bytes / 4) as usize;
        if model != first.embedding_model_id || stored_dims != dims {
            return Err(Error::DimMismatch {
                expected_model: model,
                expected: stored_dims as u32,
                got_model: first.embedding_model_id.clone(),
                got: dims as u32,
            });
        }
    }
    Ok(())
}
