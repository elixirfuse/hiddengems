//! What a second enhancement does to a note that was enhanced before.

use std::sync::Arc;

use async_trait::async_trait;

use hiddengems_core::Result;
use hiddengems_core::contract::{GenRequest, GenResponse, GenerationProvider, OnDelta};
use hiddengems_core::error::ProviderError;
use hiddengems_core::rag::{EnhancePipeline, EnhanceRequest, NoteStyle};
use hiddengems_core::store::Store;

mod common;
use common::{AnyEmbedder, MockGeneration, chunk, recorded, source};

const SAVED: &str = "* **Lease:** Ends in May.\n* **Rent:** Goes up in June.";

fn request(shorthand_notes: &str) -> EnhanceRequest {
    EnhanceRequest {
        note_id: "note".into(),
        event_id: None,
        title: "Notes".into(),
        shorthand_notes: shorthand_notes.into(),
        style: NoteStyle::Normal,
        previous_enhanced: None,
        allowed_document_ids: None,
    }
}

/// Stops at the token limit in the middle of the second note.
struct CutShort;

#[async_trait]
impl GenerationProvider for CutShort {
    async fn generate_stream(&self, _: GenRequest, _: &mut OnDelta<'_>) -> Result<GenResponse> {
        Ok(GenResponse {
            text: "* **Lease:** Ends in May.\n* **Re".into(),
            truncated: true,
            ..GenResponse::default()
        })
    }
}

async fn saved() -> Arc<Store> {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let (generator, _) = MockGeneration::with_replies(&[&[SAVED]]);
    enhance(&store, Arc::new(generator), "lease\nrent")
        .await
        .unwrap();
    store
}

async fn enhance(
    store: &Arc<Store>,
    generator: Arc<dyn GenerationProvider>,
    notes: &str,
) -> Result<()> {
    let embedder = Arc::new(AnyEmbedder);
    EnhancePipeline::new(Arc::clone(store), embedder, generator)
        .enhance(&request(notes))
        .await
        .map(|_| ())
}

#[tokio::test]
async fn a_reply_that_is_empty_or_cut_short_leaves_the_saved_note() {
    let (empty, _) = MockGeneration::with_replies(&[&["<result>\n", "</result>"]]);
    for generator in [
        Arc::new(empty) as Arc<dyn GenerationProvider>,
        Arc::new(CutShort),
    ] {
        let store = saved().await;
        let before = store.note("note").unwrap();
        assert!(enhance(&store, generator, "lease\nrent").await.is_err());
        assert_eq!(store.note("note").unwrap(), before);
    }
}

#[tokio::test]
async fn a_note_keeps_its_own_earlier_text_when_the_notes_move() {
    let store = saved().await;
    let (generator, requests) = MockGeneration::with_replies(&[&["* **All:** Done."]]);
    enhance(&store, Arc::new(generator), "parking\nrent\nlease")
        .await
        .unwrap();

    let prompt = &recorded(&requests)[0].prompt;
    let item = |scribble: &str| {
        let from = prompt.find(&format!("<text>{scribble}<")).unwrap();
        prompt[from..].split("</note>").next().unwrap()
    };
    assert!(!item("parking").contains("<earlier>"), "{prompt}");
    assert!(item("rent").contains("Goes up in June."), "{prompt}");
    assert!(item("lease").contains("Ends in May."), "{prompt}");
}

/// Reads no more than one excerpt.
struct SmallModel;

#[async_trait]
impl GenerationProvider for SmallModel {
    async fn generate_stream(&self, req: GenRequest, _: &mut OnDelta<'_>) -> Result<GenResponse> {
        if req.prompt.matches(" of meeting").count() > 1 {
            let error = ProviderError::new("small", "too many tokens");
            return Err(error.prompt_too_long().into());
        }
        Ok(GenResponse {
            text: "* **Lease:** Ends in May.".into(),
            ..GenResponse::default()
        })
    }
}

#[tokio::test]
async fn a_long_meeting_is_cut_to_what_the_model_can_read() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    store.insert_source(&source("meeting", None), "h").unwrap();
    let chunks: Vec<_> = (0..12).map(|n| chunk("meeting", n, 0)).collect();
    store.insert_chunks(&chunks).unwrap();
    let request = EnhanceRequest {
        allowed_document_ids: Some(vec!["meeting".into()]),
        ..request("lease")
    };
    let pipeline = EnhancePipeline::new(store, Arc::new(AnyEmbedder), Arc::new(SmallModel));
    let outcome = pipeline.enhance(&request).await.unwrap();
    assert_eq!(outcome.relevant_excerpts.len(), 1, "what the note is about");
    assert!(outcome.uncovered_excerpts.is_empty());
}
