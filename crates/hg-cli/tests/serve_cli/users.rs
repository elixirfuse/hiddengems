//! `user_id` keeps the documents of several users apart (RV-45).

use hg_cli::serve::pb::search_request::Query;
use hg_cli::serve::pb::{DeleteDocumentRequest, PutDocumentRequest, SearchRequest};
use tonic::Code;

use std::sync::Arc;

use crate::{QUERY, empty, seed, spawn_server, stack};

fn search(user_id: &str, only: &[&str]) -> SearchRequest {
    SearchRequest {
        query: Some(Query::Text(QUERY.into())),
        limit: 10,
        min_score: Some(-1.0),
        user_id: user_id.into(),
        document_ids: only.iter().map(|id| (*id).to_owned()).collect(),
        ..SearchRequest::default()
    }
}

fn put(user_id: &str, document_id: &str, text: &str) -> PutDocumentRequest {
    PutDocumentRequest {
        document_id: document_id.into(),
        text: text.into(),
        user_id: user_id.into(),
        ..PutDocumentRequest::default()
    }
}

fn delete(user_id: &str) -> DeleteDocumentRequest {
    DeleteDocumentRequest {
        document_id: "of-alice".into(),
        user_id: user_id.into(),
    }
}

#[tokio::test]
async fn a_user_id_reaches_only_its_own_documents() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    seed(&store);
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, Arc::clone(&store))).await;
    let added = put("alice", "of-alice", QUERY);
    client.put_document(added).await.unwrap();

    for (user, only, expected) in [
        ("alice", &[][..], &["of-alice"][..]),
        ("alice", &["serve-doc-1"], &[]),
        ("bob", &[], &[]),
        // What `hgem ingest` adds has the default user.
        ("local_user", &[], &["serve-doc-1", "serve-doc-2"]),
        ("", &[], &["of-alice", "serve-doc-1", "serve-doc-2"]),
    ] {
        let response = client.search(search(user, only)).await.unwrap();
        let hits = response.into_inner().hits;
        let mut found: Vec<_> = hits.iter().map(|hit| &*hit.document_id).collect();
        found.sort_unstable();
        assert_eq!(found, expected, "{user:?} among {only:?}");
    }

    let refused = client
        .put_document(put("bob", "of-alice", "mine now"))
        .await;
    assert_eq!(refused.unwrap_err().code(), Code::AlreadyExists);
    let refused = client.delete_document(delete("bob")).await;
    assert_eq!(refused.unwrap_err().code(), Code::NotFound);
    assert!(store.document_user("of-alice").unwrap().is_some());
    client.delete_document(delete("alice")).await.unwrap();
    assert!(store.document_user("of-alice").unwrap().is_none());
}

#[tokio::test]
async fn two_users_can_add_the_same_text_without_an_id() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;
    let mut ids = Vec::new();
    for user in ["alice", "bob"] {
        let response = client.put_document(put(user, "", QUERY)).await.unwrap();
        ids.push(response.into_inner().document_id);
    }
    assert_ne!(ids[0], ids[1]);
}
