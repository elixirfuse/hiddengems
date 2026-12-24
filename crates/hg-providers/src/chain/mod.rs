//! `ProviderChain` (IDX-14, roadmap §4): ordered providers tried in turn, implementing
//! **both** [`EmbeddingProvider`] and [`GenerationProvider`], with per-provider circuit
//! breakers, full-jitter backoff, and a `kv` usage ledger.
//!
//! The chain owns the SINGLE retry budget (a review finding: provider-internal retries
//! multiplied with the chain's, turning two attempts into four HTTP 503 responses).
//! Individual providers make exactly one attempt per call and only classify their
//! errors (`ProviderError::retryable` + `retry_after`); every entry point that needs
//! retries goes through a chain — bare providers are wrapped in a one-slot chain by
//! the CLI's provider builders (see `hg-cli/src/embedder.rs`), so indexing and queries
//! get the same budget semantics as failover.
//!
//! Error classification (roadmap §4):
//! - **Non-retryable** (`4xx` auth/bad-request shape, `Error::DimMismatch`, config
//!   errors): the call fails immediately — no retry on the same provider, no failover,
//!   no breaker trip.
//! - **Retryable** (`429` with `Retry-After`, `5xx`, transport): retried on the same
//!   provider with [`backoff`] up to `BackoffConfig::max_attempts`; then the chain moves
//!   to the next provider. When every attempt is exhausted, the LAST error is surfaced,
//!   so its `Retry-After` hint survives to the caller. Nothing sleeps after a provider's
//!   last attempt, and a `Retry-After` is not waited out while another provider is ready
//!   to answer: the chain moves on at once.
//!
//! The breaker counts calls, not attempts: a provider gets its whole retry budget, and
//! only giving up on it is one failure. A half-open probe is a single attempt.
//!
//! Invariant-1 failover guard: embedding failover is allowed only to a provider with
//! the same model ID and dimensions. Otherwise returned vectors would be
//! mislabeled with the primary model ID. Generation failover is unconstrained.
//!
//! Fault-injection acceptance tests live in `tests/chain_failover.rs`; the exact
//! wire-level attempt counts for 429/503 in `tests/chain_retry.rs`.

mod embed;
mod generate;

pub mod backoff;
pub mod breaker;
pub mod ledger;
pub(crate) mod log;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use hiddengems_core::config::{BackoffConfig, CircuitBreakerConfig};
use hiddengems_core::contract::{EmbeddingProvider, GenerationProvider};
use hiddengems_core::error::{Error, Result};

/// One ordered embedding slot.
struct EmbedSlot {
    name: String,
    provider: Arc<dyn EmbeddingProvider>,
}

/// One ordered generation slot.
struct GenSlot {
    name: String,
    provider: Arc<dyn GenerationProvider>,
}

/// The ordered provider chain with breakers, backoff and ledger.
pub struct ProviderChain {
    embedders: Vec<EmbedSlot>,
    generators: Vec<GenSlot>,
    backoff: BackoffConfig,
    breaker_config: CircuitBreakerConfig,
    breakers: Mutex<HashMap<String, breaker::CircuitBreaker>>,
    ledger: Option<Arc<ledger::UsageLedger>>,
}

impl Default for ProviderChain {
    fn default() -> Self {
        Self {
            embedders: Vec::new(),
            generators: Vec::new(),
            backoff: BackoffConfig::default(),
            breaker_config: CircuitBreakerConfig::default(),
            breakers: Mutex::new(HashMap::new()),
            ledger: None,
        }
    }
}

/// How the chain treats a provider failure.
enum Failure {
    /// Transient: backoff, retry, then fail over; counts toward the breaker.
    Retryable(Option<Duration>),
    /// Permanent: surface at once, breaker untouched.
    Permanent,
}

fn classify(error: &Error) -> Failure {
    match error {
        Error::DimMismatch { .. } => Failure::Permanent,
        Error::Provider(provider_error) if provider_error.retryable => {
            Failure::Retryable(provider_error.retry_after)
        }
        _ => Failure::Permanent,
    }
}

impl ProviderChain {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends an embedding provider (chain order = failover order).
    pub fn embedder(
        mut self,
        name: impl Into<String>,
        provider: Arc<dyn EmbeddingProvider>,
    ) -> Self {
        self.embedders.push(EmbedSlot {
            name: name.into(),
            provider,
        });
        self
    }

    /// Appends a generation provider (chain order = failover order).
    pub fn generator(
        mut self,
        name: impl Into<String>,
        provider: Arc<dyn GenerationProvider>,
    ) -> Self {
        self.generators.push(GenSlot {
            name: name.into(),
            provider,
        });
        self
    }

    /// Overrides the backoff (defaults come from config).
    pub fn with_backoff(mut self, backoff: BackoffConfig) -> Self {
        self.backoff = backoff;
        self
    }

    /// Overrides the breaker thresholds (defaults come from config).
    pub fn with_breaker_config(mut self, config: CircuitBreakerConfig) -> Self {
        self.breaker_config = config;
        self
    }

    /// Attaches the `kv` usage ledger.
    pub fn with_ledger(mut self, ledger: Arc<ledger::UsageLedger>) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// Embedding provider names in failover order.
    pub fn embedder_names(&self) -> Vec<&str> {
        self.embedders
            .iter()
            .map(|slot| slot.name.as_str())
            .collect()
    }

    /// Generation provider names in failover order.
    pub fn generator_names(&self) -> Vec<&str> {
        self.generators
            .iter()
            .map(|slot| slot.name.as_str())
            .collect()
    }

    /// How many generation providers the chain holds.
    pub fn generators_len(&self) -> usize {
        self.generators.len()
    }

    fn breakers(&self) -> MutexGuard<'_, HashMap<String, breaker::CircuitBreaker>> {
        // Poison-tolerant like the store: a panicking holder must not wedge the chain.
        self.breakers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Writes usage to the ledger, when there is one. The answer is finished (and maybe
    /// printed) by then, so a busy or broken store costs the count, not the answer. The store
    /// can be busy for seconds, so this runs off the async threads.
    async fn record_usage(
        &self,
        provider: &str,
        write: impl FnOnce(&ledger::UsageLedger, &str) -> Result<()> + Send + 'static,
    ) {
        let Some(ledger) = self.ledger.clone() else {
            return;
        };
        let name = provider.to_owned();
        let written = tokio::task::spawn_blocking(move || write(&ledger, &name)).await;
        let problem = match written {
            Ok(Ok(())) => return,
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        log::warn(&format!(
            "usage of `{provider}` was not recorded: {problem}"
        ));
    }

    /// Runs `change` on `key`'s breaker.
    fn with_breaker<T>(
        &self,
        key: &str,
        change: impl FnOnce(&mut breaker::CircuitBreaker) -> T,
    ) -> T {
        change(self.breakers().entry(key.to_owned()).or_default())
    }

    /// Whether `key`'s breaker would let a call through right now.
    fn is_ready(&self, key: &str) -> bool {
        self.with_breaker(key, |breaker| breaker.is_ready(&self.breaker_config))
    }

    /// Admits one call, with its whole retry budget, if `key`'s breaker allows it now.
    fn try_admit(&self, key: String) -> Option<AdmittedCall<'_>> {
        let admission = self.with_breaker(&key, |breaker| breaker.admit(&self.breaker_config))?;
        Some(AdmittedCall {
            chain: self,
            key,
            admission,
        })
    }
}

/// One call on one provider, retries included. It reports a single result to the breaker.
/// A drop without one (a cancelled future, or a permanent error, which says nothing about
/// availability) frees a half-open probe slot, so the next call can probe again.
struct AdmittedCall<'a> {
    chain: &'a ProviderChain,
    key: String,
    admission: breaker::Admission,
}

impl AdmittedCall<'_> {
    fn record_success(self) {
        self.chain
            .with_breaker(&self.key, |b| b.record_success(self.admission));
    }

    /// Reports that the chain gave up on this provider.
    fn record_failure(self) {
        self.chain.with_breaker(&self.key, |b| {
            b.record_failure(self.admission, &self.chain.breaker_config)
        });
    }

    /// Waits before the next attempt. Returns `false`, without waiting, when this provider
    /// should be given up on instead. `fallback_ready` says whether another provider could
    /// take the call now.
    async fn wait_to_retry(
        &self,
        attempt: u32,
        retry_after: Option<Duration>,
        fallback_ready: impl FnOnce() -> bool,
    ) -> bool {
        // Another call may have opened the breaker, also during the sleep.
        let still_admitted = || {
            self.chain
                .with_breaker(&self.key, |b| b.is_current(self.admission))
        };
        if self.admission.probe
            || attempt >= self.chain.backoff.max_attempts
            || !still_admitted()
            || (retry_after.is_some() && fallback_ready())
        {
            return false;
        }
        backoff::sleep(&self.chain.backoff, attempt, retry_after).await;
        still_admitted()
    }
}

impl Drop for AdmittedCall<'_> {
    fn drop(&mut self) {
        // Does nothing after a recorded result that ended the probe.
        self.chain
            .with_breaker(&self.key, |b| b.release(self.admission));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hiddengems_core::error::ProviderError;

    #[test]
    fn classification_matches_the_roadmap_matrix() {
        let dim = Error::DimMismatch {
            expected_model: "a@8".into(),
            expected: 8,
            got_model: "b@4".into(),
            got: 4,
        };
        assert!(matches!(classify(&dim), Failure::Permanent));

        let retryable = Error::Provider(ProviderError::new("x", "429").retryable());
        assert!(matches!(classify(&retryable), Failure::Retryable(None)));

        let hinted = Error::Provider(
            ProviderError::new("x", "429")
                .retryable()
                .with_retry_after(Duration::from_secs(3)),
        );
        assert!(matches!(classify(&hinted), Failure::Retryable(Some(_))));

        let permanent = Error::Provider(ProviderError::new("x", "401 unauthorized"));
        assert!(matches!(classify(&permanent), Failure::Permanent));

        assert!(matches!(
            classify(&Error::Config {
                key: "k".into(),
                message: "m".into()
            }),
            Failure::Permanent
        ));
    }

    #[test]
    fn an_empty_chain_reports_itself_and_refuses_work() {
        let chain = ProviderChain::new();
        assert_eq!(chain.id(), "<empty provider chain>@0");
        assert_eq!(chain.dimensions(), 0);
        assert_eq!(chain.max_batch(), 1);
        assert!(chain.embedder_names().is_empty());
        assert!(chain.generator_names().is_empty());
    }
}
