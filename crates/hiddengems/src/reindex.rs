//! Moving the index to the configured search model.

use std::ops::ControlFlow;
use std::sync::Arc;

use hiddengems_core::contract::{EmbedInput, TaskHint};
use hiddengems_core::error::{ProviderError, Result};

use crate::{Engine, blocking};

/// The result of [`Engine::reindex`].
#[derive(Clone, Debug, PartialEq)]
pub struct Reindexed {
    /// Zero when the index already belonged to this model.
    pub passages: usize,
    /// The callback ended the run. The index is as it was.
    pub stopped: bool,
}

impl Engine {
    /// Gives every stored passage a vector from the configured search model, so that the
    /// index can be searched with it. Reads no files, and keeps the passages as they are:
    /// other `[chunking]` settings need [`Self::ingest`].
    ///
    /// All or nothing: until the last passage is done, the index belongs to its old model.
    /// `on_progress` receives how many passages are done and how many there are, and can end
    /// the run with [`ControlFlow::Break`].
    pub async fn reindex(
        &self,
        mut on_progress: impl FnMut(usize, usize) -> ControlFlow<()>,
    ) -> Result<Reindexed> {
        let embedder = self.embedder().await?;
        let model_id = embedder.provider.id();
        let passages = {
            let (store, model_id) = (Arc::clone(&self.store), model_id.clone());
            blocking(move || store.passages_to_reembed(&model_id)).await?
        };
        let total = passages.len();
        let mut vectors = Vec::with_capacity(total);
        let stopped = Reindexed {
            passages: 0,
            stopped: true,
        };
        let throttle = crate::ingest::throttle(&self.config);
        for (batch_index, batch) in passages
            .chunks(embedder.provider.max_batch().max(1))
            .enumerate()
        {
            if on_progress(vectors.len(), total).is_break() {
                self.record_usage(&embedder).await;
                return Ok(stopped);
            }
            let inputs: Vec<EmbedInput> = batch
                .iter()
                .map(|passage| EmbedInput {
                    text: Some(passage.text.clone()),
                    image: None,
                    audio: None,
                    hint: TaskHint::Document,
                    is_query: false,
                })
                .collect();
            let made = embedder.provider.embed(&inputs).await;
            // What was used is paid for, also when the run fails here.
            self.record_usage(&embedder).await;
            let made = made?;
            if made.len() != batch.len() {
                return Err(ProviderError::new(
                    embedder.chosen_name(),
                    format!("{} vectors for {} passages", made.len(), batch.len()),
                )
                .into());
            }
            vectors.extend(made);
            let wait = throttle.after_batch(batch_index, batch.len());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
        if total > 0 {
            if on_progress(total, total).is_break() {
                return Ok(stopped);
            }
            let store = Arc::clone(&self.store);
            blocking(move || store.replace_vectors(&model_id, &passages, &vectors)).await?;
        }
        Ok(Reindexed {
            passages: total,
            stopped: false,
        })
    }
}
