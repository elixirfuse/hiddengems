//! What a failing or paid search model looks like to a gRPC client.

use std::sync::Arc;

use hg_cli::embedder::Embedder;
use hg_cli::serve::pb::search_request::Query;
use hg_cli::serve::pb::{EmbedTextRequest, SearchRequest};
use hiddengems_core::store::Store;
use hiddengems_providers::embed::OpenAiEmbedder;
use tonic::{Code, Request};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::{config, spawn_server, stack};

/// The code a client gets when the search model's server answers with `status`.
async fn code_for(status: u16) -> Code {
    let api = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status))
        .mount(&api)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = Arc::unwrap_or_clone(config(dir.path()));
    config.providers.chain.backoff.max_attempts = 1;
    let config = Arc::new(config);
    let store = Arc::new(Store::open(config.db_path()).unwrap());
    let embedder = OpenAiEmbedder::new("key", "m", 2, Some(&api.uri())).unwrap();
    let mut stack = stack(&config, store);
    stack.embedder = Embedder::OpenAi(Arc::new(embedder));
    stack.provider = stack.embedder.provider(&config);
    let (mut client, _shutdown) = spawn_server(&config, stack).await;
    let request = SearchRequest {
        query: Some(Query::Text("anything".into())),
        ..SearchRequest::default()
    };
    let refused = client.search(Request::new(request)).await;
    refused.unwrap_err().code()
}

/// Clients retry `Unavailable`. A wrong key stays wrong.
#[tokio::test]
async fn only_a_passing_failure_is_unavailable() {
    assert_eq!(code_for(503).await, Code::Unavailable);
    assert_eq!(code_for(401).await, Code::FailedPrecondition);
}

#[tokio::test]
async fn paid_requests_reach_the_cost_ledger() {
    let api = MockServer::start().await;
    let answer = serde_json::json!({
        "data": [{ "index": 0, "embedding": [1.0, 0.0] }],
        "usage": { "prompt_tokens": 7, "total_tokens": 7 },
    });
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer))
        .mount(&api)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path());
    let store = Arc::new(Store::open(config.db_path()).unwrap());
    let embedder = OpenAiEmbedder::new("key", "m", 2, Some(&api.uri())).unwrap();
    let mut stack = stack(&config, Arc::clone(&store));
    stack.embedder = Embedder::OpenAi(Arc::new(embedder));
    stack.provider = stack.embedder.provider(&config);
    let (mut client, _shutdown) = spawn_server(&config, stack).await;
    for total in [7, 14] {
        let request = EmbedTextRequest {
            text: "anything".into(),
            ..EmbedTextRequest::default()
        };
        client.embed_text(Request::new(request)).await.unwrap();
        let entry = store.kv_get("ledger/embed/openai").unwrap().unwrap();
        assert!(entry.to_string().contains(&format!(":{total}")), "{entry}");
    }
}
