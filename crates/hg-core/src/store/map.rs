//! The map of documents (feature `docmap`): what `map_points`, `map_topics` and `map_links`
//! hold, and the reader that hands the builder one document after the other.
//!
//! A map is always replaced as a whole and in one transaction, because a new document can
//! move every other one. The tables do not say which model the vectors came from; the `kv`
//! entry [`KV_MAP_MODEL`] does. Passages of two models are refused before anything is written.
//!
//! The code that works a map out is in `crate::map`.

use crate::error::{Error, Result};
use crate::store::blob::{decode_f32_le, encode_f32_le, validate_embedding};

use super::{Store, kv};

/// Names the model (`<provider>/<model>@<dims>`) whose vectors the stored map was made from.
pub const KV_MAP_MODEL: &str = "map/embedding_model_id";

/// A document with the passages that have not expired.
#[derive(Clone, Debug, PartialEq)]
pub struct MapDocument {
    pub document_id: String,
    pub document_name: Option<String>,
    /// The embedding space every chunk of this document carries (invariant 1).
    pub embedding_model_id: String,
    /// Chunk texts in ordinal order (cluster labels are built from these terms).
    pub chunk_texts: Vec<String>,
    /// Chunk embeddings in ordinal order (the doc embedding is their mean).
    pub chunk_embeddings: Vec<Vec<f32>>,
}

/// Where a document is on the map.
#[derive(Clone, Debug, PartialEq)]
pub struct MapPointRow {
    pub document_id: String,
    /// The mean of its passages, at length 1.
    pub vector: Vec<f32>,
    pub at: [f64; 3],
    /// [`MapTopicRow::id`].
    pub topic_id: u32,
}

/// Documents about the same thing.
#[derive(Clone, Debug, PartialEq)]
pub struct MapTopicRow {
    pub id: u32,
    pub name: String,
    /// The middle of its documents.
    pub at: [f64; 3],
    /// How many documents it has.
    pub size: u32,
}

/// Two documents that are alike, `a` before `b` in the order of their ids.
#[derive(Clone, Debug, PartialEq)]
pub struct MapLinkRow {
    pub a: String,
    pub b: String,
    pub cosine: f64,
}

impl Store {
    /// Every document that owns at least one LIVE chunk (TTL view: `expires_at` is
    /// NULL or in the future at `now`, unix seconds), in `document_id` order with its
    /// chunks in ordinal order. Documents whose chunks all expired (or that never had
    /// any) are invisible to the map, mirroring the retrieval view.
    pub fn map_documents(&self, now: i64) -> Result<Vec<MapDocument>> {
        let mut documents = Vec::new();
        self.for_each_map_document(now, |document| documents.push(document))?;
        Ok(documents)
    }

    /// What [`Store::map_documents`] gives, one document at a time: all passages of a large
    /// library together take gigabytes. After an error, what `visit` got before it is void.
    /// `visit` must not use the store, which is locked meanwhile.
    pub(crate) fn for_each_map_document(
        &self,
        now: i64,
        mut visit: impl FnMut(MapDocument),
    ) -> Result<()> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT s.document_id, s.name, c.text, c.embedding, c.embedding_model_id
             FROM documents s JOIN chunks c ON c.document_id = s.document_id
             WHERE (c.expires_at IS NULL OR c.expires_at > ?1)
             ORDER BY s.document_id, c.ordinal",
        )?;
        let rows = stmt.query_map([now], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Vec<u8>>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;

        let mut current: Option<MapDocument> = None;
        let mut model: Option<(String, u32)> = None;
        for row in rows {
            let (document_id, document_name, text, blob, chunk_model) = row?;
            let embedding = decode_f32_le(&blob)?;
            let dims = embedding.len() as u32;
            match &model {
                Some((first, first_dims))
                    if first.as_str() != chunk_model || *first_dims != dims =>
                {
                    // Invariant 1: a mixed-model chunk set must never be projected
                    // into one map; the offender is named loudly.
                    return Err(Error::DimMismatch {
                        expected_model: first.clone(),
                        expected: *first_dims,
                        got_model: chunk_model,
                        got: dims,
                    });
                }
                Some(_) => {}
                None => model = Some((chunk_model, dims)),
            }
            match &mut current {
                Some(last) if last.document_id == document_id => {
                    last.chunk_texts.push(text);
                    last.chunk_embeddings.push(embedding);
                }
                _ => {
                    let next = MapDocument {
                        document_id,
                        document_name,
                        embedding_model_id: model.clone().expect("set on the first row").0,
                        chunk_texts: vec![text],
                        chunk_embeddings: vec![embedding],
                    };
                    if let Some(complete) = current.replace(next) {
                        visit(complete);
                    }
                }
            }
        }
        if let Some(complete) = current {
            visit(complete);
        }
        Ok(())
    }

    /// The model of the stored map, see [`KV_MAP_MODEL`].
    pub fn recorded_map_model(&self) -> Result<Option<String>> {
        let conn = self.conn();
        let value = kv::get(&conn, KV_MAP_MODEL)?;
        Ok(value.and_then(|value| value.as_str().map(str::to_owned)))
    }

    /// Puts a new map in the place of the old one.
    pub fn replace_map(
        &self,
        embedding_model_id: &str,
        topics: &[MapTopicRow],
        points: &[MapPointRow],
        links: &[MapLinkRow],
    ) -> Result<()> {
        for point in points {
            validate_embedding(&point.vector)?;
        }
        let conn = self.conn();
        let tx = super::write_tx(&conn)?;
        clear(&tx)?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO map_topics (id, name, x, y, z, size) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for topic in topics {
                let [x, y, z] = topic.at;
                insert.execute(rusqlite::params![topic.id, topic.name, x, y, z, topic.size])?;
            }
            let mut insert = tx.prepare(
                "INSERT INTO map_points (document_id, vector, x, y, z, topic_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for point in points {
                let [x, y, z] = point.at;
                let vector = encode_f32_le(&point.vector);
                insert.execute(rusqlite::params![
                    point.document_id,
                    vector,
                    x,
                    y,
                    z,
                    point.topic_id
                ])?;
            }
            let mut insert =
                tx.prepare("INSERT INTO map_links (a, b, cosine) VALUES (?1, ?2, ?3)")?;
            for link in links {
                insert.execute(rusqlite::params![link.a, link.b, link.cosine])?;
            }
        }
        kv::set_in_tx(&tx, KV_MAP_MODEL, &serde_json::json!(embedding_model_id))?;
        tx.commit()?;
        Ok(())
    }

    /// Every point, in the order of the document ids.
    pub fn map_points(&self) -> Result<Vec<MapPointRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT document_id, vector, x, y, z, topic_id FROM map_points ORDER BY document_id",
        )?;
        let mut rows = stmt.query([])?;
        let mut points = Vec::new();
        while let Some(row) = rows.next()? {
            points.push(MapPointRow {
                document_id: row.get(0)?,
                vector: decode_f32_le(&row.get::<_, Vec<u8>>(1)?)?,
                at: [row.get(2)?, row.get(3)?, row.get(4)?],
                topic_id: row.get(5)?,
            });
        }
        Ok(points)
    }

    /// Every topic, in the order of the ids.
    pub fn map_topics(&self) -> Result<Vec<MapTopicRow>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT id, name, x, y, z, size FROM map_topics ORDER BY id")?;
        let rows = stmt.query_map([], |row| {
            Ok(MapTopicRow {
                id: row.get(0)?,
                name: row.get(1)?,
                at: [row.get(2)?, row.get(3)?, row.get(4)?],
                size: row.get(5)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Every link, in the order of the document ids.
    pub fn map_links(&self) -> Result<Vec<MapLinkRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT a, b, cosine FROM map_links ORDER BY a, b")?;
        let rows = stmt.query_map([], |row| {
            Ok(MapLinkRow {
                a: row.get(0)?,
                b: row.get(1)?,
                cosine: row.get(2)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }
}

/// Forgets the map. New vectors make the old one wrong.
pub(super) fn clear(conn: &rusqlite::Connection) -> Result<()> {
    conn.execute_batch("DELETE FROM map_links; DELETE FROM map_points; DELETE FROM map_topics;")?;
    Ok(())
}

#[cfg(test)]
mod tests;
