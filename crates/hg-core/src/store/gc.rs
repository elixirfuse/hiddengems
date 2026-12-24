//! Space management (IDX-15): the TTL sweeper with its check for documents without live
//! passages, and the database-size breakdown `hgem stats` prints.
//!
//! Sweep transaction shape: one `BEGIN IMMEDIATE` transaction does every step, so a
//! concurrent writer either fully precedes or fully follows a sweep and the report
//! describes exactly the rows that were deleted together. The cross-check runs before
//! any delete: a source is swept only when it still owns at least one expired chunk
//! AND none of its chunks are live — the acceptance bound "cross-check prevents
//! deleting sources still live". Sources with zero chunks (never indexed, or the
//! pipeline's skip-marker state) never match the selection, so the TTL sweeper does
//! not touch them; deleting them would cascade their `file_locations` row away and
//! force a re-ingest.
//!
//! Deleting a document row does the rest of the work: the foreign keys cascade to everything
//! that belongs to it, and the `documents_fts_delete` trigger keeps the external-content FTS
//! index in sync. The remaining expired chunks of still-live documents are deleted
//! directly; `fts` indexes `documents`, not chunks, so they need no FTS maintenance.
//!
//! Timestamps: `chunks.expires_at` is unix SECONDS (everything else in the store is ms
//! epoch). "Expired" is `expires_at < now`; a chunk whose TTL ends exactly at `now` is
//! still live for this sweep and vanishes on the next one — the same boundary the
//! vector search's `expires_at > as_of` TTL view draws.

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;

use super::{Store, write_tx};
use crate::error::{Result, StoreError};

/// The predicate for TTL-expired rows; `?1` is now in unix seconds.
const EXPIRED: &str = "expires_at IS NOT NULL AND expires_at < ?1";

/// Sources whose chunks are all expired: every expired chunk of the document equals
/// the document's total chunk count. Sources with zero chunks never match.
const ORPHAN_SOURCES: &str = "SELECT c.document_id FROM chunks AS c
     WHERE expires_at IS NOT NULL AND expires_at < ?1
     GROUP BY c.document_id
     HAVING count(*) = (SELECT count(*) FROM chunks AS t WHERE t.document_id = c.document_id)";

/// What one sweep removed (or, for [`Store::gc_dry_run`], would remove).
/// `not in spec 20` (IDX-15 addition).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Chunk rows deleted: every chunk with an expired TTL — those cascaded away with
    /// swept sources and those deleted out of sources that keep at least one live chunk.
    pub chunks_deleted: u64,
    /// Source rows deleted: sources whose chunks were ALL expired.
    pub sources_deleted: u64,
    /// Estimated payload bytes reclaimed: expired chunks' text + embedding + metadata,
    /// plus swept documents' text + pictures. (`doc_state` / `file_locations` crumbs
    /// are not counted; page-level savings land with `VACUUM`, which `hgem gc` runs.)
    pub bytes_reclaimed: u64,
}

/// The database size breakdown `hgem stats` prints.
/// `not in spec 20` (IDX-15 addition).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DbSize {
    /// SQLite page size in bytes.
    pub page_size: u64,
    /// Pages in the main database image (`PRAGMA page_count`; WAL frames excluded).
    pub page_count: u64,
    /// Unused pages awaiting reuse (`PRAGMA freelist_count`); a sweep leaves them
    /// behind and `VACUUM` returns them.
    pub freelist_pages: u64,
    /// `page_count * page_size`: the main database image's size. (The `index size`
    /// line of `hgem stats` is the on-disk file size, which can differ while WAL frames
    /// are still in the `-wal` file.)
    pub total_bytes: u64,
    /// `freelist_pages * page_size`.
    pub free_bytes: u64,
    /// `documents` payload: extracted text (stored once, invariant 10) + original image
    /// / PDF-page bytes.
    pub sources_bytes: u64,
    /// `chunks` embedding blobs (raw little-endian f32, 4 bytes per dimension).
    pub chunks_embedding_bytes: u64,
    /// `chunks` self-describing payload: chunk text + metadata JSON.
    pub chunks_text_bytes: u64,
    /// FTS5 inverted index: its shadow tables' payload bytes (see
    /// [`fts_payload_bytes`]).
    pub fts_bytes: u64,
}

impl Store {
    /// Runs one TTL sweep (IDX-15): deletes every chunk with `expires_at < now` (unix
    /// seconds), then applies the orphan-source cross-check — a source whose chunks are
    /// all expired is deleted too, a source with at least one live chunk stays.
    pub fn gc(&self) -> Result<GcReport> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        let report = sweep(&tx)?;
        tx.commit()?;
        Ok(report)
    }

    /// [`Store::gc`] without deleting: the same selection is measured on the same
    /// `BEGIN IMMEDIATE` snapshot and the transaction is dropped uncommitted, so the
    /// report is exactly what a real sweep would remove right now.
    pub fn gc_dry_run(&self) -> Result<GcReport> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        sweep(&tx) // dropped without commit: rolls back
    }

    /// Measures the database size breakdown (IDX-15). Per-table numbers are
    /// payload-BYTE sums: text columns are measured through `LENGTH(CAST(x AS BLOB))`
    /// because `LENGTH()` on TEXT counts characters (and stops at an embedded NUL),
    /// which under-counts multibyte content — the review finding recorded 60 counted
    /// characters against 63 real bytes. Per-row and per-page overhead is only visible
    /// in `total_bytes`.
    pub fn db_size(&self) -> Result<DbSize> {
        let conn = self.conn();
        let page_size = pragma_u64(&conn, "page_size")?;
        let page_count = pragma_u64(&conn, "page_count")?;
        let freelist_pages = pragma_u64(&conn, "freelist_count")?;
        let sources_bytes = scalar_u64(
            &conn,
            "SELECT ifnull(sum(length(CAST(text AS BLOB)) + ifnull(length(picture), 0)), 0)
             FROM documents",
            [],
        )?;
        let chunks_embedding_bytes = scalar_u64(
            &conn,
            "SELECT ifnull(sum(length(embedding)), 0) FROM chunks",
            [],
        )?;
        let chunks_text_bytes = scalar_u64(
            &conn,
            "SELECT ifnull(sum(length(CAST(text AS BLOB)) + length(CAST(metadata AS BLOB))), 0)
             FROM chunks",
            [],
        )?;
        let fts_bytes = fts_payload_bytes(&conn)?;
        Ok(DbSize {
            page_size,
            page_count,
            freelist_pages,
            total_bytes: page_count.saturating_mul(page_size),
            free_bytes: freelist_pages.saturating_mul(page_size),
            sources_bytes,
            chunks_embedding_bytes,
            chunks_text_bytes,
            fts_bytes,
        })
    }
}

/// One sweep, in whatever transaction the caller started (real or dry-run). Sizes are
/// byte sums: `LENGTH()` on TEXT counts characters (and stops at an embedded NUL), so
/// every text column is measured through `LENGTH(CAST(x AS BLOB))` (review finding 11).
fn sweep(conn: &Connection) -> Result<GcReport> {
    let now = now_unix_seconds();
    let chunks_deleted = scalar_u64(
        conn,
        &format!("SELECT count(*) FROM chunks WHERE {EXPIRED}"),
        [now],
    )?;
    let chunk_bytes = scalar_u64(
        conn,
        &format!(
            "SELECT ifnull(sum(length(CAST(text AS BLOB)) + length(embedding)
                 + length(CAST(metadata AS BLOB))), 0)
             FROM chunks WHERE {EXPIRED}"
        ),
        [now],
    )?;
    let source_bytes = scalar_u64(
        conn,
        &format!(
            "SELECT ifnull(sum(length(CAST(text AS BLOB)) + ifnull(length(picture), 0)), 0)
             FROM documents WHERE document_id IN ({ORPHAN_SOURCES})"
        ),
        [now],
    )?;
    let mut sources_deleted = 0u64;
    // Delete the orphan sources first: the FK cascade takes all of their (expired)
    // chunks and keyed rows with them, and the FTS trigger fires per source. The
    // direct chunk delete afterwards only reaches the expired chunks of live sources.
    sources_deleted += conn.execute(
        &format!("DELETE FROM documents WHERE document_id IN ({ORPHAN_SOURCES})"),
        [now],
    )? as u64;
    conn.execute(&format!("DELETE FROM chunks WHERE {EXPIRED}"), [now])?;
    Ok(GcReport {
        chunks_deleted,
        sources_deleted,
        bytes_reclaimed: chunk_bytes.saturating_add(source_bytes),
    })
}

/// Sums the payload bytes of every FTS5 shadow table. `fts` is an external-content
/// table (invariant 10): FTS5 keeps only the inverted index, in its shadow tables
/// (`fts_data`, `fts_idx`, `fts_config` — no `%_content` / `%_docsize`). The tables
/// are enumerated from `pragma_table_list` so a second FTS table is covered too; each
/// column contributes its byte length, which estimates the index size rather than
/// attributing exact pages.
fn fts_payload_bytes(conn: &Connection) -> Result<u64> {
    let names: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT name FROM pragma_table_list
             WHERE schema = 'main' AND type = 'shadow' ORDER BY name",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut total = 0u64;
    for name in names {
        let Some(quoted) = quote_ident(&name) else {
            continue;
        };
        let columns: Vec<String> = {
            let mut stmt = conn.prepare(&format!("PRAGMA table_info({quoted})"))?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let terms = columns
            .iter()
            .filter_map(|column| quote_ident(column))
            .map(|column| format!("coalesce(length(CAST({column} AS BLOB)), 0)"))
            .collect::<Vec<_>>();
        if terms.is_empty() {
            continue;
        }
        let sql = format!("SELECT ifnull(sum({}), 0) FROM {quoted}", terms.join(" + "));
        total = total.saturating_add(scalar_u64(conn, &sql, [])?);
    }
    Ok(total)
}

/// Double-quoted SQLite identifier, or `None` for a name outside the ASCII identifier
/// set: schema-object names come from `sqlite_master`, so anything quote-capable is
/// skipped instead of ever reaching the SQL text.
fn quote_ident(name: &str) -> Option<String> {
    (!name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
    .then(|| format!("\"{name}\""))
}

fn scalar_u64(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<u64> {
    let value: i64 = conn.query_row(sql, params, |row| row.get(0))?;
    u64::try_from(value)
        .map_err(|e| StoreError::Corrupt(format!("gc size query returned {value}: {e}")).into())
}

fn pragma_u64(conn: &Connection, name: &str) -> Result<u64> {
    let value: i64 = conn.pragma_query_value(None, name, |row| row.get(0))?;
    u64::try_from(value)
        .map_err(|e| StoreError::Corrupt(format!("pragma {name} is {value}: {e}")).into())
}

/// Unix seconds now — the unit `chunks.expires_at` is kept in (ms epoch everywhere
/// else); 0 if the clock is before the epoch.
pub fn now_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}
