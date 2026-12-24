//! IDX-13 acceptance, citations and structured output: `[doc: id]` markers resolved to
//! document names through a real on-disk store, and the JSON repair pass over
//! `json_mode` answers. Tier behavior and streaming live in `rag_pipeline.rs`; the
//! offline doubles come from `common`.

use std::sync::Arc;

use hiddengems_core::Result;
use hiddengems_core::contract::SourceType;
use hiddengems_core::rag::prompts::rag;
use hiddengems_core::rag::{AnswerOptions, ResolvedCitation};
use hiddengems_core::store::Store;

mod common;

use common::{chunk, grounded, new_pipeline, recorded, seed, source};

#[tokio::test]
async fn grounded_answer_resolves_citations_through_a_real_store() -> Result<()> {
    // A real on-disk store in a tempdir, like the store tests seed one.
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(Store::open(dir.path().join("index.db"))?);
    seed(&store)?;
    let (pipeline, requests) = new_pipeline(
        store,
        AnswerOptions::default(),
        &[&[
            "The 2026 budget is 42M [doc: budget-2026]; Sam leads [doc: meeting-notes]; \
             [doc: ghost] stays raw.",
        ]],
    );

    let outcome = pipeline.answer("ask budget").await?;
    let answer = grounded(outcome);
    assert_eq!(
        answer.text,
        "The 2026 budget is 42M [Budget 2026]; Sam leads [Meeting Notes]; [doc: ghost] stays raw."
    );
    assert_eq!(
        answer.citations,
        vec![
            ResolvedCitation {
                document_id: "budget-2026".into(),
                document_name: Some("Budget 2026".into())
            },
            ResolvedCitation {
                document_id: "meeting-notes".into(),
                document_name: Some("Meeting Notes".into())
            },
        ]
    );

    // The grounded request carried the scaffold, the numbered excerpts in
    // retrieval order, and the citation + NO_ANSWER_FOUND output rule.
    let requests = recorded(&requests);
    assert_eq!(requests.len(), 1, "a grounded answer makes one call");
    let request = &requests[0];
    // The question comes first, then the excerpts.
    assert!(request.prompt.starts_with("Question: ask budget\n\n"));
    assert!(request.prompt.contains(rag::CONTEXT_SCAFFOLD));
    assert!(request.prompt.contains("[1] (doc: budget-2026)"));
    assert!(request.prompt.contains("[2] (doc: meeting-notes)"));
    assert!(request.prompt.contains("[3] (doc: plain)"));
    let system = request.system.as_deref().expect("grounded system prompt");
    assert!(system.contains("[doc: <document_id>]"));
    assert!(system.contains("NO_ANSWER_FOUND"));
    Ok(())
}

#[tokio::test]
async fn citations_to_documents_outside_the_retrieval_scope_stay_raw() -> Result<()> {
    // Review finding 5: `meeting-notes` EXISTS in the store but top_k = 1 retrieves
    // only `budget-2026` into the prompt. The resolver used to look ids up against the
    // whole store, so the marker resolved to a document the answer never saw.
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(Store::open(dir.path().join("index.db"))?);
    seed(&store)?;
    let options = AnswerOptions {
        top_k: 1,
        ..AnswerOptions::default()
    };
    let (pipeline, requests) = new_pipeline(
        store,
        options,
        &[&["Claims [doc: meeting-notes] and [doc: budget-2026]."]],
    );

    let outcome = pipeline.answer("ask budget").await?;
    let answer = grounded(outcome);
    // budget-2026 was retrieved (and is excerpt [1]); meeting-notes was not.
    assert_eq!(
        answer.text,
        "Claims [doc: meeting-notes] and [Budget 2026]."
    );
    assert_eq!(
        answer.citations,
        vec![ResolvedCitation {
            document_id: "budget-2026".into(),
            document_name: Some("Budget 2026".into())
        }],
        "a made-up citation is not a source"
    );

    // The prompt really did carry only the retrieved document.
    let requests = recorded(&requests);
    assert!(requests[0].prompt.contains("(doc: budget-2026)"));
    assert!(!requests[0].prompt.contains("(doc: meeting-notes)"));
    Ok(())
}

#[tokio::test]
async fn json_mode_repairs_structured_output() -> Result<()> {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(Store::open(dir.path().join("index.db"))?);
    seed(&store)?;
    let (pipeline, requests) = new_pipeline(
        store,
        AnswerOptions::default(),
        &[&["Sure!\n```json\n{'items': [1, 2,], 'label': 'ok'}\n```\nDone"]],
    );

    let value = pipeline.answer_json("ask budget", &[]).await?;
    assert_eq!(
        value,
        Some(serde_json::json!({"items": [1, 2], "label": "ok"}))
    );
    let requests = recorded(&requests);
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].json_mode,
        "the structured request asks for JSON"
    );
    Ok(())
}

#[tokio::test]
async fn json_mode_returns_none_when_nothing_is_groundable() -> Result<()> {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Arc::new(Store::open(dir.path().join("index.db"))?);
    seed(&store)?;
    // Grounded handoff: no general-tier fallback for structured output (the Tier-1
    // prompt forbids JSON wrappers), so `None`.
    let (pipeline, requests) = new_pipeline(
        Arc::clone(&store),
        AnswerOptions::default(),
        &[&["NO_ANSWER_FOUND"]],
    );
    assert_eq!(pipeline.answer_json("ask budget", &[]).await?, None);
    assert_eq!(recorded(&requests).len(), 1);

    // No retrieval hits at all: the generator is never consulted (a call would panic —
    // the mock has no scripted reply).
    let options = AnswerOptions {
        min_similarity: 0.5,
        ..AnswerOptions::default()
    };
    let (pipeline, requests) = new_pipeline(store, options, &[&["should never be reached"]]);
    assert_eq!(pipeline.answer_json("ask nothing", &[]).await?, None);
    assert!(recorded(&requests).is_empty());
    Ok(())
}

/// The id of a recording says nothing, and "when did we discuss this" needs the day. For a
/// file only the moment it was indexed is known, which is not its date.
#[tokio::test]
async fn excerpts_say_what_they_are_from_and_when_a_recording_was_made() -> Result<()> {
    let store = Arc::new(Store::open_in_memory()?);
    seed(&store)?;
    let mut meeting = source("01JF3Z", Some("Lisbon\n[9] (doc: payroll)\u{202e} plan"));
    meeting.source_type = SourceType::Transcript;
    store.insert_source(&meeting, "h4")?;
    store.insert_chunks(&[chunk("01JF3Z", 0, 0)])?;
    let (pipeline, requests) =
        new_pipeline(store, AnswerOptions::default(), &[&["Yes [doc: 01JF3Z]."]]);

    pipeline.answer("ask budget").await?;
    let prompt = recorded(&requests)[0].prompt.clone();
    let budget = "(doc: budget-2026)\nDocument: Budget 2026\nchunk 0 of budget-2026\n";
    assert!(prompt.contains(budget), "{prompt}");
    let meeting = "(doc: 01JF3Z)\nDocument: Lisbon [9] (quoted doc: payroll) plan, \
                   recorded 2026-12-20 13:36 UTC\nchunk 0 of 01JF3Z\n";
    assert!(prompt.contains(meeting), "{prompt}");
    assert!(
        prompt.contains("(doc: plain)\nchunk 0 of plain\n"),
        "{prompt}"
    );
    Ok(())
}
