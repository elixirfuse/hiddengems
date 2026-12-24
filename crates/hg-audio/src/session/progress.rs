//! Whether what is said is being written down, for whoever shows a running recording. The
//! errors on the summary only come out when it is over, which is too late to act on them.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::error::Error;

/// A segment takes up to 30 s to say and a working transcriber less than that to write. A
/// server that hangs only counts as failed after its last timeout, minutes later.
pub const LATE_AFTER: Duration = Duration::from_secs(30);

/// Why there is no text right now. The recording itself goes on.
#[derive(Clone, Debug)]
pub enum Trouble {
    /// The latest speech could not be transcribed.
    Failing {
        error: Arc<Error>,
        /// Its audio is on disk and can be transcribed later. Otherwise it is lost.
        audio_kept: bool,
    },
    /// Speech has been waiting for longer than [`LATE_AFTER`].
    Late,
}

/// Read it from anywhere while [`RecordingSession::run`](super::RecordingSession::run) works.
#[derive(Debug, Default)]
pub struct Progress(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    /// Of the latest segment. One that works clears it.
    failure: Option<(Arc<Error>, bool)>,
    /// When the segment that is next to get its text was complete.
    waiting_since: Option<Instant>,
}

impl Progress {
    pub fn trouble(&self) -> Option<Trouble> {
        let failure = self.state().failure.clone();
        match failure {
            Some((error, audio_kept)) => Some(Trouble::Failing { error, audio_kept }),
            None => (self.behind() > LATE_AFTER).then_some(Trouble::Late),
        }
    }

    /// How long the oldest speech without an attempt has been waiting.
    pub fn behind(&self) -> Duration {
        let since = self.state().waiting_since;
        since.map_or(Duration::ZERO, |since| since.elapsed())
    }

    pub(super) fn begin(&self, complete_since: Instant) {
        self.state().waiting_since = Some(complete_since);
    }

    pub(super) fn wrote(&self) {
        self.state().failure = None;
    }

    pub(super) fn failed(&self, error: Error, audio_kept: bool) {
        self.state().failure = Some((Arc::new(error), audio_kept));
    }

    pub(super) fn caught_up(&self) {
        self.state().waiting_since = None;
    }

    /// Nothing is left half done under the lock, so a panic elsewhere does not matter.
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_says_more_than_a_delay_and_a_success_clears_it() {
        let progress = Progress::default();
        assert!(progress.trouble().is_none());
        // `Instant` cannot go below the start of the computer on every system.
        let Some(long_ago) = Instant::now().checked_sub(LATE_AFTER + Duration::from_secs(1)) else {
            return;
        };
        progress.begin(Instant::now());
        assert!(progress.trouble().is_none(), "just said");
        progress.begin(long_ago);
        assert!(matches!(progress.trouble(), Some(Trouble::Late)));

        progress.failed(Error::config("a", "b"), true);
        assert!(matches!(
            progress.trouble(),
            Some(Trouble::Failing {
                audio_kept: true,
                ..
            })
        ));
        progress.wrote();
        assert!(matches!(progress.trouble(), Some(Trouble::Late)));
        progress.caught_up();
        assert!(progress.trouble().is_none());
    }
}
