//! The embedding throttler (IDX-7): bulk embedding pauses under sustained load so the
//! machine cools down.
//!
//! The [`ThrottlePolicy`] trait is the seam: the pipeline calls [`ThrottlePolicy::
//! after_batch`] after every completed embedding batch and awaits the returned pause
//! on the async clock ([`pause`]; production default: [`CooldownPolicy`], configured
//! by `hiddengems.toml` `[indexing]`), or nothing ([`NoThrottle`], what tests inject
//! so the suite never sleeps). Policies must not sleep on their calling thread — the
//! pipeline runs on async workers, so a blocking cooldown would wedge a whole
//! executor (concurrency follow-up).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::config::IndexingConfig;

/// Decides what happens between embedding batches of a bulk indexing run.
pub trait ThrottlePolicy: Send + Sync {
    /// Called after each completed batch. `batch_index` is 0-based within its document, so
    /// the first batch reports 0; `batch_size` is the number of inputs it embedded. Returns how long
    /// the pipeline must pause before the next batch (`Duration::ZERO` for none); the
    /// pause is awaited, never slept off.
    fn after_batch(&self, batch_index: usize, batch_size: usize) -> Duration;
}

/// The production policy: after `batches_before_cooldown` consecutive batches, pause for
/// `cooldown`. Both numbers come from config (`[indexing]`); nothing hard-codes them. Batches
/// count across documents: a folder of short files is a long run of one-batch documents.
#[derive(Debug)]
pub struct CooldownPolicy {
    batches_before_cooldown: u32,
    cooldown: Duration,
    batches: AtomicUsize,
}

impl CooldownPolicy {
    /// Builds the policy from the `[indexing]` config section.
    pub fn from_config(config: &IndexingConfig) -> Self {
        Self {
            batches_before_cooldown: config.batches_before_cooldown,
            cooldown: Duration::from_millis(config.cooldown_ms),
            batches: AtomicUsize::new(0),
        }
    }

    /// Whether batch `batch_index` (0-based, over the whole run) triggers a pause.
    pub fn pauses_after(&self, batch_index: usize) -> bool {
        (batch_index as u64 + 1).is_multiple_of(self.batches_before_cooldown.max(1) as u64)
    }
}

impl ThrottlePolicy for CooldownPolicy {
    fn after_batch(&self, _batch_index: usize, _batch_size: usize) -> Duration {
        let batch_index = self.batches.fetch_add(1, Ordering::Relaxed);
        if self.pauses_after(batch_index) {
            tracing::info!(
                target: "index",
                batch = batch_index + 1,
                pause_ms = self.cooldown.as_millis() as u64,
                "Pausing between batches to keep the computer cool ({} ms)",
                self.cooldown.as_millis()
            );
            return self.cooldown;
        }
        Duration::ZERO
    }
}

/// A policy that never pauses: the default for tests and single-document runs.
#[derive(Debug, Default)]
pub struct NoThrottle;

impl ThrottlePolicy for NoThrottle {
    fn after_batch(&self, _batch_index: usize, _batch_size: usize) -> Duration {
        Duration::ZERO
    }
}

/// Awaits a throttle pause on the async clock (tokio timers). Zero pauses return at
/// once. The single place the pipeline spends a cooldown, so `tokio::time::pause`-based
/// tests stay deterministic and no executor thread ever blocks in a sleep. (not in
/// spec 20)
pub(crate) async fn pause(cooldown: Duration) {
    if !cooldown.is_zero() {
        tokio::time::sleep(cooldown).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooldown_policy_pauses_every_nth_batch() {
        let policy = CooldownPolicy::from_config(&IndexingConfig {
            batches_before_cooldown: 3,
            cooldown_ms: 2500,
            ..IndexingConfig::default()
        });
        assert!(!policy.pauses_after(0));
        assert!(!policy.pauses_after(1));
        assert!(policy.pauses_after(2));
        assert!(!policy.pauses_after(3));
        assert!(policy.pauses_after(5));
    }

    #[test]
    fn config_defaults_give_the_cooling_pause() {
        let policy = CooldownPolicy::from_config(&IndexingConfig::default());
        assert_eq!(policy.cooldown, Duration::from_millis(2500));
        assert_eq!(policy.batches_before_cooldown, 4);
    }

    #[test]
    fn a_degenerate_config_still_pauses_eventually() {
        let policy = CooldownPolicy::from_config(&IndexingConfig {
            batches_before_cooldown: 0,
            cooldown_ms: 1,
            ..IndexingConfig::default()
        });
        assert!(policy.pauses_after(0), "max(1) keeps the modulo safe");
    }

    #[test]
    fn the_policy_reports_pauses_instead_of_sleeping() {
        let policy = CooldownPolicy::from_config(&IndexingConfig {
            batches_before_cooldown: 2,
            cooldown_ms: 1_500,
            ..IndexingConfig::default()
        });
        // The pipeline awaits what comes back; a pause is data, never a blocked thread
        // (concurrency follow-up).
        assert_eq!(policy.after_batch(0, 1), Duration::ZERO);
        assert_eq!(policy.after_batch(1, 1), Duration::from_millis(1_500));
        assert_eq!(NoThrottle.after_batch(9, 9), Duration::ZERO);
    }
}
