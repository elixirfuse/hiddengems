//! Adding, replacing and removing documents.

use std::sync::Arc;

use hg_cli::serve::pb::put_document_response::Outcome;
use hg_cli::serve::pb::{Chunking, DeleteDocumentRequest, PutDocumentRequest};
use hiddengems_core::contract::{EmbedInput, EmbeddingProvider};
use hiddengems_core::error::{Error, ProviderError, Result};
use hiddengems_core::index::{DEFAULT_RAG_ENGINE, hex_digest};
use tonic::Code;

use crate::{MODEL, QUERY, empty, spawn_server, stack};

fn put(id: &str, text: &str) -> PutDocumentRequest {
    PutDocumentRequest {
        document_id: id.into(),
        text: text.into(),
        mime_type: "text/plain".into(),
        ..PutDocumentRequest::default()
    }
}

fn chunking(max_tokens: Option<u32>, overlap_tokens: Option<u32>) -> Option<Chunking> {
    Some(Chunking {
        max_tokens,
        overlap_tokens,
    })
}

#[tokio::test]
async fn a_document_is_added_replaced_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, Arc::clone(&store))).await;

    let mut request = put("note", QUERY);
    request.title = "a note".into();
    let added = client.put_document(request.clone()).await.unwrap();
    let added = added.into_inner();
    assert_eq!(added.document_id, "note");
    assert_eq!(added.outcome(), Outcome::Indexed);
    assert_eq!(added.passages, 1);
    let row = store.source("note").unwrap().unwrap().record;
    assert_eq!(row.document_name.as_deref(), Some("a note"));
    assert_eq!(row.mime_type.as_deref(), Some("text/plain"));

    let again = client.put_document(request).await.unwrap().into_inner();
    assert_eq!(again.outcome(), Outcome::Unchanged);
    assert_eq!(again.passages, 0);

    let other = client.put_document(put("note", "another text")).await;
    assert_eq!(other.unwrap().into_inner().outcome(), Outcome::Indexed);
    let row = store.source("note").unwrap().unwrap().record;
    assert_eq!(row.content, "another text");
    assert_eq!(store.list_sources().unwrap().len(), 1);

    let delete = |id: &str| DeleteDocumentRequest {
        document_id: id.into(),
        ..DeleteDocumentRequest::default()
    };
    client.delete_document(delete("note")).await.unwrap();
    assert!(store.source("note").unwrap().is_none());
    let missing = client.delete_document(delete("note")).await.unwrap_err();
    assert_eq!(missing.code(), Code::NotFound, "{missing:?}");
    let unnamed = client.delete_document(delete(" ")).await.unwrap_err();
    assert_eq!(unnamed.code(), Code::InvalidArgument, "{unnamed:?}");
}

#[tokio::test]
async fn a_document_without_text_says_that_search_cannot_find_it() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;
    let blank = client.put_document(put("blank", " \n")).await.unwrap();
    assert_eq!(blank.into_inner().outcome(), Outcome::NotSearchable);
}

#[tokio::test]
async fn a_document_without_an_id_gets_one_from_its_content() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, Arc::clone(&store))).await;

    // Pictures without a caption, twice with the same one, and the first one again.
    let mut ids = Vec::new();
    for (caption, picture) in [("", "a"), ("", "b"), ("us", "a"), ("us", "b"), ("", "a")] {
        let mut request = put("", caption);
        request.image = picture.into();
        request.mime_type = "image/png".into();
        let added = client.put_document(request).await.unwrap().into_inner();
        ids.push(added.document_id);
    }
    assert_eq!(ids[0], ids[4]);
    assert_eq!(store.list_sources().unwrap().len(), 4);

    // The id of a text does not depend on the field for pictures.
    let added = client.put_document(put("", QUERY)).await.unwrap();
    let id = format!("doc-{}", &hex_digest(QUERY.as_bytes())[..12]);
    assert_eq!(added.into_inner().document_id, id);
    assert!(store.source(&id).unwrap().is_some());
}

#[tokio::test]
async fn the_overlap_must_be_smaller_than_the_passage() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, Arc::clone(&store))).await;

    // 480 is the configured size, used when the request names none.
    for (max_tokens, overlap) in [(Some(8), 8), (Some(8), 9), (None, 480), (Some(0), 0)] {
        let mut request = put("bad", QUERY);
        request.chunking = chunking(max_tokens, Some(overlap));
        let refused = client.put_document(request).await.unwrap_err();
        assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");
        assert!(refused.message().contains("max_tokens"), "{refused:?}");
    }
    assert!(store.source("bad").unwrap().is_none());

    // The configured overlap of 5 does not fit in 4 tokens. The caller did not ask for it, so
    // it is dropped, not held against them. An overlap of 0 is a choice, not "not set".
    for (max_tokens, overlap, stored) in [
        (Some(4), None, (4, 0)),
        (Some(64), Some(0), (64, 0)),
        (Some(64), Some(3), (64, 3)),
        (None, None, (480, 5)),
    ] {
        let mut request = put("fits", &format!("{QUERY} {stored:?}"));
        request.chunking = chunking(max_tokens, overlap);
        client.put_document(request).await.unwrap();
        let state = store.doc_state("fits", DEFAULT_RAG_ENGINE).unwrap();
        let state = state.expect("invariant 6");
        assert_eq!((state.max_tokens_per_chunk, state.chunk_overlap), stored);
    }
}

/// A search model that is out of order.
struct Broken;

#[tonic::async_trait]
impl EmbeddingProvider for Broken {
    fn id(&self) -> String {
        MODEL.into()
    }
    fn dimensions(&self) -> u32 {
        8
    }
    fn max_batch(&self) -> usize {
        8
    }
    async fn embed(&self, _inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        Err(Error::Provider(ProviderError::new("mock", "out of order")))
    }
}

/// It used to be a success with a field that said otherwise.
#[tokio::test]
async fn a_document_that_fails_is_an_error_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let mut stack = stack(&config, Arc::clone(&store));
    stack.provider = Arc::new(Broken);
    let (mut client, _shutdown) = spawn_server(&config, stack).await;
    let failed = client.put_document(put("note", QUERY)).await.unwrap_err();
    assert_eq!(failed.code(), Code::Unknown, "{failed:?}");
    assert!(failed.message().contains("out of order"), "{failed:?}");
    assert!(store.source("note").unwrap().is_none());
}
