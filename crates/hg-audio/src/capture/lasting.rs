//! A source that outlives its device.
//!
//! Unplugging a headset, or another app changing the sample rate, ends a capture stream for
//! good. A meeting goes on, so this opens the device again and delivers silence until then:
//! what is said afterwards keeps its place on the timeline.
//!
//! System sound also has gaps while its device is fine: Windows delivers nothing as long as
//! nothing plays. A microphone can have them as well, while it is opened again or when its
//! queue is full. The timeline counts samples, so gaps are filled, or the two sides of a call
//! would drift apart.

use std::time::{Duration, Instant};

use super::reader::{POLL, Reader};
use super::{AudioFrame, CaptureSource, Channel, TARGET_SAMPLE_RATE};
use crate::error::{Error, Result};

/// Pause between two attempts. A device that changes its rate is back at once.
const RETRY: Duration = Duration::from_secs(1);
/// Without a microphone for this long, the failure is reported. A recording must not look
/// alive for an hour while it hears nothing.
const PATIENCE: Duration = Duration::from_secs(60);
/// How far system sound may lag behind the clock before silence fills the gap. Above the
/// jitter of callbacks and the converter's delay, or silence would cut into speech.
const LAG: Duration = Duration::from_millis(100);
/// The same for a microphone. It delivers all the time, so only a fault makes a real gap,
/// and silence in the middle of a word is worse than being a little early.
const MICROPHONE_LAG: Duration = Duration::from_millis(500);
/// How often to ask whether another device should be opened.
const STALE_CHECK: Duration = Duration::from_secs(1);
/// The most silence in one frame.
const LONGEST_FRAME: u64 = 10 * TARGET_SAMPLE_RATE as u64;

/// One open device. Dropping it closes the stream.
pub(super) struct Opened {
    pub(super) reader: Reader,
    /// Kept alive so the callback keeps running.
    pub(super) _stream: Box<dyn Send>,
    /// Whether the system now plays somewhere else, so that this one should be replaced.
    pub(super) stale: Option<Box<dyn FnMut() -> bool + Send>>,
}

/// Samples between two moments.
fn samples_in(time: Duration) -> u64 {
    time.as_millis() as u64 * u64::from(TARGET_SAMPLE_RATE) / 1000
}

pub(super) struct Lasting<F> {
    channel: Channel,
    open: F,
    device: Option<Opened>,
    /// Why there is no device.
    failure: Option<Error>,
    started: Instant,
    /// Samples delivered so far: the stream clock.
    emitted: u64,
    heard: Instant,
    tried: Option<Instant>,
    checked: Instant,
    /// Samples that wait for the silence before them, and when they arrived.
    held: Option<(Vec<f32>, Instant)>,
    patience: Duration,
}

impl<F: FnMut() -> Result<Opened> + Send> Lasting<F> {
    /// Fails when the device cannot be opened now: nothing is being recorded yet.
    pub(super) fn new(channel: Channel, mut open: F) -> Result<Self> {
        let device = open()?;
        let now = Instant::now();
        Ok(Self {
            channel,
            open,
            device: Some(device),
            failure: None,
            started: now,
            emitted: 0,
            heard: now,
            tried: None,
            checked: now,
            held: None,
            patience: PATIENCE,
        })
    }

    /// Counts time from `since`, when another source of the same recording started.
    pub(super) fn starting(mut self, since: Instant) -> Self {
        self.started = since;
        self
    }

    /// The silence that brings the stream clock up to the present. Measured from the start,
    /// so that time in which the device had stalled before it failed counts too.
    fn silence(&mut self) -> AudioFrame {
        let missing = samples_in(self.started.elapsed()).saturating_sub(self.emitted);
        self.frame(vec![0.0; missing.min(LONGEST_FRAME) as usize])
    }

    /// Sound at its place on the timeline: silence first where some is missing.
    fn in_time(&mut self, samples: Vec<f32>, arrived: Instant) -> AudioFrame {
        let due = samples_in(arrived.saturating_duration_since(self.started));
        let missing = due.saturating_sub(self.emitted + samples.len() as u64);
        let allowed = match self.channel {
            Channel::Microphone => MICROPHONE_LAG,
            Channel::Remote => LAG,
        };
        if missing <= samples_in(allowed) {
            return self.frame(samples);
        }
        if !samples.is_empty() {
            self.held = Some((samples, arrived));
        }
        self.frame(vec![0.0; missing.min(LONGEST_FRAME) as usize])
    }

    /// Lets go of a device the system no longer plays through.
    fn leave_stale_device(&mut self) {
        if self.checked.elapsed() < STALE_CHECK {
            return;
        }
        self.checked = Instant::now();
        let device = self.device.as_mut();
        if device
            .and_then(|device| device.stale.as_mut())
            .is_some_and(|stale| stale())
        {
            tracing::info!(target: "audio", channel = self.channel.label(), "the output device changed");
            self.device = None;
            self.tried = None;
        }
    }

    fn frame(&mut self, samples: Vec<f32>) -> AudioFrame {
        let start_ms = self.emitted * 1000 / u64::from(TARGET_SAMPLE_RATE);
        self.emitted += samples.len() as u64;
        AudioFrame {
            channel: self.channel,
            sample_rate: TARGET_SAMPLE_RATE,
            start_ms,
            samples,
        }
    }

    fn reopen(&mut self) {
        self.tried = Some(Instant::now());
        match (self.open)() {
            Ok(device) => {
                tracing::info!(target: "audio", channel = self.channel.label(), "capture continues");
                self.device = Some(device);
            }
            Err(error) => {
                tracing::debug!(target: "audio", channel = self.channel.label(), %error, "still no device");
                // The failure that ended the capture explains more than the ones after it.
                self.failure.get_or_insert(error);
            }
        }
    }
}

impl<F: FnMut() -> Result<Opened> + Send> CaptureSource for Lasting<F> {
    fn channel(&self) -> Channel {
        self.channel
    }

    fn sample_rate(&self) -> u32 {
        TARGET_SAMPLE_RATE
    }

    fn next_frame(&mut self) -> Option<Result<AudioFrame>> {
        if let Some((samples, arrived)) = self.held.take() {
            return Some(Ok(self.in_time(samples, arrived)));
        }
        self.leave_stale_device();
        // Only for system sound is silence normal; from a microphone it means a stall.
        let may_be_quiet = self.channel == Channel::Remote;
        if let Some(device) = &mut self.device {
            match device.reader.next_samples() {
                Some(Ok(samples)) => {
                    if may_be_quiet || !samples.is_empty() {
                        self.heard = Instant::now();
                        self.failure = None;
                    }
                    let arrived = device.reader.arrived();
                    return Some(Ok(self.in_time(samples, arrived)));
                }
                ended => {
                    self.device = None;
                    // The wait for another device starts now, however long this one had been
                    // quiet. Not for one that was opened again and never delivered.
                    if self.tried <= Some(self.heard) {
                        self.heard = Instant::now();
                    }
                    if let Some(Err(error)) = ended {
                        tracing::warn!(target: "audio", channel = self.channel.label(), %error, "capture interrupted");
                        self.failure.get_or_insert(error);
                    }
                }
            }
        }
        if self.heard.elapsed() >= self.patience {
            return self.failure.take().map(Err);
        }
        // After a long stall there is more to fill than one frame takes.
        let silence = self.silence();
        if silence.samples.len() as u64 == LONGEST_FRAME {
            return Some(Ok(silence));
        }
        if self.tried.is_none_or(|tried| tried.elapsed() >= RETRY) {
            self.reopen();
        } else {
            // Short enough for a recording to be stopped meanwhile.
            std::thread::sleep(POLL);
        }
        Some(Ok(silence))
    }

    fn rest(&mut self) -> Option<Result<AudioFrame>> {
        if let Some((samples, arrived)) = self.held.take() {
            return Some(Ok(self.in_time(samples, arrived)));
        }
        let mut reader = self.device.take()?.reader;
        match reader.finish() {
            Ok(samples) if samples.is_empty() => None,
            Ok(samples) => Some(Ok(self.in_time(samples, reader.arrived()))),
            Err(error) => Some(Err(error)),
        }
    }
}

#[cfg(test)]
mod tests;
