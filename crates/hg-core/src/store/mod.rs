//! The SQLite store: schema, migrations and the row-level building blocks the indexing
//! pipeline composes. Schema lives in the `migrations/` directory of this crate.
//!
//! Every write transaction is `BEGIN IMMEDIATE` ([`write_tx`]): under WAL a deferred
//! transaction that reads first and then writes cannot wait out a concurrent writer
//! and fails with `SQLITE_BUSY` at once, while an immediate one takes the write lock
//! up front and honours `busy_timeout`.

mod audio;
mod blob;
mod chunks;
mod clock;
mod erase;
mod everything;
mod folders;
mod fts;
mod gc;
mod kv;
mod listing;
mod map;
mod migrations;
mod notes;
mod open;
mod reembed;
mod sources;
mod speakers;
mod translations;
mod uri;
mod vector;
mod words;

pub use audio::{
    CHANNEL_MICROPHONE, CHANNEL_REMOTE, EventRow, SegmentRow, TranscriptRow, TranscriptUpdate,
};
pub use blob::{decode_f32_le, encode_f32_le, validate_embedding};
pub use everything::EverythingHit;
pub use folders::{FileStamp, IgnoreKind, StampOutcome, Watching};
pub use fts::{MAX_FTS_TERMS, match_expression as fts_match_expression};
pub use gc::{DbSize, GcReport, now_unix_seconds};
pub use listing::{SourceHead, SourceSummary};
pub use map::{KV_MAP_MODEL, MapDocument, MapLinkRow, MapPointRow, MapTopicRow};
pub use notes::{AnswerRow, NOTE_STYLES, NoteRow};
pub use open::retry_busy;
pub use reembed::Passage;
pub use speakers::{EventSpeaker, Forgotten, FoundSpeakers};
pub use speakers::{SPEAKER_EMBEDDING_DIMS, SpeakerProfile};
pub use translations::Translation;

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::contract::{Chunk, ChunkId, DEFAULT_USER_ID, SourceRecord};
use crate::error::{Result, StoreError};

/// How long a connection waits on another connection's lock before `SQLITE_BUSY`.
pub const BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);

/// A document as stored: the [`SourceRecord`] plus the bookkeeping columns that do not
/// belong to the contract type.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceRow {
    pub record: SourceRecord,
    /// sha256 of the canonical bytes at index time.
    pub content_hash: String,
    /// ms epoch.
    pub indexed_at: i64,
}

/// One row of `doc_state`: what a rag engine last recorded for a document.
#[derive(Clone, Debug, PartialEq)]
pub struct DocState {
    pub document_id: String,
    pub rag_engine: String,
    pub content_hash: String,
    pub embedding_model_id: String,
    pub format_version: i64,
    /// Chunk params used, so re-chunking is deterministic (invariant 6).
    pub max_tokens_per_chunk: u32,
    pub chunk_overlap: u32,
    /// What the limit counted ([`crate::contract::Chunker::unit`]); `None` is unknown.
    pub chunker: Option<String>,
}

/// An open index database.
///
/// The connection sits behind a mutex so `Store` is `Send + Sync` (the `VectorStore`
/// trait requires it, and the pipeline shares one store across tasks). SQLite serializes
/// its own writes, so the lock costs nothing but a short critical section.
pub struct Store {
    conn: Mutex<Connection>,
}

/// Starts a `BEGIN IMMEDIATE` transaction on a shared connection.
pub(super) fn write_tx(conn: &Connection) -> Result<Transaction<'_>> {
    Ok(Transaction::new_unchecked(
        conn,
        TransactionBehavior::Immediate,
    )?)
}

impl Store {
    /// Opens the index at `path`, creating the file and its parent directory if needed
    /// (owner-only on Unix), then applies the PRAGMAs and any pending migration. The
    /// initial setup serializes per database path and retries transient `SQLITE_BUSY`
    /// on a bounded deadline (`store::open`), so simultaneous first opens succeed.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let conn = open::open_file(path)?;
        // Tighten `-wal` / `-shm` created while switching to WAL mode and migrating.
        open::tighten_db_files(path)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// An index that lives only for the lifetime of the returned `Store`.
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        open::initialize(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// The connection behind the store's lock. A panic in another thread poisons the
    /// mutex but leaves SQLite consistent (each write runs in its own transaction), so
    /// the guard is recovered instead of propagated.
    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    // -- schema ---------------------------------------------------------------

    /// Applied schema version as refinery records it (0 when no migration ran).
    pub fn schema_version(&self) -> Result<i64> {
        let conn = self.conn();
        let version: i64 = conn.query_row(
            "SELECT ifnull(max(version), 0) FROM refinery_schema_history",
            [],
            |row| row.get(0),
        )?;
        Ok(version)
    }

    /// Names of schema objects of one kind (`"table"`, `"index"` or `"trigger"`), sorted.
    /// SQLite's own objects and refinery's bookkeeping are left out.
    pub fn object_names(&self, kind: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT name FROM sqlite_master
             WHERE type = ?1 AND name NOT LIKE 'sqlite_%' AND name NOT LIKE 'refinery_%'
             ORDER BY name",
        )?;
        let rows = stmt.query_map([kind], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// `(type, name, sql)` for every user-defined schema object (excluding SQLite,
    /// refinery bookkeeping, and FTS5 shadow tables), sorted by `(type, name)`.
    pub fn schema_ddl(&self) -> Result<Vec<(String, String, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT type, name, sql FROM sqlite_master
             WHERE sql IS NOT NULL
               AND name NOT GLOB 'sqlite_*'
               AND tbl_name <> 'refinery_schema_history'
               AND tbl_name NOT IN (
                   SELECT name FROM pragma_table_list WHERE schema = 'main' AND type = 'shadow'
               )
             ORDER BY type, name",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// The current values of the PRAGMAs the store depends on.
    pub fn pragmas(&self) -> Result<Pragmas> {
        let conn = self.conn();
        let read = |name: &str| -> Result<i64> {
            Ok(conn.pragma_query_value(None, name, |row| row.get::<_, i64>(0))?)
        };
        let journal_mode: String =
            conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        Ok(Pragmas {
            journal_mode,
            synchronous: read("synchronous")?,
            foreign_keys: read("foreign_keys")?,
            busy_timeout: read("busy_timeout")?,
        })
    }

    /// Atomically replaces a document's source row, chunks, and `doc_state` inside a
    /// single transaction (invariant 7: delete-then-insert). If any step fails, all
    /// changes roll back and the previous indexed state stays intact.
    ///
    /// Every chunk and `state` must belong to `record.document_id`, and the chunks must
    /// share the index's embedding space (invariant 1).
    pub fn replace_document(
        &self,
        record: &SourceRecord,
        content_hash: &str,
        chunks: &[Chunk],
        state: &DocState,
    ) -> Result<Vec<ChunkId>> {
        self.replace_document_with_uri(record, content_hash, chunks, state, None)
    }

    /// [`Store::replace_document`] plus the `file_locations` row, committed in the
    /// SAME transaction (concurrency follow-up; not in spec 20): `Some((canonical_uri,
    /// uri_content_hash))` records (or updates) the URI -> document row beside the
    /// document it names, so a concurrent ingest can never observe URI hash A resolved
    /// to version B's source and chunks. The URI hash is the ingest dedup payload,
    /// which is distinct from the pipeline's `content_hash`. An error rolls both back.
    /// `None` forgets the document's file: the text no longer comes from it.
    pub fn replace_document_with_uri(
        &self,
        record: &SourceRecord,
        content_hash: &str,
        chunks: &[Chunk],
        state: &DocState,
        file_location: Option<(&str, &str)>,
    ) -> Result<Vec<ChunkId>> {
        sources::check_document_args(&record.document_id, chunks, Some(state))?;
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        sources::upsert_source(&tx, record, content_hash)?;
        chunks::delete_for_document(&tx, &record.document_id)?;
        sources::check_embedding_space(&tx, chunks)?;
        let ids = chunks::insert_in_tx(&tx, chunks)?;
        sources::upsert_doc_state(&tx, state)?;
        uri::replace_in_tx(&tx, &record.document_id, file_location)?;
        tx.commit()?;
        Ok(ids)
    }

    // -- sources --------------------------------------------------------------

    /// Inserts a document, or replaces its row when the `document_id` already exists. An
    /// empty `user_id` means the default partition. Sets `indexed_at` to now.
    pub fn insert_source(&self, record: &SourceRecord, content_hash: &str) -> Result<()> {
        sources::upsert_source(&self.conn(), record, content_hash)
    }

    pub fn source(&self, document_id: &str) -> Result<Option<SourceRow>> {
        sources::read_source(&self.conn(), document_id)
    }

    /// Deletes a document and everything keyed to it: chunks and `doc_state` rows go via
    /// foreign-key cascade, its full-text entry via trigger. Returns whether a row was
    /// removed.
    pub fn delete_source(&self, document_id: &str) -> Result<bool> {
        let removed = self.conn().execute(
            "DELETE FROM documents WHERE document_id = ?1",
            [document_id],
        )?;
        Ok(removed > 0)
    }

    // -- chunks ---------------------------------------------------------------

    /// Inserts chunks in one transaction and returns their assigned ids, in input order.
    /// The chunks must share the index's embedding space (invariant 1).
    pub fn insert_chunks(&self, chunk_rows: &[Chunk]) -> Result<Vec<ChunkId>> {
        chunks::insert(&self.conn(), chunk_rows)
    }

    /// The chunks of a document in ordinal order, decoded.
    pub fn chunks_of(&self, document_id: &str) -> Result<Vec<Chunk>> {
        chunks::list_for_document(&self.conn(), document_id)
    }

    /// Number of chunk rows, for one document or for the whole index.
    pub fn chunk_count(&self, document_id: Option<&str>) -> Result<u64> {
        chunks::count(&self.conn(), document_id)
    }

    /// Deletes a document's chunks. Returns how many rows were removed.
    pub fn delete_chunks(&self, document_id: &str) -> Result<usize> {
        chunks::delete_for_document(&self.conn(), document_id)
    }

    // -- kv -------------------------------------------------------------------

    pub fn kv_get(&self, key: &str) -> Result<Option<serde_json::Value>> {
        kv::get(&self.conn(), key)
    }

    /// Sets a key, replacing any previous value. Values must be JSON (the column checks).
    pub fn kv_set(&self, key: &str, value: &serde_json::Value) -> Result<()> {
        kv::set(&self.conn(), key, value)
    }

    /// Read-modify-write of one `kv` value inside a single `BEGIN IMMEDIATE`
    /// transaction, creating the key (as `{}`) when absent (review finding 9: a
    /// counter update split across `kv_get` + `kv_set` lost increments when another
    /// connection to the same database wrote between the two steps — the write lock is
    /// now taken before the read, so concurrent increments serialize).
    pub fn update_kv(&self, key: &str, update: impl FnOnce(&mut serde_json::Value)) -> Result<()> {
        kv::update(&self.conn(), key, update)
    }

    // -- doc_state ------------------------------------------------------------

    pub fn doc_state(&self, document_id: &str, rag_engine: &str) -> Result<Option<DocState>> {
        self.conn()
            .query_row(
                "SELECT content_hash, embedding_model_id, format_version,
                        max_tokens_per_chunk, chunk_overlap, chunker
                 FROM doc_state WHERE document_id = ?1 AND rag_engine = ?2",
                [document_id, rag_engine],
                |row| {
                    Ok(DocState {
                        document_id: document_id.to_owned(),
                        rag_engine: rag_engine.to_owned(),
                        content_hash: row.get(0)?,
                        embedding_model_id: row.get(1)?,
                        format_version: row.get(2)?,
                        max_tokens_per_chunk: row.get(3)?,
                        chunk_overlap: row.get(4)?,
                        chunker: row.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    /// Records what a rag engine last indexed for a document.
    pub fn upsert_doc_state(&self, state: &DocState) -> Result<()> {
        sources::upsert_doc_state(&self.conn(), state)
    }

    // -- full-text search -----------------------------------------------------

    /// Documents of the default `user_id` partition whose content contains every word
    /// of `query`, best match first. `query` is plain text, never FTS5 syntax; text with
    /// no searchable word yields no hits.
    pub fn fts_search(&self, query: &str, limit: u32) -> Result<Vec<String>> {
        self.fts_search_for_user(DEFAULT_USER_ID, query, limit)
    }

    /// [`Store::fts_search`] within one `user_id` partition (empty = default).
    pub fn fts_search_for_user(
        &self,
        user_id: &str,
        query: &str,
        limit: u32,
    ) -> Result<Vec<String>> {
        fts::search(&self.conn(), user_id, query, limit)
    }

    /// Rebuilds the full-text index from `documents`.
    pub fn rebuild_fts(&self) -> Result<()> {
        fts::rebuild(&self.conn())
    }

    /// `VACUUM`, and then new full-text indexes: it may renumber the rows of `documents`, and
    /// `fts` goes by those numbers. Never vacuum the library in another way.
    pub fn vacuum(&self) -> Result<()> {
        let conn = self.conn();
        conn.execute_batch("VACUUM")?;
        fts::rebuild(&conn)?;
        everything::rebuild(&conn)
    }
}

/// PRAGMA values as the store sets them; see [`Store::pragmas`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pragmas {
    pub journal_mode: String,
    pub synchronous: i64,
    pub foreign_keys: i64,
    pub busy_timeout: i64,
}

fn parse_json(text: &str, column: &str) -> Result<serde_json::Value> {
    serde_json::from_str(text)
        .map_err(|e| StoreError::Corrupt(format!("{column} is not valid JSON: {e}")).into())
}

/// Milliseconds since the Unix epoch; 0 if the clock is before the epoch.
pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}
