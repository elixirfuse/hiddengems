//! Moving an index to another search model. The passages stay; only their vectors change.
//!
//! The new vectors are made first and swapped in together, so the index answers with the old
//! model until then, and never holds two (invariant 1).

use std::collections::HashSet;

use super::blob::encode_f32_le;
use super::map::KV_MAP_MODEL;
use super::{Store, write_tx};
use crate::contract::ChunkId;
use crate::error::{Result, StoreError};

/// A stored passage that needs a new vector.
#[derive(Clone, Debug, PartialEq)]
pub struct Passage {
    pub chunk_id: ChunkId,
    pub text: String,
}

impl Store {
    /// Every passage, unless all of them already have vectors from `model_id`.
    pub fn passages_to_reembed(&self, model_id: &str) -> Result<Vec<Passage>> {
        let conn = self.conn();
        let stale: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM chunks WHERE embedding_model_id <> ?1)",
            [model_id],
            |row| row.get(0),
        )?;
        if !stale {
            return Ok(Vec::new());
        }
        let sound: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM chunks WHERE kind = 'audio')",
            [],
            |row| row.get(0),
        )?;
        if sound {
            // Their vectors come from the sound, not from the stored text.
            return Err(StoreError::InvalidWrite(
                "this index has audio vectors, which cannot be made again from text".into(),
            )
            .into());
        }
        let mut statement = conn.prepare("SELECT chunk_id, text FROM chunks ORDER BY chunk_id")?;
        let rows = statement.query_map([], |row| {
            Ok(Passage {
                chunk_id: row.get::<_, i64>(0)? as ChunkId,
                text: row.get(1)?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
    }

    /// Gives every passage its new vector, in one transaction. `passages` must be all of
    /// them, as [`Self::passages_to_reembed`] returned them: fails, and changes nothing, if
    /// the index has changed since.
    ///
    /// A picture gets the vector of its text, which names the file, because the new model may
    /// not see pictures. Its file counts as changed from then on, so the next ingest reads it
    /// again with whatever the new model can do.
    pub fn replace_vectors(
        &self,
        model_id: &str,
        passages: &[Passage],
        vectors: &[Vec<f32>],
    ) -> Result<()> {
        let invalid = |message: &str| StoreError::InvalidWrite(message.into());
        if model_id.trim().is_empty() {
            return Err(invalid("embedding_model_id must not be empty").into());
        }
        let dims = vectors.first().map_or(0, Vec::len);
        if passages.len() != vectors.len() || vectors.iter().any(|vector| vector.len() != dims) {
            return Err(invalid("each passage needs one vector, all of one length").into());
        }
        let mut seen = HashSet::with_capacity(passages.len());
        if passages
            .iter()
            .any(|passage| !seen.insert(passage.chunk_id))
        {
            return Err(invalid("passages contain duplicate chunk_id values").into());
        }
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        let total: i64 = tx.query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))?;
        if total == 0 && passages.is_empty() {
            return Ok(());
        }
        for forget in [
            "DELETE FROM file_stamps WHERE uri IN (
                 SELECT uri FROM file_locations WHERE document_id IN (
                     SELECT document_id FROM chunks WHERE kind LIKE 'image:%'))",
            "UPDATE file_locations SET content_hash = '' WHERE document_id IN (
                 SELECT document_id FROM chunks WHERE kind LIKE 'image:%')",
            "UPDATE doc_state SET content_hash = '' WHERE document_id IN (
                 SELECT document_id FROM chunks WHERE kind LIKE 'image:%')",
        ] {
            tx.execute(forget, [])?;
        }
        let mut changed = 0;
        {
            let mut update = tx.prepare(
                "UPDATE chunks SET embedding = ?1, embedding_model_id = ?2, kind = 'text',
                     metadata = json_replace(metadata, '$.vision_embedded', json('false'))
                 WHERE chunk_id = ?3 AND text = ?4 AND kind <> 'audio'",
            )?;
            for (passage, vector) in passages.iter().zip(vectors) {
                super::validate_embedding(vector)?;
                changed += update.execute(rusqlite::params![
                    encode_f32_le(vector),
                    model_id,
                    passage.chunk_id as i64,
                    passage.text,
                ])?;
            }
        }
        if changed != passages.len() || changed as i64 != total {
            return Err(invalid(
                "documents were added or removed in the meantime; nothing was changed, try again",
            )
            .into());
        }
        let remaining_old: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM chunks WHERE embedding_model_id <> ?1)",
            [model_id],
            |row| row.get(0),
        )?;
        if remaining_old {
            return Err(invalid(
                "some passages still belong to another embedding model; nothing was changed",
            )
            .into());
        }
        // Or the next ingest would take every file for stale and embed it again.
        tx.execute("UPDATE doc_state SET embedding_model_id = ?1", [model_id])?;
        tx.execute("UPDATE documents SET embedding_model_id = ?1", [model_id])?;
        super::map::clear(&tx)?;
        tx.execute("DELETE FROM kv WHERE key = ?1", [KV_MAP_MODEL])?;
        tx.commit()?;
        Ok(())
    }
}
