//! Turns what the capture callback queued into 16 kHz samples.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::resample::RateConverter;
use crate::error::{CaptureError, Error, Result};

/// How long to wait for the device before returning to the caller, who may want to stop.
pub(super) const POLL: Duration = Duration::from_millis(250);

/// Why the stream is over for good. Kept beside the queue: a full one would lose the news,
/// and the recording would stay silent to its end.
pub(super) type Broken = Arc<OnceLock<String>>;

/// What one callback delivered.
pub(super) struct Chunk {
    /// Mono, at the device rate.
    samples: Vec<f32>,
    /// When the callback ran, which is about when the last sample was heard.
    at: Instant,
}

impl Chunk {
    pub(super) fn now(samples: Vec<f32>) -> Self {
        Self {
            samples,
            at: Instant::now(),
        }
    }
}

/// The device-independent half of a live source.
pub(super) struct Reader {
    converter: RateConverter,
    rx: Receiver<Chunk>,
    /// How far this has listened: when the last chunk arrived, or when waiting ended
    /// without one. Not the present, as chunks may still be queued.
    arrived: Instant,
    broken: Broken,
    device_name: String,
    /// No more audio will come. `failure` is still to be reported.
    ended: bool,
    failure: Option<Error>,
    dropped_frames: Option<Arc<AtomicUsize>>,
    recoverable_errors: Option<Arc<AtomicUsize>>,
}

impl Reader {
    pub(super) fn new(
        converter: RateConverter,
        rx: Receiver<Chunk>,
        broken: Broken,
        device_name: String,
    ) -> Self {
        Self {
            converter,
            rx,
            arrived: Instant::now(),
            broken,
            device_name,
            ended: false,
            failure: None,
            dropped_frames: None,
            recoverable_errors: None,
        }
    }

    pub(super) fn with_counters(
        mut self,
        dropped_frames: Arc<AtomicUsize>,
        recoverable_errors: Arc<AtomicUsize>,
    ) -> Self {
        self.dropped_frames = Some(dropped_frames);
        self.recoverable_errors = Some(recoverable_errors);
        self
    }

    pub(super) fn arrived(&self) -> Instant {
        self.arrived
    }

    /// The next samples, none when the device has been silent for [`POLL`]: a stalled device
    /// must not keep a recording from being stopped. After a failure the audio received
    /// before it comes first, then the error, then `None`.
    pub(super) fn next_samples(&mut self) -> Option<Result<Vec<f32>>> {
        if let Some(dropped) = self
            .dropped_frames
            .as_ref()
            .map(|c| c.swap(0, Ordering::Relaxed))
            && dropped > 0
        {
            tracing::warn!(
                target: "audio",
                device = %self.device_name,
                dropped,
                "dropped audio callbacks (consumer fell behind)"
            );
        }
        if let Some(errs) = self
            .recoverable_errors
            .as_ref()
            .map(|c| c.swap(0, Ordering::Relaxed))
            && errs > 0
        {
            tracing::warn!(
                target: "audio",
                device = %self.device_name,
                count = errs,
                "recoverable capture errors occurred"
            );
        }
        if self.ended {
            return self.failure.take().map(Err);
        }
        // Looked at before the queue, so everything sent ahead of the failure is still in it.
        let broken = self.broken.get().cloned();
        let wait = if broken.is_some() {
            Duration::ZERO
        } else {
            POLL
        };
        let converted = match (self.rx.recv_timeout(wait), broken) {
            (Ok(chunk), _) => {
                self.arrived = chunk.at;
                self.converter.push(&chunk.samples)
            }
            (Err(_), Some(message)) => {
                let device = self.device_name.clone();
                return self.end(Some(CaptureError::Device { device, message }.into()));
            }
            (Err(RecvTimeoutError::Timeout), None) => {
                self.arrived = Instant::now();
                Ok(Vec::new())
            }
            (Err(RecvTimeoutError::Disconnected), None) => return self.end(None),
        };
        match converted {
            Ok(samples) => Some(Ok(samples)),
            Err(error) => self.end(Some(error)),
        }
    }

    /// Everything that is queued or still inside the converter. The stream is over then.
    pub(super) fn finish(&mut self) -> Result<Vec<f32>> {
        let mut samples = Vec::new();
        if std::mem::replace(&mut self.ended, true) {
            return Ok(samples);
        }
        while let Ok(chunk) = self.rx.try_recv() {
            self.arrived = chunk.at;
            samples.extend(self.converter.push(&chunk.samples)?);
        }
        samples.extend(self.converter.flush()?);
        Ok(samples)
    }

    /// Ends the stream with the audio still inside the converter.
    fn end(&mut self, failure: Option<Error>) -> Option<Result<Vec<f32>>> {
        self.ended = true;
        self.failure = failure;
        match self.converter.flush() {
            Ok(rest) if !rest.is_empty() => return Some(Ok(rest)),
            Ok(_) => {}
            // The first failure is the one worth reporting.
            Err(error) => {
                self.failure.get_or_insert(error);
            }
        }
        self.failure.take().map(Err)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Sender, channel};

    use super::*;

    fn reader() -> (Sender<Chunk>, Broken, Reader) {
        let (tx, rx) = channel();
        let converter = RateConverter::new(48_000).unwrap();
        let broken = Broken::default();
        let reader = Reader::new(converter, rx, broken.clone(), "test mic".into());
        (tx, broken, reader)
    }

    /// Reads to the end; returns the sample count and the error, if one was reported.
    fn drain(mut reader: Reader) -> (usize, Option<String>) {
        let (mut samples, mut error) = (0, None);
        while let Some(next) = reader.next_samples() {
            assert!(error.is_none(), "the error comes last");
            match next {
                Ok(next) => samples += next.len(),
                Err(e) => error = Some(e.to_string()),
            }
        }
        (samples, error)
    }

    #[test]
    fn a_device_that_delivers_nothing_yields_no_samples() {
        let (_tx, _broken, mut reader) = reader();
        assert!(reader.next_samples().unwrap().unwrap().is_empty());
    }

    #[test]
    fn a_failing_device_loses_nothing_it_had_delivered() {
        let (tx, broken, reader) = reader();
        // 100 ms, which is not a whole number of converter blocks.
        tx.send(Chunk::now(vec![0.1; 2_400])).unwrap();
        tx.send(Chunk::now(vec![0.1; 2_400])).unwrap();
        broken.set("unplugged".into()).unwrap();
        let (samples, error) = drain(reader);
        assert_eq!(samples, 1_600);
        let error = error.unwrap();
        assert!(error.contains("test mic") && error.contains("unplugged"));
    }

    #[test]
    fn stopping_delivers_what_is_queued_and_converted_by_half() {
        let (tx, _broken, mut reader) = reader();
        // 100 ms, which is not a whole number of converter blocks.
        tx.send(Chunk::now(vec![0.1; 2_400])).unwrap();
        tx.send(Chunk::now(vec![0.1; 2_400])).unwrap();
        let before = reader.next_samples().unwrap().unwrap().len();
        assert_eq!(before + reader.finish().unwrap().len(), 1_600);
        assert!(reader.finish().unwrap().is_empty());
        assert!(reader.next_samples().is_none());
    }

    #[test]
    fn a_closed_stream_ends_without_an_error() {
        let (tx, _broken, reader) = reader();
        tx.send(Chunk::now(vec![0.1; 4_800])).unwrap();
        drop(tx);
        assert_eq!(drain(reader), (1_600, None));
    }
}
