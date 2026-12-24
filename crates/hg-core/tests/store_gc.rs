//! IDX-15 acceptance: the TTL sweeper removes only expired chunks, the orphan-source
//! cross-check deletes exactly the sources whose chunks are all expired and
//! keeps sources that still have a live chunk, FTS stays consistent across sweep and
//! vacuum, and the size breakdown adds up. Deterministic and offline: rows carry
//! explicit `expires_at` values in the past/future instead of waiting on the clock
//! (`chunks.expires_at` is unix SECONDS).

use hiddengems_core::contract::{
    Chunk, ChunkKind, SearchQuery, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID, VectorStore,
};
use hiddengems_core::store::{DocState, GcReport, Store};

const MODEL: &str = "local/gc-test@2";
/// Deep past in unix seconds: expired at any realistic `now`.
const PAST: i64 = 1_000;
/// Far future in unix seconds (year 2286): live at any realistic `now`.
const FUTURE: i64 = 9_999_999_999;

fn source(id: &str, content: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: content.into(),
        source_link: format!("/docs/{id}.txt"),
        source_type: SourceType::Text,
        timestamp: 1_797_773_774_000,
        document_name: Some(format!("{id}.txt")),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(), // the default partition
        embedding_model_id: MODEL.into(),
    }
}

fn chunk(document_id: &str, ordinal: u32, text: &str, expires_at: Option<i64>) -> Chunk {
    Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: document_id.into(),
        ordinal,
        text: text.into(),
        embedding: vec![0.6, 0.8], // unit length; one space for the whole test store
        kind: ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at,
        embedding_model_id: MODEL.into(),
    }
}

fn seed(store: &Store, id: &str, content: &str, chunks: &[Chunk]) {
    store.insert_source(&source(id, content), "hash").unwrap();
    store.insert_chunks(chunks).unwrap();
}

#[test]
fn sweep_removes_only_expired_chunks_and_keeps_live_and_future_ones() {
    let store = Store::open_in_memory().unwrap();
    seed(
        &store,
        "mixed",
        "mixed ttl document",
        &[
            chunk("mixed", 0, "expired text", Some(PAST)),
            chunk("mixed", 1, "live text", None),
            chunk("mixed", 2, "future text", Some(FUTURE)),
        ],
    );
    seed(
        &store,
        "future_only",
        "future only document",
        &[chunk("future_only", 0, "future text", Some(FUTURE))],
    );

    let report = store.gc().unwrap();
    assert_eq!(
        report,
        GcReport {
            chunks_deleted: 1,
            sources_deleted: 0,
            bytes_reclaimed: "expired text".len() as u64 + 8 + 2, // text + 2-d embedding + {}
        }
    );
    assert_eq!(store.chunk_count(None).unwrap(), 3);
    let remaining: Vec<u32> = store
        .chunks_of("mixed")
        .unwrap()
        .into_iter()
        .map(|chunk| chunk.ordinal)
        .collect();
    assert_eq!(remaining, vec![1, 2]);
    assert!(store.source("future_only").unwrap().is_some());
}

#[test]
fn cross_check_deletes_only_sources_whose_chunks_are_all_expired() {
    let store = Store::open_in_memory().unwrap();
    // Fully expired -> the source goes with its chunks.
    seed(
        &store,
        "dead",
        "dead document",
        &[
            chunk("dead", 0, "stale one", Some(PAST)),
            chunk("dead", 1, "stale two", Some(PAST)),
        ],
    );
    // Mixed -> only the expired chunk goes; the source stays (THE acceptance bound).
    seed(
        &store,
        "alive",
        "alive document",
        &[
            chunk("alive", 0, "stale", Some(PAST)),
            chunk("alive", 1, "keeper", None),
        ],
    );
    // Zero chunks (never indexed / skip-marker state) -> the TTL sweeper leaves it.
    store
        .insert_source(&source("empty", "empty document"), "hash")
        .unwrap();
    // NULL TTL = never expires.
    seed(
        &store,
        "eternal",
        "eternal document",
        &[chunk("eternal", 0, "keeper", None)],
    );
    // Keyed rows of a swept source must cascade with it.
    store
        .upsert_doc_state(&DocState {
            document_id: "dead".into(),
            rag_engine: "default".into(),
            content_hash: "h".into(),
            embedding_model_id: MODEL.into(),
            format_version: 1,
            max_tokens_per_chunk: 480,
            chunk_overlap: 5,
            chunker: None,
        })
        .unwrap();
    store
        .record_file_location("file:///dead", "dead", "h")
        .unwrap();

    let report = store.gc().unwrap();
    assert_eq!(report.sources_deleted, 1);
    assert_eq!(report.chunks_deleted, 3); // two from "dead", one from "alive"
    assert!(store.source("dead").unwrap().is_none());
    assert!(store.doc_state("dead", "default").unwrap().is_none());
    assert!(store.file_location("file:///dead").unwrap().is_none());
    assert!(store.source("alive").unwrap().is_some());
    assert_eq!(store.chunks_of("alive").unwrap().len(), 1);
    assert!(store.chunks_of("alive").unwrap()[0].expires_at.is_none());
    assert!(store.source("empty").unwrap().is_some());
    assert!(store.source("eternal").unwrap().is_some());
}

#[test]
fn fts_and_vector_search_stay_correct_across_sweep_and_vacuum() {
    let store = Store::open_in_memory().unwrap();
    seed(
        &store,
        "gone",
        "alpha bravo unique",
        &[chunk("gone", 0, "stale", Some(PAST))],
    );
    seed(
        &store,
        "kept",
        "charlie delta keeper",
        &[chunk("kept", 0, "keeper", None)],
    );
    assert_eq!(store.fts_search("alpha", 10).unwrap(), vec!["gone"]);

    store.gc().unwrap();
    assert!(store.fts_search("alpha", 10).unwrap().is_empty());
    assert_eq!(store.fts_search("charlie", 10).unwrap(), vec!["kept"]);

    // `Store::vacuum` (what `hgem gc` runs) rebuilds the FTS index after VACUUM; the
    // rebuilt index must still see exactly the live sources.
    store.vacuum().unwrap();
    assert!(store.fts_search("alpha", 10).unwrap().is_empty());
    assert_eq!(store.fts_search("charlie", 10).unwrap(), vec!["kept"]);

    // The live chunk rows survive vacuum intact and searchable in the vector space.
    let hits = store
        .search(&SearchQuery {
            embedding: vec![0.6, 0.8],
            top_k: 5,
            min_similarity: 0.0,
            allowed_document_ids: None,
            metadata_filter: None,
            as_of: None,
            embedding_model_id: None,
        })
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chunk.document_id, "kept");
}

#[test]
fn dry_run_reports_the_sweep_without_deleting_anything() {
    let store = Store::open_in_memory().unwrap();
    seed(
        &store,
        "dead",
        "dead document",
        &[
            chunk("dead", 0, "stale one", Some(PAST)),
            chunk("dead", 1, "stale two", Some(PAST)),
        ],
    );
    seed(
        &store,
        "alive",
        "alive document",
        &[
            chunk("alive", 0, "stale", Some(PAST)),
            chunk("alive", 1, "keeper", None),
        ],
    );

    let projected = store.gc_dry_run().unwrap();
    assert_eq!(projected.chunks_deleted, 3);
    assert_eq!(projected.sources_deleted, 1);
    // Nothing changed.
    assert_eq!(store.chunk_count(None).unwrap(), 4);
    assert!(store.source("dead").unwrap().is_some());

    let report = store.gc().unwrap();
    assert_eq!(report.chunks_deleted, projected.chunks_deleted);
    assert_eq!(report.sources_deleted, projected.sources_deleted);
    assert_eq!(store.chunk_count(None).unwrap(), 1);
    assert!(store.source("dead").unwrap().is_none());
}

#[test]
fn gc_on_an_empty_or_clean_index_reports_zeroes() {
    let store = Store::open_in_memory().unwrap();
    let report = store.gc().unwrap();
    assert_eq!(report, GcReport::default());
    seed(
        &store,
        "live",
        "live document",
        &[chunk("live", 0, "t", None)],
    );
    assert_eq!(store.gc().unwrap(), GcReport::default());
}

#[test]
fn size_breakdown_adds_up_and_vacuum_returns_the_free_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path().join("index.db")).unwrap();
    let empty = store.db_size().unwrap();
    assert!(empty.page_size >= 512);
    assert!(empty.total_bytes > 0);
    assert_eq!(empty.sources_bytes, 0);
    assert_eq!(empty.chunks_embedding_bytes, 0);

    // Exact payload math: sources count content + image bytes, chunks count their
    // blobs, and everything fits inside the database image.
    let mut record = source("big", &"x".repeat(20));
    record.image = Some(vec![0u8; 65_536]);
    store.insert_source(&record, "hash").unwrap();
    let mut chunk = chunk("big", 0, &"y".repeat(10), None);
    chunk.metadata = serde_json::json!({ "a": 1 });
    store.insert_chunks(&[chunk]).unwrap();

    let sized = store.db_size().unwrap();
    assert_eq!(sized.sources_bytes, 20 + 65_536);
    assert_eq!(sized.chunks_embedding_bytes, 8); // 2-d LE f32
    // text + the metadata JSON as `serde_json` prints it
    assert_eq!(sized.chunks_text_bytes, 10 + "{\"a\":1}".len() as u64);
    assert!(sized.fts_bytes > 0, "content makes the fts index grow");
    assert!(
        sized.total_bytes
            >= sized.sources_bytes
                + sized.chunks_embedding_bytes
                + sized.chunks_text_bytes
                + sized.fts_bytes,
        "payloads must fit in the database image"
    );

    // Deleting the big blob frees pages (the freelist grows), and VACUUM returns them.
    store.delete_source("big").unwrap();
    let after_delete = store.db_size().unwrap();
    assert!(after_delete.freelist_pages > 0);
    store.vacuum().unwrap();
    let after_vacuum = store.db_size().unwrap();
    assert_eq!(after_vacuum.freelist_pages, 0);
    assert_eq!(after_vacuum.sources_bytes, 0);
    assert!(after_vacuum.total_bytes < after_delete.total_bytes);
}

#[test]
fn size_accounting_counts_utf8_bytes_not_characters() {
    // Review finding 11: LENGTH() on TEXT counts characters and stops at embedded
    // NULs. Multibyte content (3 chars, 7 UTF-8 bytes) and NUL-carrying text must be
    // accounted byte-exactly in both `bytes_reclaimed` and the `DbSize` fields.
    let store = Store::open_in_memory().unwrap();
    // 'é' (2 bytes) + '日' (3 bytes) + 'a' -> 6 bytes for 3 chars.
    let multibyte = "é日a";
    assert_eq!(multibyte.len(), 6);
    // 5 chars, 8 bytes ('é', NUL, '日', NUL, 'x').
    let nul_text = "é\u{0}日\u{0}x";
    assert_eq!(nul_text.len(), 8);

    seed(
        &store,
        "expired",
        &multibyte.repeat(2),
        &[chunk("expired", 0, nul_text, Some(PAST))],
    );

    let report = store.gc().unwrap();
    let metadata_bytes = serde_json::json!({}).to_string().len() as u64;
    assert_eq!(
        report.bytes_reclaimed,
        2 * multibyte.len() as u64      // source content, swept with the orphan
            + nul_text.len() as u64     // chunk text (characters would say 5)
            + 8                         // the 2-d embedding blob
            + metadata_bytes,
        "{report:?}"
    );

    // The live-store breakdown sums the same byte lengths.
    seed(
        &store,
        "live",
        &multibyte.repeat(3),
        &[chunk("live", 0, nul_text, None)],
    );
    let sized = store.db_size().unwrap();
    assert_eq!(sized.sources_bytes, (3 * multibyte.len()) as u64);
    assert_eq!(
        sized.chunks_text_bytes,
        nul_text.len() as u64 + metadata_bytes
    );
}
