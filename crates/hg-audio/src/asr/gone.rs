//! A server that does not answer costs its whole timeout each time it is asked.

use std::sync::atomic::{AtomicU32, Ordering};

use async_trait::async_trait;

use super::{AsrProvider, TranscriptSegment};
use crate::error::{AsrError, Error, Result};

/// One miss can be the fault of the audio, and must not keep what comes after it waiting for
/// ever. Two different pieces in a row mean the server.
const MISSES: u32 = 2;

/// Passes audio on until the server behind it has not answered twice in a row. After that,
/// everything fails at once. For [`recover`](crate::session::recover): use one for all
/// meetings.
pub struct UntilGone<'a> {
    asr: &'a dyn AsrProvider,
    missed: AtomicU32,
}

impl<'a> UntilGone<'a> {
    pub fn new(asr: &'a dyn AsrProvider) -> Self {
        Self {
            asr,
            missed: AtomicU32::new(0),
        }
    }
}

#[async_trait]
impl AsrProvider for UntilGone<'_> {
    fn id(&self) -> String {
        self.asr.id()
    }

    fn is_local(&self) -> bool {
        self.asr.is_local()
    }

    async fn transcribe(
        &self,
        pcm: &[f32],
        sample_rate: u32,
        lang_hint: Option<&str>,
    ) -> Result<Vec<TranscriptSegment>> {
        if self.missed.load(Ordering::Relaxed) >= MISSES {
            let message = "not tried, because the server did not answer before";
            return Err(AsrError::Runtime(message.into()).into());
        }
        let heard = self.asr.transcribe(pcm, sample_rate, lang_hint).await;
        if matches!(heard, Err(Error::Asr(AsrError::Unreachable { .. }))) {
            self.missed.fetch_add(1, Ordering::Relaxed);
        } else {
            self.missed.store(0, Ordering::Relaxed);
        }
        heard
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// `true` answers, `false` does not.
    struct Server(Mutex<Vec<bool>>);

    #[async_trait]
    impl AsrProvider for Server {
        fn id(&self) -> String {
            "server".into()
        }
        fn is_local(&self) -> bool {
            false
        }
        async fn transcribe(
            &self,
            _pcm: &[f32],
            _sample_rate: u32,
            _lang_hint: Option<&str>,
        ) -> Result<Vec<TranscriptSegment>> {
            if self.0.lock().unwrap().remove(0) {
                return Ok(Vec::new());
            }
            Err(AsrError::Unreachable {
                server: "host:1".into(),
                message: "timed out".into(),
            }
            .into())
        }
    }

    #[tokio::test]
    async fn only_two_misses_in_a_row_mean_that_the_server_is_gone() {
        let server = Server(Mutex::new(vec![false, true, false, false, true]));
        let asr = UntilGone::new(&server);
        assert!(!asr.is_local() && asr.id() == "server");
        let mut worked = Vec::new();
        for _ in 0..6 {
            worked.push(asr.transcribe(&[], 16_000, None).await.is_ok());
        }
        assert_eq!(worked, [false, true, false, false, false, false]);
        assert_eq!(server.0.lock().unwrap().len(), 1, "it was asked four times");
    }
}
