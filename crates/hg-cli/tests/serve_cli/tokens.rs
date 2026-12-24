//! `Tokenize`, `SplitText` and `TruncateText`.

use std::path::Path;
use std::sync::Arc;

use hg_cli::serve::pb::{
    Chunking, EmbedTextRequest, GetServerInfoRequest, SplitTextRequest, TokenizeRequest,
    TruncateTextRequest,
};
use hiddengems_core::chunk::{TokenChunker, Tokenizer};
use tonic::Code;

use crate::{QUERY, empty, spawn_server, stack};

fn truncate(max_tokens: u32) -> TruncateTextRequest {
    TruncateTextRequest {
        text: QUERY.into(),
        max_tokens,
    }
}

#[tokio::test]
async fn tokens_are_those_of_the_search_model() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/tokenizer.model");
    let tokenizer = Tokenizer::open(golden).unwrap();
    let expected = tokenizer.encode(QUERY).unwrap();
    let count = expected.len() as u32;
    let mut stack = stack(&config, store);
    stack.token_chunker = Some(Arc::new(TokenChunker::new(tokenizer)));
    let (mut client, _shutdown) = spawn_server(&config, stack).await;

    let info = client.get_server_info(GetServerInfoRequest {}).await;
    assert!(info.unwrap().into_inner().has_tokenizer);
    let request = TokenizeRequest { text: QUERY.into() };
    let tokens = client.tokenize(request).await.unwrap().into_inner().tokens;
    assert_eq!(tokens, expected);
    let request = EmbedTextRequest {
        text: QUERY.into(),
        ..EmbedTextRequest::default()
    };
    let embedded = client.embed_text(request).await.unwrap().into_inner();
    assert_eq!(embedded.tokens, Some(count));

    for max_tokens in [count, count + 1, u32::MAX] {
        let whole = client.truncate_text(truncate(max_tokens)).await.unwrap();
        assert_eq!(whole.into_inner().text, QUERY, "max_tokens {max_tokens}");
    }
    let cut = client.truncate_text(truncate(2)).await.unwrap();
    let cut = cut.into_inner().text;
    assert!(!cut.is_empty() && cut.len() < QUERY.len(), "{cut:?}");
    assert!(QUERY.starts_with(&cut), "{cut:?}");
    let refused = client.truncate_text(truncate(0)).await.unwrap_err();
    assert_eq!(refused.code(), Code::InvalidArgument, "{refused:?}");
}

#[tokio::test]
async fn without_a_tokenizer_only_splitting_works() {
    let dir = tempfile::tempdir().unwrap();
    let (config, store) = empty(dir.path());
    let (mut client, _shutdown) = spawn_server(&config, stack(&config, store)).await;

    let request = TokenizeRequest { text: QUERY.into() };
    let refused = client.tokenize(request).await.unwrap_err();
    assert_eq!(refused.code(), Code::FailedPrecondition, "{refused:?}");
    assert!(refused.message().contains("tokenizer"), "{refused:?}");
    let refused = client.truncate_text(truncate(2)).await.unwrap_err();
    assert_eq!(refused.code(), Code::FailedPrecondition, "{refused:?}");

    // Counted in characters. The configured overlap of 5 does not fit in 4 and is dropped.
    for (overlap_tokens, expected) in [
        (None, &["abcd", "efgh"][..]),
        (Some(2), &["abcd", "cdef", "efgh"]),
    ] {
        let request = SplitTextRequest {
            text: "abcdefgh".into(),
            chunking: Some(Chunking {
                max_tokens: Some(4),
                overlap_tokens,
            }),
        };
        let split = client.split_text(request).await.unwrap().into_inner();
        assert_eq!(split.passages, expected);
    }
}
