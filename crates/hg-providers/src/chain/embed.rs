//! The [`EmbeddingProvider`] half of [`ProviderChain`] (split from `mod.rs` to honor
//! the <=400-line rule): ordered failover with the invariant-1 model/dims guard, the
//! chain's single retry budget, breaker accounting through the admitted call, and the
//! `kv` ledger write.

use async_trait::async_trait;
use hiddengems_core::contract::{EmbedInput, EmbeddingModelId, EmbeddingProvider};
use hiddengems_core::error::{Error, ProviderError, Result};

use super::{Failure, ProviderChain, classify};

fn breaker_key(name: &str) -> String {
    format!("embed/{name}")
}

#[async_trait]
impl EmbeddingProvider for ProviderChain {
    fn id(&self) -> EmbeddingModelId {
        self.embedders
            .first()
            .map(|slot| slot.provider.id())
            .unwrap_or_else(|| "<empty provider chain>@0".to_owned())
    }

    fn dimensions(&self) -> u32 {
        self.embedders
            .first()
            .map(|slot| slot.provider.dimensions())
            .unwrap_or(0)
    }

    fn max_batch(&self) -> usize {
        // Batches must be processable by every provider on the ladder.
        self.embedders
            .iter()
            .map(|slot| slot.provider.max_batch())
            .min()
            .unwrap_or(1)
    }

    /// Pictures must be readable by every provider on the ladder, like batches.
    fn vision_capacity(&self) -> Option<u32> {
        let mut capacities = self
            .embedders
            .iter()
            .map(|slot| slot.provider.vision_capacity());
        let first = capacities.next()??;
        capacities.try_fold(first, |least, next| Some(least.min(next?)))
    }

    async fn embed(&self, inputs: &[EmbedInput]) -> Result<Vec<Vec<f32>>> {
        let Some(primary) = self.embedders.first() else {
            return Err(ProviderError::new(
                "chain",
                "the provider chain has no embedding provider",
            )
            .into());
        };
        let expected_model = primary.provider.id();
        let expected_dims = primary.provider.dimensions();
        let mut last_error: Option<Error> = None;

        for (index, slot) in self.embedders.iter().enumerate() {
            if index > 0
                && (slot.provider.id() != expected_model
                    || slot.provider.dimensions() != expected_dims)
            {
                return Err(Error::DimMismatch {
                    expected_model,
                    expected: expected_dims,
                    got_model: slot.provider.id(),
                    got: slot.provider.dimensions(),
                });
            }
            // Admitted once for all attempts, so that they count as one call.
            let Some(call) = self.try_admit(breaker_key(&slot.name)) else {
                continue; // breaker open or probe running: next provider
            };
            let fallback_ready = || {
                // A later slot in another vector space cannot stand in for this one.
                self.embedders[index + 1..]
                    .iter()
                    .take_while(|next| {
                        next.provider.id() == expected_model
                            && next.provider.dimensions() == expected_dims
                    })
                    .any(|next| self.is_ready(&breaker_key(&next.name)))
            };
            for attempt in 1.. {
                match slot.provider.embed(inputs).await {
                    Ok(vectors) => {
                        call.record_success();
                        let count = inputs.len() as u64;
                        self.record_usage(&slot.name, move |ledger, name| {
                            ledger.record_embed(name, count)
                        })
                        .await;
                        return Ok(vectors);
                    }
                    Err(error) => match classify(&error) {
                        Failure::Permanent => return Err(error),
                        Failure::Retryable(retry_after) => {
                            last_error = Some(error);
                            if !call
                                .wait_to_retry(attempt, retry_after, fallback_ready)
                                .await
                            {
                                call.record_failure();
                                break;
                            }
                        }
                    },
                }
            }
        }
        Err(last_error.unwrap_or_else(|| {
            ProviderError::new(
                "chain",
                "every embedding provider is unavailable (circuit breakers open)",
            )
            .retryable()
            .into()
        }))
    }
}
