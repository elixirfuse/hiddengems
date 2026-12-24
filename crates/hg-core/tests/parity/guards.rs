//! Two of the guards of `parity/main.rs`:
//!
//! - **prefixes** (invariant 3): the exact strings the model was trained with exist once,
//!   in `hg_core::prefix`, and this is their only assertion site.
//! - **dimensions** (invariant 1): a
//!   query must match the index BOTH in raw dimensions and in its claimed embedding
//!   space (`embedding_model_id`), or the whole search refuses with `DimMismatch`.

use hiddengems_core::contract::{
    Chunk, ChunkKind, EmbedInput, SearchQuery, SourceRecord, SourceType, TaskHint,
    UNASSIGNED_CHUNK_ID, VectorStore,
};
use hiddengems_core::error::Error;
use hiddengems_core::prefix;
use hiddengems_core::store::Store;

// ---------------------------------------------------------------------------
// (c) prefix fidelity — exact strings per TaskHint; documents carry the
// retrieval-document format, queries the task instruction; multimodal inputs
// (no text) bypass prefixes with an error rather than a silent no-op.
// ---------------------------------------------------------------------------

fn input(hint: TaskHint, is_query: bool, text: &str) -> EmbedInput {
    EmbedInput {
        text: Some(text.to_owned()),
        image: None,
        audio: None,
        hint,
        is_query,
    }
}

#[test]
fn query_hints_map_to_the_models_instructions() {
    assert_eq!(
        prefix::apply_prefix(&input(TaskHint::Query, true, "budget updates")).unwrap(),
        "task: search result | query: budget updates"
    );
    assert_eq!(
        prefix::apply_prefix(&input(
            TaskHint::QuestionAnswering,
            true,
            "who approved it?"
        ))
        .unwrap(),
        "task: question answering | query: who approved it?"
    );
    assert_eq!(
        prefix::apply_prefix(&input(
            TaskHint::FactVerification,
            true,
            "the budget doubled"
        ))
        .unwrap(),
        "task: fact checking | query: the budget doubled"
    );
    assert_eq!(
        prefix::apply_prefix(&input(TaskHint::CodeRetrieval, true, "fn main()")).unwrap(),
        "task: code retrieval | query: fn main()"
    );
}

#[test]
fn documents_get_the_retrieval_document_format() {
    assert_eq!(
        prefix::apply_prefix(&input(TaskHint::Document, false, "body text")).unwrap(),
        "title: none | text: body text"
    );
    assert_eq!(
        prefix::query_prefix(TaskHint::Document),
        prefix::QUERY_SEARCH_RESULT
    );
    assert_eq!(
        prefix::document_prefix(Some("Weekly Report")),
        "title: Weekly Report | text: "
    );
    assert_eq!(
        prefix::document_prefix(Some("  ")),
        prefix::DOCUMENT_NO_TITLE
    );
    assert_eq!(prefix::document_prefix(None), prefix::DOCUMENT_NO_TITLE);
}

#[test]
fn multimodal_inputs_have_no_text_to_prefix() {
    let image = EmbedInput {
        text: None,
        image: Some(vec![0x89, 0x50]),
        audio: None,
        hint: TaskHint::Document,
        is_query: false,
    };
    assert!(prefix::apply_prefix(&image).is_err());
}

// ---------------------------------------------------------------------------
// (e) dim-mismatch guard. The index holds 8-d fixture rows standing in for the
// local 768-d space; both mismatch shapes refuse the whole search, while an
// empty index has nothing to disagree with.
// ---------------------------------------------------------------------------

const MODEL: &str = "local/embeddinggemma-2-onnx@768";
const DIMS: usize = 8;

fn unit(dim: usize, hot: usize) -> Vec<f32> {
    let mut vector = vec![0.0; dim];
    vector[hot] = 1.0;
    vector
}

fn guard_source(id: &str) -> SourceRecord {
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

fn guard_chunk(document_id: &str, ordinal: u32, embedding: &[f32]) -> Chunk {
    Chunk {
        chunk_id: UNASSIGNED_CHUNK_ID,
        document_id: document_id.into(),
        ordinal,
        text: format!("chunk {ordinal} of {document_id}"),
        embedding: embedding.to_vec(),
        kind: ChunkKind::Text,
        metadata: serde_json::json!({}),
        expires_at: None,
        embedding_model_id: MODEL.into(),
    }
}

fn guard_store() -> Store {
    let store = Store::open_in_memory().unwrap();
    store.insert_source(&guard_source("doc-a"), "ha").unwrap();
    let rows = [("doc-a", 0u32, unit(DIMS, 0)), ("doc-a", 1, unit(DIMS, 1))];
    let chunk_rows: Vec<Chunk> = rows
        .iter()
        .map(|(doc, ordinal, vector)| guard_chunk(doc, *ordinal, vector))
        .collect();
    store.insert_chunks(&chunk_rows).unwrap();
    store
}

#[test]
fn a_query_from_another_embedding_space_is_a_dim_mismatch() {
    // A 1536-d query (the way an OpenAI-embedded query would arrive) against an
    // 8-d index refuses the whole search.
    let store = guard_store();
    let err = store
        .search(&SearchQuery::new(vec![0.1; 1536]))
        .unwrap_err();
    assert!(
        matches!(err, Error::DimMismatch { ref expected, got: 1536, .. } if *expected == DIMS as u32),
        "{err:?}"
    );
    assert!(err.to_string().contains("dimension mismatch"), "{err}");
    // The empty index has nothing to disagree with.
    let empty = Store::open_in_memory().unwrap();
    assert!(
        empty
            .search(&SearchQuery::new(vec![0.1; 1536]))
            .unwrap()
            .is_empty(),
        "no rows, no mismatch"
    );
}

#[test]
fn a_query_that_names_a_foreign_model_id_is_refused() {
    // Invariant 1 holds even when the raw dimensions happen to agree: only the
    // recorded space may be queried.
    let store = guard_store();

    let query = SearchQuery {
        embedding_model_id: Some(MODEL.into()),
        ..SearchQuery::new(unit(DIMS, 0))
    };
    assert!(store.search(&query).is_ok(), "the matching id passes");

    let err = store
        .search(&SearchQuery {
            embedding_model_id: Some("openai/text-embedding-3-small@1536".into()),
            ..SearchQuery::new(unit(DIMS, 0))
        })
        .unwrap_err();
    assert!(
        matches!(err, Error::DimMismatch { ref expected_model, ref got_model, .. }
            if expected_model == MODEL && got_model.contains("openai")),
        "{err:?}"
    );
    assert!(
        err.to_string().contains("hgem reindex"),
        "the error names the fix: {err}"
    );

    // An empty index still has nothing to disagree with.
    let empty = Store::open_in_memory().unwrap();
    assert!(
        empty
            .search(&SearchQuery {
                embedding_model_id: Some("openai/text-embedding-3-small@1536".into()),
                ..SearchQuery::new(unit(DIMS, 0))
            })
            .unwrap()
            .is_empty()
    );
}
