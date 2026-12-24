//! Device-rate -> 16 kHz mono resampling (AUD-1). Most devices capture at 48 kHz;
//! Silero VAD and whisper.cpp both require exactly 16 kHz, so the mic path converts
//! with rubato's synchronous FFT resampler (pure Rust, no native dependency). The
//! converter buffers incoming callback chunks until one block of about 32 ms is ready.
//!
//! The filter delays its output by half a block. The converter drops that many samples at
//! the start and feeds silence at the end, so output sample `n` is the audio at `n / 16 kHz`
//! and segment timestamps, which count samples, stay exact.

use rubato::audioadapter::Adapter;
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Resampler, WindowFunction};

use crate::capture::TARGET_SAMPLE_RATE;
use crate::error::{Error, Result};

/// Block length: exactly one Silero window (512 frames at 16 kHz) for 48 kHz devices.
///
/// The block is also the length of the anti-alias filter, so it must not be subdivided:
/// the 5 ms sub-blocks rubato picks by default removed most of the speech above 6 kHz.
const BLOCK_MS: usize = 32;

/// A mono stream converter from `from_rate` to [`TARGET_SAMPLE_RATE`]. Identity when
/// the rates already match.
pub struct RateConverter {
    inner: Option<Inner>,
    /// Device-rate samples short of a full block.
    pending: Vec<f32>,
    from_rate: u32,
    flushed: bool,
    /// Input frames consumed and output frames emitted: the flush emits the difference.
    input_total: u64,
    output_total: u64,
}

// Manual (the rubato resampler may not be `Debug`): log the rates, never samples.
impl std::fmt::Debug for RateConverter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RateConverter")
            .field("from_rate", &self.from_rate)
            .field("target_rate", &TARGET_SAMPLE_RATE)
            .field("pending", &self.pending.len())
            .field("flushed", &self.flushed)
            .finish()
    }
}

struct Inner {
    resampler: Fft<f32>,
    chunk_in: usize,
    /// Output frames of filter delay still to be dropped.
    delay: usize,
}

impl RateConverter {
    /// Builds a converter; fails on a zero rate (rubato's own validation).
    pub fn new(from_rate: u32) -> Result<Self> {
        if from_rate == 0 {
            return Err(Error::config(
                "audio.capture",
                "device sample rate must be positive",
            ));
        }
        let inner = if from_rate == TARGET_SAMPLE_RATE {
            None
        } else {
            let from = from_rate as usize;
            // `Both` rounds the block up to a whole number of FFT blocks, so every block
            // comes out complete and the resampler never holds input back.
            let resampler = Fft::<f32>::new_custom(
                from,
                TARGET_SAMPLE_RATE as usize,
                (from * BLOCK_MS / 1000).max(1),
                1,
                1,
                WindowFunction::BlackmanHarris2,
                FixedSync::Both,
            )
            .map_err(|e| Error::config("audio.capture", format!("resampler: {e}")))?;
            Some(Inner {
                chunk_in: resampler.input_frames_next(),
                delay: resampler.output_delay(),
                resampler,
            })
        };
        Ok(Self {
            inner,
            pending: Vec::new(),
            from_rate,
            flushed: false,
            input_total: 0,
            output_total: 0,
        })
    }

    /// The device rate this converter consumes.
    pub fn from_rate(&self) -> u32 {
        self.from_rate
    }

    /// Converts one batch of device-rate samples to 16 kHz. Call with arbitrary chunk
    /// sizes; output is emitted in whole converted blocks.
    pub fn push(&mut self, samples: &[f32]) -> Result<Vec<f32>> {
        if self.flushed {
            return Err(Error::config(
                "audio.capture",
                "converter already flushed (stream restart needs a new RateConverter)",
            ));
        }
        let Some(inner) = self.inner.as_mut() else {
            return Ok(samples.to_vec());
        };
        self.input_total += samples.len() as u64;
        self.pending.extend_from_slice(samples);
        let mut out = Vec::new();
        while self.pending.len() >= inner.chunk_in {
            let block = self.pending.drain(..inner.chunk_in).collect();
            out.extend(inner.convert(block)?);
        }
        self.output_total += out.len() as u64;
        Ok(out)
    }

    /// Drains the converter at end of stream: pads with silence until everything received
    /// has come out, then trims to the exact projected length
    /// (`input_total * target / from`). The converter is spent afterwards (a new
    /// stream builds a new converter).
    pub fn flush(&mut self) -> Result<Vec<f32>> {
        if self.flushed {
            return Ok(Vec::new());
        }
        self.flushed = true;
        let Some(inner) = self.inner.as_mut() else {
            return Ok(Vec::new());
        };
        let expected = self.input_total * u64::from(TARGET_SAMPLE_RATE) / u64::from(self.from_rate);
        let missing = expected.saturating_sub(self.output_total) as usize;
        let mut out = Vec::new();
        while out.len() < missing {
            let mut block = std::mem::take(&mut self.pending);
            block.resize(inner.chunk_in, 0.0);
            out.extend(inner.convert(block)?);
        }
        out.truncate(missing);
        Ok(out)
    }
}

impl Inner {
    /// Converts one full block, minus whatever filter delay is left to drop.
    fn convert(&mut self, block: Vec<f32>) -> Result<Vec<f32>> {
        let frames = block.len();
        let channels = vec![block];
        let adapter = SequentialSliceOfVecs::new(&channels, 1, frames)
            .map_err(|e| Error::config("audio.capture", format!("resampler input: {e}")))?;
        let produced = self
            .resampler
            .process(&adapter, None)
            .map_err(|e| Error::config("audio.capture", format!("resampler: {e}")))?;
        // `InterleavedOwned` is mono here; read the single channel back out.
        let skip = self.delay.min(produced.frames());
        self.delay -= skip;
        Ok((skip..produced.frames())
            .map(|frame| produced.read_sample(0, frame).unwrap_or(0.0))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RMS and zero-crossing count of a buffer (the sanity metrics the acceptance
    /// asks for instead of exact samples).
    fn rms(samples: &[f32]) -> f32 {
        (samples
            .iter()
            .map(|s| (*s as f64) * (*s as f64))
            .sum::<f64>()
            / samples.len().max(1) as f64)
            .sqrt() as f32
    }

    fn zero_crossings(samples: &[f32]) -> usize {
        samples
            .windows(2)
            .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
            .count()
    }

    /// Generates `ms` of a `hz` tone at `rate`.
    fn tone(ms: u64, hz: f32, rate: u32) -> Vec<f32> {
        let step = 2.0 * std::f64::consts::PI * f64::from(hz) / f64::from(rate);
        (0..(ms * rate as u64 / 1000) as usize)
            .map(|i| (0.25 * (step * i as f64).sin()) as f32)
            .collect()
    }

    #[test]
    fn identity_rate_passes_samples_through() {
        let mut converter = RateConverter::new(16_000).unwrap();
        let out = converter.push(&[0.5; 512]).unwrap();
        assert_eq!(out, vec![0.5; 512]);
        assert_eq!(converter.flush().unwrap().len(), 0);
    }

    #[test]
    fn a_48khz_tone_survives_the_downsample_to_16khz() {
        // 500 ms of a 220 Hz tone at 48 kHz, what most devices capture at.
        let input = tone(500, 220.0, 48_000);
        let mut converter = RateConverter::new(48_000).unwrap();
        let mut out = converter.push(&input).unwrap();
        out.extend(converter.flush().unwrap());
        assert_eq!(out.len(), 8_000, "500 ms at 16 kHz");

        // The tone content survives: 220 Hz over 500 ms -> ~110 positive-going
        // crossings.
        let crossings = zero_crossings(&out);
        assert!(
            (90..=130).contains(&crossings),
            "220 Hz keeps ~110 crossings, got {crossings}"
        );
        let power = rms(&out);
        assert!(
            (0.12..=0.22).contains(&power),
            "0.25-amplitude tone keeps most RMS, got {power}"
        );
        // No DC blowups or non-finite values from the conversion.
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 0.5));
    }

    #[test]
    fn push_tolerates_arbitrary_chunk_sizes() {
        let input = tone(100, 330.0, 48_000);
        let mut converter = RateConverter::new(48_000).unwrap();
        let mut out = Vec::new();
        for chunk in input.chunks(97) {
            out.extend(converter.push(chunk).unwrap());
        }
        out.extend(converter.flush().unwrap());
        assert_eq!(out.len(), 1_600, "100 ms at 16 kHz");
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn push_after_flush_is_a_caller_error() {
        let mut converter = RateConverter::new(48_000).unwrap();
        let _ = converter.flush().unwrap();
        assert!(converter.push(&[0.0; 16]).is_err());
    }

    #[test]
    fn a_zero_rate_is_rejected() {
        let err = RateConverter::new(0).unwrap_err();
        assert!(err.to_string().contains("audio.capture"), "{err}");
    }

    /// Converts all of `input` in one go, flush included.
    fn converted(input: &[f32], rate: u32) -> Vec<f32> {
        let mut converter = RateConverter::new(rate).unwrap();
        let mut out = converter.push(input).unwrap();
        out.extend(converter.flush().unwrap());
        out
    }

    #[test]
    fn speech_frequencies_pass_and_higher_ones_do_not_fold_back() {
        let level =
            |hz| rms(&converted(&tone(500, hz, 48_000), 48_000)) / rms(&tone(500, hz, 48_000));
        assert!(level(7_000.0) > 0.9, "7 kHz kept: {}", level(7_000.0));
        assert!(level(9_000.0) < 0.01, "9 kHz removed: {}", level(9_000.0));
    }

    /// Timestamps count samples, so the filter delay must not shift the audio, and the
    /// last block must not stay inside the resampler.
    #[test]
    fn the_output_is_aligned_with_the_input_to_its_very_end() {
        for rate in [48_000, 44_100, 8_000] {
            for at_ms in [500, 995] {
                let mut input = vec![0.0; rate as usize];
                input[(at_ms * rate / 1000) as usize] = 1.0;
                let out = converted(&input, rate);
                assert_eq!(out.len(), 16_000, "{rate} Hz");
                let loudest = (0..out.len())
                    .max_by(|a, b| out[*a].abs().total_cmp(&out[*b].abs()))
                    .unwrap();
                let expected = (at_ms * 16) as usize;
                assert!(
                    out[loudest] > 0.05 && loudest.abs_diff(expected) <= 1,
                    "{rate} Hz: {} at {loudest}, expected at {expected}",
                    out[loudest]
                );
            }
        }
    }
}
