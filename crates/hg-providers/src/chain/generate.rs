//! The [`GenerationProvider`] half of [`ProviderChain`] (split from `mod.rs` to honor
//! the <=400-line rule): ordered failover under the chain's single retry budget,
//! breaker accounting through the admitted call, and the `kv` ledger write.

use async_trait::async_trait;
use hiddengems_core::contract::{GenRequest, GenResponse, GenerationProvider, OnDelta};
use hiddengems_core::error::{Error, ProviderError, Result};

use super::{Failure, ProviderChain, classify};

fn breaker_key(name: &str) -> String {
    format!("gen/{name}")
}

#[async_trait]
impl GenerationProvider for ProviderChain {
    async fn generate_stream(
        &self,
        req: GenRequest,
        on_delta: &mut OnDelta<'_>,
    ) -> Result<GenResponse> {
        if self.generators.is_empty() {
            return Err(ProviderError::new(
                "chain",
                "the provider chain has no generation provider",
            )
            .into());
        }
        let mut last_error: Option<Error> = None;

        for (index, slot) in self.generators.iter().enumerate() {
            // Admitted once for all attempts, so that they count as one call.
            let Some(call) = self.try_admit(breaker_key(&slot.name)) else {
                continue; // breaker open or probe running: next provider
            };
            let fallback_ready = || {
                self.generators[index + 1..]
                    .iter()
                    .any(|next| self.is_ready(&breaker_key(&next.name)))
            };
            for attempt in 1.. {
                match slot.provider.generate_stream(req.clone(), on_delta).await {
                    Ok(response) => {
                        call.record_success();
                        let usage = response.usage;
                        self.record_usage(&slot.name, move |ledger, name| {
                            ledger.record_gen(name, usage)
                        })
                        .await;
                        return Ok(response);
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
                "every generation provider is unavailable (circuit breakers open)",
            )
            .retryable()
            .into()
        }))
    }
}
