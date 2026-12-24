//! IDX-6 acceptance: `SqliteStore` as a `VectorStore` — upsert/delete/search over the
//! chunks table, and the throughput target (>=500k rows/s/thread at 768-d). The
//! DimMismatch guard tests (invariant 1, also IDX-5's acceptance) moved to `parity.rs`
//! (the IDX-18 suite) since they are the canonical invariant-1 assertions.

use hiddengems_core::Result;
use hiddengems_core::contract::{
    Chunk, ChunkKind, SearchQuery, SourceRecord, SourceType, UNASSIGNED_CHUNK_ID, VectorStore,
};
use hiddengems_core::store::Store;

const MODEL: &str = "local/embeddinggemma-2-onnx@768";
const DIMS: usize = 8; // small dims for correctness tests; the bench uses 768

fn unit(dim: usize, hot: usize) -> Vec<f32> {
    let mut vector = vec![0.0; dim];
    vector[hot] = 1.0;
    vector
}

fn source(id: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: format!("content of {id}"),
        source_link: format!("/docs/{id}.txt"),
        source_type: SourceType::File,
        timestamp: 1_797_773_774_000,
        document_name: Some(id.to_owned()),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: MODEL.into(),
    }
}

fn chunk(document_id: &str, ordinal: u32, embedding: &[f32]) -> Chunk {
    Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: document_id.into(),
        ordinal,
        text: format!("chunk {ordinal} of {document_id}"),
        embedding: embedding.to_vec(),
        kind: ChunkKind::Text,
        metadata: serde_json::json!({ "page": ordinal as u64 + 1 }),
        expires_at: None,
        embedding_model_id: MODEL.into(),
    }
}

fn populated(dims: usize) -> Store {
    let store = Store::open_in_memory().unwrap();
    store.insert_source(&source("doc-a"), "ha").unwrap();
    store.insert_source(&source("doc-b"), "hb").unwrap();
    let vectors = [
        ("doc-a", 0u32, unit(dims, 0)),
        ("doc-a", 1, unit(dims, 1)),
        ("doc-b", 0, unit(dims, 2)),
    ];
    let chunk_rows: Vec<Chunk> = vectors
        .iter()
        .map(|(doc, ordinal, vector)| chunk(doc, *ordinal, vector))
        .collect();
    store.insert_chunks(&chunk_rows).unwrap();
    store
}

#[test]
fn upsert_and_search_rank_by_cosine_with_full_row_payloads() -> Result<()> {
    let store = populated(DIMS);
    // Query in the direction of doc-a's second chunk.
    let query = unit(DIMS, 1);
    let hits = store.search(&SearchQuery::new(query))?;
    assert_eq!(hits.len(), 3, "default top_k=5 >= the 3 rows");
    assert_eq!(hits[0].chunk.document_id, "doc-a");
    assert_eq!(hits[0].chunk.ordinal, 1);
    assert!((hits[0].score - 1.0).abs() < 1e-6);
    // Rows are self-describing: text, metadata and model id ride along (invariant 4).
    assert_eq!(hits[0].chunk.text, "chunk 1 of doc-a");
    assert_eq!(hits[0].chunk.metadata["page"], 2);
    assert_eq!(hits[0].chunk.embedding_model_id, MODEL);
    assert_eq!(hits[0].chunk.kind, ChunkKind::Text);

    // Scores descend.
    assert!(hits[0].score >= hits[1].score && hits[1].score >= hits[2].score);
    // Orthogonal chunks score ~0.
    assert!(hits[2].score.abs() < 1e-6);
    Ok(())
}

#[test]
fn upsert_replaces_the_previous_chunks_atomically() -> Result<()> {
    let mut store = populated(DIMS);
    assert_eq!(store.chunk_count(Some("doc-a"))?, 2);

    // Re-upsert doc-a with a single chunk: the old rows must be gone.
    store.upsert_chunks(&source("doc-a"), &[chunk("doc-a", 0, &unit(DIMS, 3))])?;
    assert_eq!(store.chunk_count(Some("doc-a"))?, 1);
    assert_eq!(store.chunk_count(Some("doc-b"))?, 1, "other docs untouched");

    let hits = store.search(&SearchQuery::new(unit(DIMS, 3)))?;
    assert_eq!(hits[0].chunk.ordinal, 0);
    assert!((hits[0].score - 1.0).abs() < 1e-6);
    // The source row was written with the derived content hash.
    assert_eq!(store.source("doc-a")?.unwrap().content_hash.len(), 64);
    Ok(())
}

#[test]
fn delete_document_removes_the_rows_from_search() -> Result<()> {
    let store = populated(DIMS);
    assert!(store.delete_source("doc-a")?);
    let hits = store.search(&SearchQuery::new(unit(DIMS, 1)))?;
    assert!(
        hits.iter().all(|hit| hit.chunk.document_id != "doc-a"),
        "{:?}",
        hits.iter()
            .map(|hit| hit.chunk.document_id.clone())
            .collect::<Vec<_>>()
    );
    assert!(!store.delete_source("doc-a")?);
    Ok(())
}

#[test]
fn threshold_topk_and_document_filters_cut_the_result_set() -> Result<()> {
    let store = populated(DIMS);

    let query = SearchQuery::new(unit(DIMS, 0));
    // top_k caps the result count.
    let hits = store.search(&SearchQuery {
        top_k: 1,
        ..query.clone()
    })?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chunk.document_id, "doc-a");

    // min_similarity drops the orthogonal and opposing rows.
    let hits = store.search(&SearchQuery {
        min_similarity: 0.5,
        ..query.clone()
    })?;
    assert_eq!(hits.len(), 1);

    // allowed_document_ids scopes the scan.
    let hits = store.search(&SearchQuery {
        allowed_document_ids: Some(vec!["doc-b".into()]),
        ..query
    })?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chunk.document_id, "doc-b");
    Ok(())
}

#[test]
fn metadata_filters_use_json_extract_equality() -> Result<()> {
    let store = populated(DIMS);
    let query = SearchQuery::new(unit(DIMS, 1));
    // Only chunk ordinal 1 has page = 2 (numbers, set up as JSON values).
    let hits = store.search(&SearchQuery {
        metadata_filter: Some(vec![("$.page".into(), "2".into())]),
        ..query.clone()
    })?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chunk.ordinal, 1);

    // A filter matching nothing leaves the result empty.
    let hits = store.search(&SearchQuery {
        metadata_filter: Some(vec![("$.page".into(), "99".into())]),
        ..query
    })?;
    assert!(hits.is_empty());
    Ok(())
}

#[test]
fn the_as_of_view_hides_chunks_that_expired_before_it() -> Result<()> {
    let mut store = populated(DIMS);
    // Give doc-a's chunk 0 a TTL that has passed by `as_of`, and doc-b's a future TTL.
    let doc_a = store.chunks_of("doc-a")?;
    let doc_b = store.chunks_of("doc-b")?;
    let mut doc_a = doc_a;
    doc_a[0].expires_at = Some(1_700_000_000); // past
    let mut doc_b = doc_b;
    doc_b[0].expires_at = Some(1_900_000_000); // future
    VectorStore::upsert_chunks(&mut store, &source("doc-a"), &doc_a)?;
    VectorStore::upsert_chunks(&mut store, &source("doc-b"), &doc_b)?;

    let as_of = 1_800_000_000u64 as i64;
    let query = SearchQuery::new(unit(DIMS, 1));
    let hits = store.search(&SearchQuery {
        as_of: Some(as_of),
        ..query.clone()
    })?;
    // The expired chunk (doc-a ordinal 0) is invisible even at similarity 0; the live
    // rows remain (doc-a 1 at score 1, doc-b 0 orthogonal at ~0).
    assert_eq!(hits.len(), 2);
    assert!(
        hits.iter()
            .all(|hit| !(hit.chunk.document_id == "doc-a" && hit.chunk.ordinal == 0)),
        "expired chunk leaked: {:?}",
        hits.iter()
            .map(|hit| (hit.chunk.document_id.clone(), hit.chunk.ordinal))
            .collect::<Vec<_>>()
    );
    // With the default threshold (0.0, everything) replaced by
    // a selective one, only the live matching chunk survives.
    let hits = store.search(&SearchQuery {
        as_of: Some(as_of),
        min_similarity: 0.5,
        ..query
    })?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chunk.document_id, "doc-a");
    assert_eq!(hits[0].chunk.ordinal, 1);
    Ok(())
}

#[test]
fn search_throughput_meets_the_target() {
    // 10k x 768-d rows, one full scan through store.search (the end-to-end path SQL and
    // all). The target is >= 500k rows/s/thread = 20 ms for this scan; SIMD should
    // clear it with a wide margin even in an unoptimized test build.
    let dims = 768;
    let rows = 10_000;
    let store = Store::open_in_memory().unwrap();
    store.insert_source(&source("bench"), "hash").unwrap();

    let mut chunk_rows = Vec::with_capacity(rows);
    for ordinal in 0..rows {
        let hot = ordinal % dims;
        chunk_rows.push(chunk("bench", ordinal as u32, &unit(dims, hot)));
    }
    store.insert_chunks(&chunk_rows).unwrap();

    let hot = 4242 % dims;
    let query = SearchQuery {
        top_k: 5,
        ..SearchQuery::new(unit(dims, hot))
    };
    // Warm-up pass so page-cache effects do not skew the first measurement.
    let _ = store.search(&query).unwrap();

    let started = std::time::Instant::now();
    let hits = store.search(&query).unwrap();
    let elapsed = started.elapsed();
    assert_eq!(hits.len(), 5);
    assert_eq!(hits[0].chunk.ordinal as usize % dims, hot);
    assert_eq!(hits[0].score, 1.0);

    let rows_per_second = rows as f64 / elapsed.as_secs_f64();
    assert!(
        rows_per_second >= 500_000.0,
        "{rows} rows scanned in {elapsed:?} = {rows_per_second:.0} rows/s (target 500k)"
    );
}

#[test]
fn allowed_document_ids_handles_empty_sql_and_large_allowlists() -> Result<()> {
    let store = Store::open_in_memory()?;
    let total = 520;
    for i in 0..total {
        let id = format!("d{i:03}");
        store.insert_source(&source(&id), &id)?;
        store.insert_chunks(&[chunk(&id, 0, &unit(DIMS, i % DIMS))])?;
    }
    let query = SearchQuery::new(unit(DIMS, 0));

    // Empty allow-list returns nothing without scanning.
    let empty = store.search(&SearchQuery {
        allowed_document_ids: Some(Vec::new()),
        ..query.clone()
    })?;
    assert!(empty.is_empty());

    // Short allow-list (pushed into SQL IN clause).
    let short = store.search(&SearchQuery {
        allowed_document_ids: Some(vec!["d008".into(), "d016".into()]),
        top_k: 5,
        ..query.clone()
    })?;
    let mut ids: Vec<_> = short.iter().map(|h| h.chunk.document_id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["d008", "d016"]);

    // Large allow-list (> 500, falls back to HashSet filter in Rust).
    let many: Vec<String> = (1..=510).map(|i| format!("d{i:03}")).collect();
    let hits = store.search(&SearchQuery {
        allowed_document_ids: Some(many),
        top_k: 10,
        ..query
    })?;
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|h| h.chunk.document_id != "d000"));
    assert!(hits.iter().all(|h| h.chunk.document_id != "d511"));
    Ok(())
}
