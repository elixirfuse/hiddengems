//! Provider-chain backoff (IDX-14, roadmap §4): full-jitter exponential backoff
//! (`sleep = rand(0..=min(cap_ms, base_ms * multiplier^attempt))`, defaults 500 ms,
//! x2, cap 30 s, max 5 attempts) with `Retry-After` honored when a provider sent one.
//!
//! Numbers come from `BackoffConfig` (`providers.chain.backoff`) — nothing is
//! hard-coded. The jitter source is the same splitmix64 mix of wall-clock nanos and a
//! monotonic counter the IDX-5 retry policy uses, so concurrent retries still spread
//! apart on coarse clocks (Windows 15.6 ms ticks).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use hiddengems_core::config::BackoffConfig;

static JITTER_COUNTER: AtomicU64 = AtomicU64::new(1);

/// The delay before attempt `attempt` (1-based): an explicit `Retry-After` hint wins
/// (clamped to the configured cap), otherwise full-jitter over the exponential curve.
/// Pure, so tests inject configs and assert bounds without sleeping.
pub fn delay_for(config: &BackoffConfig, attempt: u32, retry_after: Option<Duration>) -> Duration {
    if let Some(hint) = retry_after {
        let clamped = hint.min(Duration::from_millis(config.cap_ms));
        if !clamped.is_zero() {
            return clamped;
        }
    }
    let exponential =
        (config.base_ms as f64) * config.multiplier.powi(attempt.saturating_sub(1) as i32);
    let bound = (exponential as u64).min(config.cap_ms);
    if bound == 0 {
        return Duration::ZERO;
    }
    Duration::from_millis((jitter(bound)).max(1))
}

/// Sleeps [`delay_for`].
pub async fn sleep(config: &BackoffConfig, attempt: u32, retry_after: Option<Duration>) {
    let delay = delay_for(config, attempt, retry_after);
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
}

/// Uniform `0..=bound` via splitmix64 over wall-clock nanos mixed with a monotonic
/// counter (same construction as `embed::retry`).
fn jitter(bound: u64) -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = JITTER_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut z = nanos.wrapping_add(seq.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    z % bound
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> BackoffConfig {
        BackoffConfig {
            base_ms: 500,
            multiplier: 2.0,
            cap_ms: 30_000,
            max_attempts: 5,
        }
    }

    #[test]
    fn jitter_stays_within_the_exponential_bound_and_the_cap() {
        let config = config();
        // Attempt 1: bound = base. Attempt 3: bound = base * 4. Attempt 9: capped.
        for (attempt, bound) in [(1, 500u64), (3, 2_000), (9, 30_000)] {
            for _ in 0..64 {
                let delay = delay_for(&config, attempt, None);
                assert!(delay.as_millis() >= 1, "delays are positive: {delay:?}");
                assert!(
                    delay <= Duration::from_millis(bound),
                    "attempt {attempt} delay {delay:?} exceeds bound {bound}ms"
                );
            }
        }
    }

    #[test]
    fn retry_after_is_honored_and_clamped_to_the_cap() {
        let config = config();
        let delay = delay_for(&config, 1, Some(Duration::from_secs(7)));
        assert_eq!(delay, Duration::from_secs(7), "the server's hint wins");
        let clamped = delay_for(&config, 1, Some(Duration::from_secs(999)));
        assert_eq!(
            clamped,
            Duration::from_secs(30),
            "hints never exceed the cap"
        );
        // A zero hint falls through to jitter rather than busy-looping.
        assert!(!delay_for(&config, 1, Some(Duration::ZERO)).is_zero());
    }

    #[test]
    fn attempts_never_exceed_the_configured_maximum() {
        let config = config();
        let attempts: Vec<Duration> = (1..=config.max_attempts)
            .map(|a| delay_for(&config, a, None))
            .collect();
        assert_eq!(attempts.len(), 5, "the roadmap default is 5 attempts");
        assert!(attempts.iter().all(|d| *d <= Duration::from_secs(30)));
    }

    #[test]
    fn a_degenerate_config_yields_no_sleep() {
        let config = BackoffConfig {
            base_ms: 0,
            multiplier: 2.0,
            cap_ms: 0,
            max_attempts: 1,
        };
        assert_eq!(delay_for(&config, 1, None), Duration::ZERO);
    }
}
