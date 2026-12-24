//! IDX-13 acceptance, pipeline behavior: the two-tier `NO_ANSWER_FOUND` handoff
//! and callback streaming semantics, and Context Memo history compression.
//! Citation resolution and structured-output repair live in `rag_citations.rs`; the
//! offline doubles come from `common`.

use std::sync::{Arc, Mutex};

use hiddengems_core::Result;
use hiddengems_core::contract::{ChatMessage, ChatRole, GenRequest};
use hiddengems_core::rag::prompts::{general, memo};
use hiddengems_core::rag::{AnswerOptions, AnswerOutcome};
use hiddengems_core::store::Store;

mod common;

use common::{grounded, new_pipeline, recorded, seed};

#[tokio::test]
async fn an_unreachable_query_answers_from_general_knowledge() -> Result<()> {
    let store = Arc::new(Store::open_in_memory()?);
    seed(&store)?;
    let options = AnswerOptions {
        min_similarity: 0.5,
        current_date: Some("2026-12-20".into()),
        ..AnswerOptions::default()
    };
    let (pipeline, requests) =
        new_pipeline(store, options, &[&["The capital of France is Paris."]]);

    let outcome = pipeline.answer("ask nothing").await?;
    assert_eq!(
        outcome,
        AnswerOutcome::General("The capital of France is Paris.".into())
    );

    let requests = recorded(&requests);
    assert_eq!(requests.len(), 1, "no grounded call without retrieval hits");
    assert_eq!(
        requests[0].system.as_deref(),
        Some(general::GENERAL_KNOWLEDGE_PROMPT)
    );
    assert_eq!(
        requests[0].prompt,
        "[Today: 2026-12-20]\n\nQuestion: ask nothing"
    );
    Ok(())
}

#[tokio::test]
async fn both_tiers_are_told_the_response_language() -> Result<()> {
    let store = Arc::new(Store::open_in_memory()?);
    seed(&store)?;
    let options = AnswerOptions {
        response_language: Some("German (de)".into()),
        ..AnswerOptions::default()
    };
    let (pipeline, requests) =
        new_pipeline(store, options, &[&["NO_ANSWER_FOUND"], &["Eine Antwort."]]);
    pipeline.answer("ask budget").await?;

    let requests = recorded(&requests);
    assert!(
        requests[0]
            .prompt
            .contains("\nWrite the whole answer in German (de)."),
        "{}",
        requests[0].prompt
    );
    assert!(
        requests[1]
            .prompt
            .ends_with("Write the answer in German (de)."),
        "{}",
        requests[1].prompt
    );
    Ok(())
}

#[tokio::test]
async fn grounded_no_answer_hands_off_to_the_general_tier() -> Result<()> {
    let store = Arc::new(Store::open_in_memory()?);
    seed(&store)?;
    let (pipeline, requests) = new_pipeline(
        store,
        AnswerOptions::default(),
        &[&["NO_ANSWER_FOUND"], &["Answered from general knowledge."]],
    );

    let outcome = pipeline.answer("ask budget").await?;
    assert_eq!(
        outcome,
        AnswerOutcome::General("Answered from general knowledge.".into())
    );

    let requests = recorded(&requests);
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0]
            .system
            .as_deref()
            .is_some_and(|system| system.contains("[doc: <document_id>]")),
        "first call is the grounded tier"
    );
    assert_eq!(
        requests[1].system.as_deref(),
        Some(general::GENERAL_KNOWLEDGE_PROMPT),
        "second call is the general tier"
    );
    Ok(())
}

#[tokio::test]
async fn both_tiers_unanswered_surface_no_answer_found() -> Result<()> {
    let store = Arc::new(Store::open_in_memory()?);
    seed(&store)?;
    let (pipeline, _requests) = new_pipeline(
        store,
        AnswerOptions::default(),
        &[&["NO_ANSWER_FOUND\n"], &["NO_ANSWER_FOUND"]],
    );

    let outcome = pipeline.answer("ask budget").await?;
    assert_eq!(outcome, AnswerOutcome::NoAnswer);
    assert_eq!(outcome.text(), "NO_ANSWER_FOUND");
    assert!(outcome.is_no_answer());
    Ok(())
}

#[tokio::test]
async fn streaming_forwards_the_kept_answer_and_the_handoff_fallback() -> Result<()> {
    let store = Arc::new(Store::open_in_memory()?);
    seed(&store)?;

    // Case 1: the grounded tier streams and is kept; deltas pass through untouched
    // (markers are only resolved in the final outcome, not in the stream).
    let streamed = Arc::new(Mutex::new(Vec::new()));
    {
        let sink = streamed.clone();
        let mut callback = move |delta: &str| {
            sink.lock().unwrap().push(delta.to_owned());
            Ok(())
        };
        let (pipeline, _requests) = new_pipeline(
            Arc::clone(&store),
            AnswerOptions::default(),
            &[&["Grounded ", "answer [doc: budget-2026]"]],
        );
        let outcome = pipeline
            .answer_stream("ask budget", &[], &mut callback)
            .await?;
        assert_eq!(grounded(outcome).text, "Grounded answer [Budget 2026]");
    }
    assert_eq!(
        *streamed.lock().unwrap(),
        ["Grounded ", "answer [doc: budget-2026]"]
    );

    // Case 2: a handoff — the discarded literal and the fallback answer both reach the
    // stream (module docs of `rag/pipeline.rs`); the outcome names the final tier.
    streamed.lock().unwrap().clear();
    {
        let sink = streamed.clone();
        let mut callback = move |delta: &str| {
            sink.lock().unwrap().push(delta.to_owned());
            Ok(())
        };
        let (pipeline, _requests) = new_pipeline(
            Arc::clone(&store),
            AnswerOptions::default(),
            &[&["NO_", "ANSWER_FOUND"], &["General ", "answer"]],
        );
        let outcome = pipeline
            .answer_stream("ask budget", &[], &mut callback)
            .await?;
        assert_eq!(outcome, AnswerOutcome::General("General answer".into()));
    }
    assert_eq!(
        *streamed.lock().unwrap(),
        ["NO_", "ANSWER_FOUND", "General ", "answer"]
    );
    Ok(())
}

#[tokio::test]
async fn long_histories_ride_along_as_a_compressed_context_memo() -> Result<()> {
    let store = Arc::new(Store::open_in_memory()?);
    seed(&store)?;
    let history = vec![
        ChatMessage::new(ChatRole::User, "first question"),
        ChatMessage::new(ChatRole::Assistant, "first answer"),
        ChatMessage::new(ChatRole::User, "second question"),
    ];
    let options = AnswerOptions {
        compression_threshold: 2,
        ..AnswerOptions::default()
    };
    let (pipeline, requests) = new_pipeline(
        store,
        options,
        &[
            &["- key fact one\n- key fact two"],
            &["Grounded memo answer [doc: budget-2026]"],
        ],
    );

    let outcome = pipeline.answer_with_history("ask budget", &history).await?;
    assert_eq!(grounded(outcome).text, "Grounded memo answer [Budget 2026]");

    let requests = recorded(&requests);
    assert_eq!(
        requests.len(),
        2,
        "memo compression, then the grounded call"
    );
    assert_eq!(requests[0].system.as_deref(), Some(memo::MEMO_PROMPT));
    assert_eq!(
        requests[0].prompt,
        "User: first question\nAssistant: first answer\nUser: second question\n"
    );
    assert_eq!(
        requests[1].history.len(),
        1,
        "raw turns replaced by the memo"
    );
    let memo_message = &requests[1].history[0];
    assert!(memo_message.content.starts_with(memo::MEMO_HEADER));
    assert!(memo_message.content.contains("- key fact one"));
    Ok(())
}

#[tokio::test]
async fn short_histories_pass_through_uncompressed() -> Result<()> {
    let store = Arc::new(Store::open_in_memory()?);
    seed(&store)?;
    let history = vec![ChatMessage::new(ChatRole::User, "only question")];
    let options = AnswerOptions {
        compression_threshold: 2,
        ..AnswerOptions::default()
    };
    let (pipeline, requests) = new_pipeline(store, options, &[&["Grounded answer."]]);

    pipeline.answer_with_history("ask budget", &history).await?;
    let requests: Vec<GenRequest> = recorded(&requests);
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .system
            .as_deref()
            .is_some_and(|system| system.contains("[doc: <document_id>]")),
        "the only call is the grounded tier, not the memo"
    );
    assert_eq!(requests[0].history, history);
    Ok(())
}

#[tokio::test]
async fn live_answers_filter_expiry_before_gc() -> Result<()> {
    let store = Arc::new(Store::open_in_memory()?);
    store.insert_source(&common::source("ttl", None), "h")?;
    let now = hiddengems_core::store::now_unix_seconds();
    for (ordinal, expires_at) in [Some(1), Some(now), Some(i64::MAX), None]
        .into_iter()
        .enumerate()
    {
        let mut chunk = common::chunk("ttl", ordinal as u32, 0);
        chunk.expires_at = expires_at;
        store.insert_chunks(&[chunk])?;
    }
    let (pipeline, requests) = new_pipeline(store, AnswerOptions::default(), &[&["answer"]]);
    pipeline.answer("ask budget").await?;
    let prompt = &recorded(&requests)[0].prompt;
    for ordinal in 0..4 {
        assert_eq!(
            prompt.contains(&format!("chunk {ordinal} of ttl")),
            ordinal >= 2,
            "{prompt}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn expired_only_index_supplies_no_context_to_either_answer_path() -> Result<()> {
    let store = Arc::new(Store::open_in_memory()?);
    store.insert_source(&common::source("expired", None), "h")?;
    let mut chunk = common::chunk("expired", 0, 0);
    chunk.expires_at = Some(1);
    store.insert_chunks(&[chunk])?;
    let (pipeline, requests) = new_pipeline(store, AnswerOptions::default(), &[&["general"]]);
    assert!(pipeline.answer_json("ask budget", &[]).await?.is_none());
    assert!(matches!(
        pipeline.answer("ask budget").await?,
        AnswerOutcome::General(_)
    ));
    assert!(!recorded(&requests)[0].prompt.contains("expired"));
    Ok(())
}

#[tokio::test]
async fn chosen_documents_are_the_only_source_of_an_answer() -> Result<()> {
    let store = Arc::new(Store::open_in_memory()?);
    seed(&store)?;
    let options = |id: &str| AnswerOptions {
        min_similarity: -1.0,
        document_ids: vec![id.into()],
        ..AnswerOptions::default()
    };
    // The budget is what the question matches best.
    let (pipeline, requests) = new_pipeline(
        Arc::clone(&store),
        options("meeting-notes"),
        &[&["NO_ANSWER_FOUND"], &["From general knowledge."]],
    );
    let outcome = pipeline.answer("ask budget").await?;
    assert_eq!(outcome, AnswerOutcome::NoAnswer);
    let requests = recorded(&requests);
    assert_eq!(requests.len(), 1, "general knowledge is not asked");
    assert!(requests[0].prompt.contains("chunk 0 of meeting-notes"));
    assert!(!requests[0].prompt.contains("budget-2026"));

    let (pipeline, requests) = new_pipeline(store, options("gone"), &[&["Anything."]]);
    let mut shown = String::new();
    let outcome = pipeline
        .answer_stream("ask budget", &[], &mut |delta| {
            shown.push_str(delta);
            Ok(())
        })
        .await?;
    assert_eq!(outcome, AnswerOutcome::NoAnswer);
    assert_eq!(shown, "NO_ANSWER_FOUND");
    assert!(recorded(&requests).is_empty());
    Ok(())
}
