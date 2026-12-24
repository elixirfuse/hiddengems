//! Per-provider circuit breaker (IDX-14, roadmap §4): `Closed` -> `Open` after
//! `failure_threshold` consecutive failed calls -> `HalfOpen` single probe after
//! `cooldown_ms` -> `Closed` on success. Non-retryable failures never reach the
//! breaker (the chain fails over or stops without tripping it).
//!
//! Every admitted call holds an [`Admission`] with the breaker's generation, which changes
//! with every change of state. A result from an earlier generation is ignored: a call that
//! started before the breaker opened says nothing about the probe that is running now, and
//! must neither close the breaker nor free the probe's slot.
//!
//! A probe can never wedge the breaker half-open. Success closes it, a retryable failure
//! opens it again, and a call that ends without a verdict (cancelled, or a permanent
//! error) gives the slot back through [`CircuitBreaker::release`], so the next call can
//! probe.
//!
//! Time comes from `std::time::Instant`; tests inject a small `cooldown_ms` through
//! `CircuitBreakerConfig` instead of stubbing a clock.

use std::time::{Duration, Instant};

use hiddengems_core::config::CircuitBreakerConfig;

/// The breaker lifecycle states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Normal operation: every call is allowed.
    Closed,
    /// Tripped: calls are rejected until the cooldown elapses.
    Open,
    /// Cooldown elapsed: exactly one probe call is allowed through.
    HalfOpen,
}

/// Permission for one call, handed back with its result.
#[derive(Clone, Copy, Debug)]
pub struct Admission {
    generation: u64,
    /// The single trial call of a half-open breaker.
    pub probe: bool,
}

/// One provider's breaker state machine.
#[derive(Debug)]
pub struct CircuitBreaker {
    state: State,
    consecutive_failures: u32,
    opened_at: Option<Instant>,
    /// Counts state changes, so that a late result can be told from a current one.
    generation: u64,
}

impl Default for CircuitBreaker {
    fn default() -> Self {
        Self {
            state: State::Closed,
            consecutive_failures: 0,
            opened_at: None,
            generation: 0,
        }
    }
}

impl CircuitBreaker {
    /// Whether [`Self::admit`] would let a call through now. Changes nothing.
    pub fn is_ready(&self, config: &CircuitBreakerConfig) -> bool {
        match self.state {
            State::Closed => true,
            State::HalfOpen => false,
            State::Open => self.opened_at.is_some_and(|opened_at| {
                opened_at.elapsed() >= Duration::from_millis(config.cooldown_ms)
            }),
        }
    }

    /// Admits a call, if one may be made now. Leaving `Open` after the cooldown takes the
    /// one probe slot: further calls are refused until the probe has ended.
    pub fn admit(&mut self, config: &CircuitBreakerConfig) -> Option<Admission> {
        if !self.is_ready(config) {
            return None;
        }
        let probe = self.state == State::Open;
        if probe {
            self.enter(State::HalfOpen);
        }
        Some(Admission {
            generation: self.generation,
            probe,
        })
    }

    /// The state for diagnostics and tests.
    pub fn state(&self) -> State {
        self.state
    }

    /// Whether the breaker is still in the state that admitted this call.
    pub fn is_current(&self, admission: Admission) -> bool {
        self.generation == admission.generation
    }

    /// A successful call: back to `Closed` (also from a `HalfOpen` probe).
    pub fn record_success(&mut self, admission: Admission) {
        if !self.is_current(admission) {
            return;
        }
        self.consecutive_failures = 0;
        if self.state != State::Closed {
            self.enter(State::Closed);
        }
    }

    /// A call that failed for a passing reason: counts it, opens at the threshold, and
    /// opens again with a fresh cooldown after a failed probe.
    pub fn record_failure(&mut self, admission: Admission, config: &CircuitBreakerConfig) {
        if !self.is_current(admission) {
            return;
        }
        self.consecutive_failures += 1;
        if self.state == State::HalfOpen || self.consecutive_failures >= config.failure_threshold {
            self.enter(State::Open);
            self.opened_at = Some(Instant::now());
        }
    }

    /// Ends a call without a verdict. For a probe the breaker returns to an `Open` whose
    /// cooldown is already over, so the very next call probes again.
    pub fn release(&mut self, admission: Admission) {
        if self.is_current(admission) && self.state == State::HalfOpen {
            self.enter(State::Open);
        }
    }

    /// Consecutive failures since the last success (tests).
    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    fn enter(&mut self, state: State) {
        self.state = state;
        self.generation += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(threshold: u32, cooldown_ms: u64) -> CircuitBreakerConfig {
        CircuitBreakerConfig {
            failure_threshold: threshold,
            cooldown_ms,
        }
    }

    /// One admitted call that fails.
    fn fail(breaker: &mut CircuitBreaker, config: &CircuitBreakerConfig) {
        let call = breaker.admit(config).expect("admitted");
        breaker.record_failure(call, config);
    }

    #[test]
    fn opens_after_three_consecutive_failures_and_rejects_while_open() {
        let config = config(3, 60_000);
        let mut breaker = CircuitBreaker::default();
        assert_eq!(breaker.state(), State::Closed);
        fail(&mut breaker, &config);
        fail(&mut breaker, &config);
        assert_eq!(breaker.state(), State::Closed, "two failures stay closed");
        fail(&mut breaker, &config);
        assert_eq!(breaker.state(), State::Open);
        assert!(!breaker.is_ready(&config));
        assert!(breaker.admit(&config).is_none(), "rejected while open");
    }

    #[test]
    fn a_success_resets_the_consecutive_count() {
        let config = config(3, 60_000);
        let mut breaker = CircuitBreaker::default();
        fail(&mut breaker, &config);
        fail(&mut breaker, &config);
        let call = breaker.admit(&config).unwrap();
        breaker.record_success(call);
        assert_eq!(breaker.consecutive_failures(), 0);
        fail(&mut breaker, &config);
        fail(&mut breaker, &config);
        assert_eq!(breaker.state(), State::Closed, "the count restarted");
    }

    #[test]
    fn half_open_admits_a_single_probe_and_recovers_on_success() {
        let config = config(1, 30);
        let mut breaker = CircuitBreaker::default();
        fail(&mut breaker, &config); // threshold 1: opens at once
        assert_eq!(breaker.state(), State::Open);
        assert!(breaker.admit(&config).is_none(), "still cooling down");
        std::thread::sleep(Duration::from_millis(40));
        assert!(breaker.is_ready(&config));
        assert_eq!(breaker.state(), State::Open, "asking takes no slot");
        let probe = breaker.admit(&config).expect("cooldown elapsed");
        assert!(probe.probe);
        assert_eq!(breaker.state(), State::HalfOpen);
        assert!(breaker.admit(&config).is_none(), "only one probe in flight");
        breaker.record_success(probe);
        assert_eq!(breaker.state(), State::Closed);
        assert!(!breaker.admit(&config).unwrap().probe);
    }

    #[test]
    fn a_failed_probe_reopens_with_a_fresh_cooldown() {
        let config = config(1, 20);
        let mut breaker = CircuitBreaker::default();
        fail(&mut breaker, &config);
        std::thread::sleep(Duration::from_millis(30));
        fail(&mut breaker, &config);
        assert_eq!(breaker.state(), State::Open, "failed probe re-opens");
        assert!(breaker.admit(&config).is_none(), "fresh cooldown starts");
    }

    #[test]
    fn releasing_an_unresolved_probe_frees_the_slot_for_the_next_call() {
        // A cancelled probe must not wedge the breaker half-open forever.
        let config = config(1, 30);
        let mut breaker = CircuitBreaker::default();
        fail(&mut breaker, &config);
        std::thread::sleep(Duration::from_millis(40));
        let cancelled = breaker.admit(&config).expect("probe admitted");
        assert!(breaker.admit(&config).is_none(), "one probe at a time");

        breaker.release(cancelled);
        let next = breaker.admit(&config).expect("the next call can probe");
        breaker.release(cancelled);
        assert_eq!(breaker.state(), State::HalfOpen, "released only once");
        breaker.record_success(next);
        assert_eq!(breaker.state(), State::Closed);
    }

    #[test]
    fn release_outside_a_probe_changes_nothing() {
        let config = config(1, 60_000);
        let mut breaker = CircuitBreaker::default();
        let first = breaker.admit(&config).unwrap();
        breaker.release(first);
        assert_eq!(breaker.state(), State::Closed);
        breaker.record_failure(first, &config);
        breaker.release(first);
        assert_eq!(breaker.state(), State::Open);
        assert!(breaker.admit(&config).is_none(), "the cooldown still runs");
    }

    #[test]
    fn a_result_from_before_a_state_change_is_ignored() {
        let config = config(1, 20);
        let mut breaker = CircuitBreaker::default();
        let old = breaker.admit(&config).unwrap();
        fail(&mut breaker, &config);
        breaker.record_success(old);
        assert_eq!(breaker.state(), State::Open, "it does not end the cooldown");

        std::thread::sleep(Duration::from_millis(30));
        let probe = breaker.admit(&config).unwrap();
        breaker.record_success(old);
        breaker.record_failure(old, &config);
        breaker.release(old);
        assert_eq!(breaker.state(), State::HalfOpen, "the probe is untouched");
        assert!(breaker.is_current(probe));
        breaker.record_success(probe);

        breaker.record_failure(old, &config);
        assert_eq!(breaker.state(), State::Closed);
    }
}
