//! `GetServerInfo` and `EmbedText`.

use std::sync::{Arc, Mutex};

use hg_cli::serve::pb::embed_text_request::Purpose;
use hg_cli::serve::pb::search_request::Query;
use hg_cli::serve::pb::{EmbedTextRequest, GetServerInfoRequest, SearchRequest};
use hiddengems_core::Result;
use hiddengems_core::contract::{EmbedInput, EmbeddingProvider, TaskHint};
use hiddengems_providers::MockEmbedder;
use tonic::Code;

use crate::{MODEL, QUERY, empty, seed, spawn_server, stack};

fn embed(purpose: Purpose, dimensions: u32) -> EmbedTextRequest {
    EmbedTextRequest {
        text: QUERY.into(),
        purpose: purpose.into(),
        dimensions,
    }
}

fn length(values: &[f32]) -> f32 {
    values.iter().map(|value| value * value).sum::<f32>().sqrt()
}

#[tokio::test]
async fn the_server_says_what_it_is_and_can_do() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;
    let info = client.get_server_info(GetServerInfoRequest {}).await;
    let info = info.unwrap().into_inner();
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.model, MODEL);
    assert!(!info.embeds_images && !info.has_tokenizer);
}

#[tokio::test]
async fn a_vector_names_its_model_and_can_search() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    seed(&store);
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;

    let answer = client.embed_text(embed(Purpose::Search, 0)).await.unwrap();
    let answer = answer.into_inner();
    assert_eq!(answer.tokens, None, "no tokenizer, so no made-up number");
    let whole = answer.embedding.unwrap();
    assert_eq!((whole.model.as_str(), whole.values.len()), (MODEL, 8));
    assert!((length(&whole.values) - 1.0).abs() < 1e-5);

    // A shorter one is another space, and says so.
    let short = client.embed_text(embed(Purpose::Search, 4)).await.unwrap();
    let short = short.into_inner().embedding.unwrap();
    assert_eq!(
        (short.model.as_str(), short.values.len()),
        ("mock/hash@4", 4)
    );
    assert!((length(&short.values) - 1.0).abs() < 1e-5);

    let search = |embedding| SearchRequest {
        query: Some(Query::Embedding(embedding)),
        ..SearchRequest::default()
    };
    let hits = client
        .search(search(whole))
        .await
        .unwrap()
        .into_inner()
        .hits;
    assert_eq!(hits[0].document_id, "serve-doc-1");
    let refused = client.search(search(short)).await.unwrap_err();
    assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");

    let refused = client.embed_text(embed(Purpose::Search, 9)).await;
    let refused = refused.unwrap_err();
    assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");
    let mut request = embed(Purpose::Search, 0);
    request.purpose = 99;
    let refused = client.embed_text(request).await.unwrap_err();
    assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");
}

/// Remembers how it was asked.
#[derive(Default)]
struct Listening(Mutex<Vec<(TaskHint, bool)>>);

#[tonic::async_trait]
impl EmbeddingProvider for Listening {
    fn id(&self) -> String {
        MODEL.into()
    }
    fn dimensions(&self) -> u32 {
        8
    }
    fn max_batch(&self) -> usize {
        8
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        let mut heard = self.0.lock().unwrap();
        heard.extend(inputs.iter().map(|input| (input.hint, input.is_query)));
        Ok(vec![MockEmbedder::vector_for(QUERY); inputs.len()])
    }
}

/// Local models put other words before a passage than before a question (invariant 3).
#[tokio::test]
async fn the_purpose_reaches_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let model = Arc::new(Listening::default());
    let mut stack = stack(&config, store);
    stack.provider = Arc::clone(&model) as Arc<dyn EmbeddingProvider>;
    let (mut client, _shutdown) = spawn_server(&config, stack).await;

    for purpose in [
        Purpose::Unspecified,
        Purpose::Passage,
        Purpose::Search,
        Purpose::Question,
    ] {
        client.embed_text(embed(purpose, 0)).await.unwrap();
    }
    for is_question in [false, true] {
        let request = SearchRequest {
            query: Some(Query::Text(QUERY.into())),
            is_question,
            ..SearchRequest::default()
        };
        client.search(request).await.unwrap();
    }
    let passage = (TaskHint::Document, false);
    let search = (TaskHint::Query, true);
    let question = (TaskHint::QuestionAnswering, true);
    let heard = model.0.lock().unwrap().clone();
    assert_eq!(
        heard,
        [passage, passage, search, question, search, question]
    );
}
