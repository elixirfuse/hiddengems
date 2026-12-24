//! The `VectorStore` trait implementation (IDX-6): `upsert_chunks` / `delete_document` /
//! brute-force `search` over the SQLite chunks table.
//!
//! Every candidate row is scored (SIMD dot
//! over LE f32 blobs, [`crate::retrieval::dot_product`]); TTL and metadata predicates
//! are pushed into the SQL so uninteresting rows are never decoded, and the similarity
//! threshold, document allow-list and `top_k` cut in Rust-side. A row whose blob
//! dimensions disagree with the query — or a query naming a different
//! `embedding_model_id` than the stored rows (P2 contract refinement) — refuses the
//! whole search (invariant 1, `DimMismatch`): mixing embedding spaces must be loud,
//! never a silent bad ranking.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use rusqlite::Connection;
use sha2::{Digest, Sha256};

use crate::contract::{Chunk, ChunkId, ScoredChunk, SearchQuery, SourceRecord, VectorStore};
use crate::error::{Error, Result, StoreError};

use super::chunks;

/// The `got_model` label when the query itself is the dimension offender.
const QUERY_ACTOR: &str = "query embedding";

impl VectorStore for super::Store {
    fn upsert_chunks(&mut self, doc: &SourceRecord, chunk_rows: &[Chunk]) -> Result<()> {
        // Source upsert + chunk delete + chunk insert under ONE transaction
        // (invariant 7): a failed batch must not leave a document half-indexed.
        //
        // The trait carries no content hash, so one is derived over the canonical
        // content bytes; the pipeline (IDX-7) passes the file's own hash explicitly via
        // `Store::replace_document`, which also records `doc_state`.
        let content_hash = hex_digest(doc.content.as_bytes());
        super::sources::check_document_args(&doc.document_id, chunk_rows, None)?;
        let conn = self.conn();
        let tx = super::write_tx(&conn)?;
        super::sources::upsert_source(&tx, doc, &content_hash)?;
        chunks::delete_for_document(&tx, &doc.document_id)?;
        super::sources::check_embedding_space(&tx, chunk_rows)?;
        chunks::insert_in_tx(&tx, chunk_rows)?;
        // The state describes the chunks just replaced; kept, it would make the pipeline
        // skip a document whose chunks it did not write.
        tx.execute(
            "DELETE FROM doc_state WHERE document_id = ?1",
            [&doc.document_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn delete_document(&mut self, document_id: &str) -> Result<()> {
        // The foreign-key cascade removes the chunk rows; the FTS trigger keeps the
        // inverted index in step (IDX-1).
        self.delete_source(document_id)?;
        Ok(())
    }

    fn search(&self, q: &SearchQuery) -> Result<Vec<ScoredChunk>> {
        Ok(scan(&self.conn(), q, q.top_k as usize, 0.0, &HashMap::new())?.0)
    }
}

/// Maximum `allowed_document_ids` entries pushed into a SQL `IN (...)` clause (below
/// SQLite's default 999 variable limit, leaving room for TTL and metadata bindings).
const SQL_IN_LIMIT: usize = 500;

/// The candidate query: TTL (`as_of`), metadata `json_extract` pairs, and short document
/// allow-lists filter in SQL.
fn candidate_sql(
    metadata_filter: Option<&[(String, String)]>,
    allowed_in_sql: usize,
) -> (String, usize) {
    let mut sql = String::from(
        "SELECT chunk_id, ordinal, text, embedding, kind, metadata, expires_at, \
         embedding_model_id, document_id FROM chunks WHERE ",
    );
    let mut params = 0usize;
    // A set `as_of` shows the index as it stood at that unix-seconds instant: rows whose
    // TTL had already passed are invisible to it.
    sql.push_str("(?1 IS NULL OR expires_at IS NULL OR expires_at > ?1)");
    params += 1;
    if allowed_in_sql > 0 {
        sql.push_str(" AND document_id IN (");
        for i in 0..allowed_in_sql {
            if i > 0 {
                sql.push_str(", ");
            }
            params += 1;
            sql.push_str(&format!("?{params}"));
        }
        sql.push(')');
    }
    if let Some(pairs) = metadata_filter {
        for _ in pairs {
            params += 3;
            // Match either the JSON-typed value (`"1"` -> 1, `"true"` -> true) or the raw
            // string value (`{"code": "123"}`), so numeric/bool and string metadata are
            // both filterable.
            sql.push_str(&format!(
                " AND (json_extract(metadata, ?{a}) = json_extract(?{b}, '$') \
                 OR json_extract(metadata, ?{a}) = ?{c})",
                a = params - 2,
                b = params - 1,
                c = params
            ));
        }
    }
    (sql, params)
}

/// Filter values arrive as plain strings; interpret them as JSON when they parse (`"1"`
/// matches the JSON number 1, `"abc"` matches the string `"abc"`), so numeric and text
/// metadata both filter correctly against `json()`.
fn json_value_literal(value: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(value) {
        Ok(parsed) => parsed.to_string(),
        Err(_) => serde_json::Value::String(value.to_owned()).to_string(),
    }
}

/// Wrapper ordering the *worst* candidate as greatest so `BinaryHeap::peek` returns
/// the entry to evict first (lowest rank, or highest `chunk_id` on a tie). The rank is the
/// score with the bonus for pictures.
struct WorstFirst(f32, ScoredChunk);

impl PartialEq for WorstFirst {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for WorstFirst {}

impl PartialOrd for WorstFirst {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for WorstFirst {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .0
            .total_cmp(&self.0)
            .then_with(|| self.1.chunk.chunk_id.cmp(&other.1.chunk.chunk_id))
    }
}

/// Scores every passage that the filters of `q` let through. Returns the best `k` of them,
/// and all that are in `wanted`, in no order. `picture_bonus` counts for the order alone, not
/// for the score or `min_similarity`.
pub(super) fn scan(
    conn: &Connection,
    q: &SearchQuery,
    k: usize,
    picture_bonus: f32,
    wanted: &HashMap<ChunkId, f64>,
) -> Result<(Vec<ScoredChunk>, Vec<ScoredChunk>)> {
    // A 0-d or non-finite query scores NaN / 0 against everything: refuse it up front.
    super::validate_embedding(&q.embedding)?;
    let allowed_ids = q.allowed_document_ids.as_deref();
    if allowed_ids.is_some_and(|ids| ids.is_empty()) {
        return Ok((Vec::new(), Vec::new()));
    }
    let allowed_in_sql = allowed_ids
        .filter(|ids| ids.len() <= SQL_IN_LIMIT)
        .map_or(0, |ids| ids.len());
    let (sql, param_count) = candidate_sql(q.metadata_filter.as_deref(), allowed_in_sql);
    let mut statement = conn.prepare(&sql)?;

    let mut bindings: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::with_capacity(param_count);
    bindings.push(Box::new(q.as_of));
    if allowed_in_sql > 0
        && let Some(ids) = allowed_ids
    {
        for id in ids {
            bindings.push(Box::new(id.clone()));
        }
    }
    if let Some(pairs) = &q.metadata_filter {
        for (path, value) in pairs {
            bindings.push(Box::new(path.clone()));
            bindings.push(Box::new(json_value_literal(value)));
            bindings.push(Box::new(value.clone()));
        }
    }
    let bind_refs: Vec<&dyn rusqlite::types::ToSql> = bindings.iter().map(|b| b.as_ref()).collect();

    let allowed_set: Option<HashSet<&str>> = allowed_ids
        .filter(|ids| ids.len() > SQL_IN_LIMIT)
        .map(|ids| ids.iter().map(String::as_str).collect());

    let mut also = Vec::new();
    let mut heap: BinaryHeap<WorstFirst> = BinaryHeap::with_capacity(k.min(1024));
    let mut seen_model: Option<String> = None;
    let mut rows = statement.query(rusqlite::params_from_iter(bind_refs))?;
    while let Some(row) = rows.next()? {
        let model_id = row.get_ref(7)?.as_str().map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
        })?;
        let raw_blob = row.get_ref(3)?.as_blob().map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Blob, Box::new(e))
        })?;
        if raw_blob.is_empty() || !raw_blob.len().is_multiple_of(4) {
            return Err(StoreError::Corrupt(format!(
                "embedding blob of {} bytes is not a non-empty multiple of 4",
                raw_blob.len()
            ))
            .into());
        }
        let dims = raw_blob.len() / 4;
        if dims != q.embedding.len() {
            return Err(Error::DimMismatch {
                expected_model: model_id.to_owned(),
                expected: dims as u32,
                got_model: QUERY_ACTOR.to_owned(),
                got: q.embedding.len() as u32,
            });
        }
        // Invariant 1 at query time (roadmap P2 contract refinement): a query that names
        // a different embedding space than the stored rows refuses before scoring, so a
        // cross-model comparison can never produce silent garbage rankings.
        if let Some(named) = &q.embedding_model_id
            && model_id != named.as_str()
        {
            return Err(Error::DimMismatch {
                expected_model: model_id.to_owned(),
                expected: dims as u32,
                got_model: named.clone(),
                got: dims as u32,
            });
        }
        match &seen_model {
            Some(first) if first.as_str() != model_id => {
                return Err(Error::DimMismatch {
                    expected_model: first.clone(),
                    expected: dims as u32,
                    got_model: model_id.to_owned(),
                    got: dims as u32,
                });
            }
            None => seen_model = Some(model_id.to_owned()),
            _ => {}
        }
        let document_id = row.get_ref(8)?.as_str().map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
        })?;
        if let Some(allowed) = &allowed_set
            && !allowed.contains(document_id)
        {
            continue;
        }
        let score = crate::retrieval::dot_product_le_bytes(raw_blob, &q.embedding);
        // A non-finite score (a NaN / Inf component planted behind the store's back)
        // would slip past `<` (NaN compares false) and poison the ranking: skip it.
        if !score.is_finite() || score < q.min_similarity || k == 0 {
            continue;
        }
        let chunk_id = u64::try_from(row.get::<_, i64>(0)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?;
        let kind = row.get_ref(4)?.as_str().unwrap_or_default();
        let rank = if chunks::is_picture(kind) {
            score + picture_bonus
        } else {
            score
        };
        let among_best = heap.len() < k
            || heap.peek().is_some_and(|worst| {
                rank.total_cmp(&worst.0)
                    .then_with(|| worst.1.chunk.chunk_id.cmp(&chunk_id))
                    == Ordering::Greater
            });
        let is_wanted = wanted.contains_key(&chunk_id);
        if !among_best && !is_wanted {
            continue;
        }
        let chunk = chunks::ChunkRow::from_row(row)?.into_chunk(document_id)?;
        if is_wanted {
            let chunk = chunk.clone();
            also.push(ScoredChunk { chunk, score });
        }
        if !among_best {
            continue;
        }
        heap.push(WorstFirst(rank, ScoredChunk { chunk, score }));
        if heap.len() > k {
            heap.pop();
        }
    }

    // Best first; ties break by chunk_id so the order is deterministic. `total_cmp` is a
    // total order, so the sort can never see an inconsistent comparator.
    let best = heap.into_sorted_vec();
    Ok((best.into_iter().map(|entry| entry.1).collect(), also))
}

/// sha256 of `bytes`, hex-encoded (the `content_hash` format of `documents`).
fn hex_digest(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
