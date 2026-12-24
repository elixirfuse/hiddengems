//! More excerpts than the answer model can read: the weakest ones are left out (RV-44).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use hiddengems_core::Result;
use hiddengems_core::contract::{GenRequest, GenResponse, GenerationProvider, OnDelta};
use hiddengems_core::error::{Error, ProviderError};
use hiddengems_core::rag::{AnswerOptions, AnswerPipeline};
use hiddengems_core::store::Store;

mod common;

use common::{chunk, embedder, grounded, source};

/// Refuses prompts with more than `fits` excerpts, as a small local model does.
struct SmallModel {
    fits: usize,
    seen: Mutex<Vec<usize>>,
}

#[async_trait]
impl GenerationProvider for SmallModel {
    async fn generate_stream(
        &self,
        req: GenRequest,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<GenResponse> {
        let excerpts = req.prompt.matches("] (doc: ").count();
        self.seen.lock().unwrap().push(excerpts);
        if excerpts > self.fits {
            return Err(ProviderError::new("small", "prompt needs too many tokens")
                .prompt_too_long()
                .into());
        }
        let text = r#"{"best": "[doc: d0]", "weakest": "[doc: d19]"}"#;
        on_delta(text)?;
        Ok(GenResponse {
            text: text.to_owned(),
            ..GenResponse::default()
        })
    }
}

/// Twenty documents, `d0` the closest to `ask budget` and `d19` the farthest.
fn pipeline(fits: usize) -> (AnswerPipeline, Arc<SmallModel>) {
    let store = Arc::new(Store::open_in_memory().unwrap());
    for n in 0..20 {
        let id = format!("d{n}");
        store.insert_source(&source(&id, Some(&id)), &id).unwrap();
        let mut passage = chunk(&id, 0, 0);
        passage.embedding[1] = n as f32 / 10.0;
        store.insert_chunks(&[passage]).unwrap();
    }
    let model = Arc::new(SmallModel {
        fits,
        seen: Mutex::default(),
    });
    let options = AnswerOptions {
        top_k: 20,
        ..AnswerOptions::default()
    };
    let generator: Arc<dyn GenerationProvider> = model.clone();
    let pipeline = AnswerPipeline::with_options(store, Arc::new(embedder()), generator, options);
    (pipeline, model)
}

#[tokio::test]
async fn the_weakest_excerpts_are_dropped_until_the_prompt_fits() {
    let (pipeline, model) = pipeline(8);
    let answer = grounded(pipeline.answer("ask budget").await.unwrap());

    let seen = model.seen.lock().unwrap().clone();
    assert!(seen.is_sorted_by(|a, b| a > b), "{seen:?}");
    let kept = *seen.last().unwrap();
    assert!(
        (6..=8).contains(&kept),
        "most of what fits is used: {seen:?}"
    );
    // Only what the model has read counts as a source.
    let cited: Vec<_> = answer.citations.iter().map(|c| &c.document_id).collect();
    assert_eq!(cited, ["d0"]);

    let json = pipeline.answer_json("ask budget", &[]).await.unwrap();
    assert_eq!(json.unwrap()["best"], "[doc: d0]");
}

#[tokio::test]
async fn a_single_excerpt_that_does_not_fit_is_an_error() {
    let (pipeline, model) = pipeline(0);
    let error = pipeline.answer("ask budget").await.unwrap_err();
    assert!(matches!(error, Error::Provider(error) if error.prompt_too_long));
    assert_eq!(model.seen.lock().unwrap().last(), Some(&1));
}
