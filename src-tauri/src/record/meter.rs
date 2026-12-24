//! What a source delivers, for the page.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use hiddengems_audio::capture::{AudioFrame, CaptureSource, Channel};

/// The loudness the page draws, measured on the frames that are really being recorded.
#[derive(Default)]
pub(super) struct Meter {
    /// f32 bits, 0.0 to 1.0.
    pub(super) level: AtomicU32,
    heard_anything: AtomicBool,
    lost: AtomicBool,
}

impl Meter {
    pub(super) fn heard_anything(&self) -> bool {
        self.heard_anything.load(Ordering::Relaxed)
    }

    /// The source ended while others may go on.
    pub(super) fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }
}

pub(super) struct Metered {
    pub(super) source: Box<dyn CaptureSource>,
    pub(super) meter: Arc<Meter>,
}

impl CaptureSource for Metered {
    fn channel(&self) -> Channel {
        self.source.channel()
    }

    fn sample_rate(&self) -> u32 {
        self.source.sample_rate()
    }

    fn next_frame(&mut self) -> Option<hiddengems_audio::Result<AudioFrame>> {
        let frame = self.source.next_frame();
        let Some(Ok(heard)) = &frame else {
            self.meter.level.store(0, Ordering::Relaxed);
            self.meter.lost.store(true, Ordering::Relaxed);
            return frame;
        };
        self.meter
            .level
            .store(loudness(&heard.samples).to_bits(), Ordering::Relaxed);
        if heard.samples.iter().any(|sample| *sample != 0.0) {
            self.meter.heard_anything.store(true, Ordering::Relaxed);
        }
        frame
    }

    fn rest(&mut self) -> Option<hiddengems_audio::Result<AudioFrame>> {
        self.source.rest()
    }
}

/// RMS on a decibel scale: -60 dB and below is 0, -12 dB (close, loud speech) is 1.
pub(super) fn loudness(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let power = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    ((10.0 * power.max(1e-12).log10() + 60.0) / 48.0).clamp(0.0, 1.0)
}
