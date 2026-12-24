//! `Search`, with a text and with a vector of the caller.

use std::sync::Arc;

use hg_cli::serve::pb::search_request::Query;
use hg_cli::serve::pb::{Embedding, SearchRequest};
use hiddengems_core::contract::{Chunk, ChunkKind, UNASSIGNED_CHUNK_ID};
use hiddengems_core::store::Store;
use hiddengems_providers::MockEmbedder;
use tonic::Code;

use crate::{MODEL, QUERY, empty, seed, spawn_server, stack};

fn by_text(text: &str) -> SearchRequest {
    SearchRequest {
        query: Some(Query::Text(text.into())),
        ..SearchRequest::default()
    }
}

fn by_vector(model: &str, values: Vec<f32>) -> SearchRequest {
    let model = model.into();
    SearchRequest {
        query: Some(Query::Embedding(Embedding { model, values })),
        ..SearchRequest::default()
    }
}

fn add_passage(store: &Store, id: &str, ordinal: u32, text: &str, embedding: Vec<f32>) {
    store
        .insert_chunks(&[Chunk {
            chunk_id: UNASSIGNED_CHUNK_ID,
            document_id: id.into(),
            ordinal,
            text: text.into(),
            embedding,
            kind: ChunkKind::Text,
            metadata: serde_json::json!({}),
            expires_at: None,
            embedding_model_id: MODEL.into(),
        }])
        .unwrap();
}

#[tokio::test]
async fn a_text_and_its_vector_find_the_same_passage() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    seed(&store);
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;

    for request in [
        by_text(QUERY),
        by_vector(MODEL, MockEmbedder::vector_for(QUERY)),
    ] {
        let hits = client.search(request).await.unwrap().into_inner().hits;
        assert_eq!(hits[0].document_id, "serve-doc-1");
        assert!(hits[0].score > 0.999, "{hits:?}");
        assert_eq!(hits[0].text, QUERY);
        assert_eq!(hits[0].mime_type, "text/plain");
    }

    let mut only = by_text(QUERY);
    only.document_ids = vec!["serve-doc-2".into()];
    only.min_score = Some(-1.0);
    let hits = client.search(only).await.unwrap().into_inner().hits;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].document_id, "serve-doc-2");
}

#[tokio::test]
async fn limit_and_min_score_come_from_the_settings_when_they_are_not_set() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    seed(&store);
    let mut config = Arc::unwrap_or_clone(config);
    config.retrieval.top_k = 1;
    config.retrieval.min_similarity = -1.0;
    let config = Arc::new(config);
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;

    let own = MockEmbedder::vector_for(QUERY);
    for (limit, min_score, found) in [
        (0, None, 1),
        (9, None, 2),
        (9, Some(-1.0), 2),
        (9, Some(0.999), 1),
    ] {
        let mut request = by_vector(MODEL, own.clone());
        request.limit = limit;
        request.min_score = min_score;
        let hits = client.search(request).await.unwrap().into_inner().hits;
        assert_eq!(hits.len(), found, "limit {limit}, min_score {min_score:?}");
    }
}

/// The mock vectors of two models are as wide as each other, so the width gives nothing away.
#[tokio::test]
async fn a_vector_of_another_model_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    seed(&store);
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;

    let own = MockEmbedder::vector_for(QUERY);
    for (request, reason) in [
        (by_vector("mock/other@8", own.clone()), "mock/other@8"),
        (by_vector("", own.clone()), "embedding.model"),
        (by_vector(MODEL, own[..4].to_vec()), MODEL),
        (by_vector(MODEL, Vec::new()), "embedding.values"),
        (by_vector(MODEL, vec![f32::NAN; 8]), "embedding.values"),
    ] {
        let refused = client.search(request).await.unwrap_err();
        assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");
        assert!(refused.message().contains(reason), "{refused:?}");
    }
    for request in [SearchRequest::default(), by_text(" ")] {
        let refused = client.search(request).await.unwrap_err();
        assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");
    }
}

#[tokio::test]
async fn a_text_is_refused_when_the_index_holds_another_model() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    seed(&store);
    let connection = rusqlite::Connection::open(config.db_path()).unwrap();
    connection
        .execute("UPDATE chunks SET embedding_model_id = 'mock/other@8'", [])
        .unwrap();
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;
    let refused = client.search(by_text(QUERY)).await.unwrap_err();
    assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");
    assert!(refused.message().contains("mock/other@8"), "{refused:?}");
}

#[tokio::test]
async fn every_hit_has_the_type_of_its_document_without_reading_the_document() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    seed(&store);
    let own = MockEmbedder::vector_for(QUERY);
    add_passage(&store, "serve-doc-1", 1, "its second passage", own);
    // Reading the whole row fails now, as it would be slow for a large document.
    let connection = rusqlite::Connection::open(config.db_path()).unwrap();
    connection
        .execute("UPDATE documents SET picture = 'not a blob'", [])
        .unwrap();
    assert!(store.source("serve-doc-1").is_err());
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;

    let mut request = by_text(QUERY);
    request.limit = 2;
    let hits = client.search(request).await.unwrap().into_inner().hits;
    let hits: Vec<_> = hits
        .iter()
        .map(|hit| (hit.document_id.as_str(), hit.mime_type.as_str()))
        .collect();
    assert_eq!(hits, [("serve-doc-1", "text/plain"); 2]);
}

#[tokio::test]
async fn a_text_also_finds_its_words() {
    const CODE: &str = "INV-2024-0099";
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    seed(&store);
    // By meaning alone, the passage without the number wins.
    let far = MockEmbedder::vector_for("completely unrelated vector");
    let near = MockEmbedder::vector_for(CODE);
    for (id, text, embedding) in [
        ("with", "Invoice INV-2024-0099 for office chairs", far),
        ("without", "office invoice notes", near),
    ] {
        // Words are looked up in the text of the document.
        let mut record = store.source("serve-doc-1").unwrap().unwrap().record;
        record.document_id = id.into();
        record.content = text.into();
        store.insert_source(&record, id).unwrap();
        add_passage(&store, id, 0, text, embedding);
    }
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;

    let mut request = by_text(CODE);
    request.min_score = Some(-1.0);
    let hits = client.search(request).await.unwrap().into_inner().hits;
    assert!(hits[0].text.contains(CODE), "{hits:?}");
    let request = by_vector(MODEL, MockEmbedder::vector_for(CODE));
    let hits = client.search(request).await.unwrap().into_inner().hits;
    assert_eq!(hits[0].text, "office invoice notes");
}
