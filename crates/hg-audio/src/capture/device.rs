//! What the microphone and the system sound share: opening a `cpal` device for capture in the
//! format it already runs in, mixed down to mono. The callback thread feeds a bounded queue
//! that [`Reader`] drains.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample, SupportedStreamConfig};

use super::lasting::Opened;
use super::reader::{Broken, Chunk, Reader};
use super::resample::RateConverter;
use super::{Channel, TARGET_SAMPLE_RATE};
use crate::error::{CaptureError, Error, Result};

/// The human-readable device name (cpal 0.18: `description().name()`; the stable
/// `id()` becomes relevant when config persists a chosen device).
pub(super) fn device_name(device: &cpal::Device) -> std::result::Result<String, cpal::Error> {
    Ok(device.description()?.name().to_owned())
}

/// Whether this input is what an output plays. PulseAudio lists those among the microphones.
pub(super) fn is_monitor(device: &cpal::Device) -> bool {
    cfg!(target_os = "linux") && device.id().is_ok_and(|id| id.id().ends_with(".monitor"))
}

/// Capture-stream score: prefer `f32` sample formats (no conversion loss), then the
/// highest native rate. Pure so tests can pin the ordering without a device.
fn config_score(sample_format: cpal::SampleFormat, max_rate: u32) -> (u8, u32) {
    (u8::from(sample_format == cpal::SampleFormat::F32), max_rate)
}

/// Mixes one callback's interleaved samples down to mono `f32`.
type Mixer = fn(&cpal::Data, usize) -> Vec<f32>;

/// The mixer for a device sample format; `None` for formats that are not PCM (DSD).
fn mixer(format: SampleFormat) -> Option<Mixer> {
    fn mix<T: SizedSample>(data: &cpal::Data, channels: usize) -> Vec<f32>
    where
        f32: FromSample<T>,
    {
        // The stream is opened in `T::FORMAT`, so the slice is always there.
        data.as_slice::<T>()
            .unwrap_or_default()
            .chunks_exact(channels)
            .map(|frame| {
                let sum: f32 = frame.iter().map(|s| s.to_sample::<f32>()).sum();
                sum / channels as f32
            })
            .collect()
    }
    Some(match format {
        SampleFormat::I8 => mix::<i8>,
        SampleFormat::I16 => mix::<i16>,
        SampleFormat::I24 => mix::<cpal::I24>,
        SampleFormat::I32 => mix::<i32>,
        SampleFormat::I64 => mix::<i64>,
        SampleFormat::U8 => mix::<u8>,
        SampleFormat::U16 => mix::<u16>,
        SampleFormat::U24 => mix::<cpal::U24>,
        SampleFormat::U32 => mix::<u32>,
        SampleFormat::U64 => mix::<u64>,
        SampleFormat::F32 => mix::<f32>,
        SampleFormat::F64 => mix::<f64>,
        _ => return None,
    })
}

/// Whether the stream keeps running after this error (cpal documents these three as
/// notices: a glitch, an automatic reroute, a refused scheduling boost).
fn is_recoverable(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied
    )
}

/// Bounded callback queue depth (~5 seconds at typical 10 ms callback intervals).
pub(super) const QUEUE_CAPACITY: usize = 512;

/// Starts capturing from `device`. `current` is the format it runs in now, when known.
pub(super) fn open_device(
    channel: Channel,
    device: &cpal::Device,
    device_name: &str,
    current: Option<SupportedStreamConfig>,
) -> Result<Opened> {
    // The rate the device already runs at comes first: any other one would reclock it under
    // an app that is using it, such as the call being recorded. The converter takes any rate.
    let current = current.and_then(|config| Some((mixer(config.sample_format())?, config)));
    let (mix, config) = match current {
        Some(current) => current,
        None => device
            .supported_input_configs()
            .map_err(|e| capture_error(device_name, &e))?
            .filter_map(|range| Some((mixer(range.sample_format())?, range)))
            .max_by_key(|(_, range)| config_score(range.sample_format(), range.max_sample_rate()))
            .map(|(mix, range)| (mix, range.with_max_sample_rate()))
            .ok_or_else(|| CaptureError::Device {
                device: device_name.to_owned(),
                message: "no PCM input configurations offered".into(),
            })?,
    };
    let stream_config = cpal::StreamConfig {
        channels: config.channels(),
        sample_rate: config.sample_rate(),
        buffer_size: cpal::BufferSize::Default,
    };
    let channels = config.channels().max(1) as usize;

    let (tx, rx) = sync_channel::<Chunk>(QUEUE_CAPACITY);
    let broken = Broken::default();
    let dropped_frames = Arc::new(AtomicUsize::new(0));
    let recoverable_errors = Arc::new(AtomicUsize::new(0));
    let data_dropped = Arc::clone(&dropped_frames);
    let err_count = Arc::clone(&recoverable_errors);
    let stream_broken = Arc::clone(&broken);
    let stream = device
        // Opened in the device's own format: asking for `f32` anyway fails on devices
        // that only offer integer samples.
        .build_input_stream_raw(
            stream_config,
            config.sample_format(),
            move |data: &cpal::Data, _: &cpal::InputCallbackInfo| {
                if tx.try_send(Chunk::now(mix(data, channels))).is_err() {
                    data_dropped.fetch_add(1, Ordering::Relaxed);
                }
            },
            move |err: cpal::Error| {
                if is_recoverable(err.kind()) {
                    err_count.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                // The first error is the one worth reporting.
                let _ = stream_broken.set(err.to_string());
            },
            Some(Duration::from_secs(1)),
        )
        .map_err(|e| capture_error(device_name, &e))?;
    let converter = RateConverter::new(config.sample_rate())?;
    stream.play().map_err(|e| capture_error(device_name, &e))?;

    tracing::info!(
        target: "audio",
        channel = channel.label(),
        device = %device_name,
        device_rate = config.sample_rate(),
        channels,
        "capture opened, resampling to {TARGET_SAMPLE_RATE} Hz"
    );

    Ok(Opened {
        reader: Reader::new(converter, rx, broken, device_name.to_owned())
            .with_counters(dropped_frames, recoverable_errors),
        _stream: Box::new(stream),
        stale: None,
    })
}

pub(super) fn capture_error(context: &str, error: &cpal::Error) -> Error {
    Error::Capture(CaptureError::Device {
        device: context.to_owned(),
        message: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_score_prefers_f32_then_the_higher_rate() {
        assert!(
            config_score(cpal::SampleFormat::F32, 16_000)
                > config_score(cpal::SampleFormat::I16, 96_000)
        );
        assert!(
            config_score(cpal::SampleFormat::F32, 48_000)
                > config_score(cpal::SampleFormat::F32, 44_100)
        );
        assert_eq!(
            config_score(cpal::SampleFormat::I16, 48_000),
            config_score(cpal::SampleFormat::I16, 48_000)
        );
    }

    /// Runs the mixer for `T` over `samples`, as the stream callback would.
    fn mixed<T: SizedSample>(samples: &mut [T], channels: usize) -> Vec<f32> {
        // Safety: pointer, length and format all describe `samples`, which outlives `data`.
        let data = unsafe {
            cpal::Data::from_parts(samples.as_mut_ptr().cast(), samples.len(), T::FORMAT)
        };
        mixer(T::FORMAT).unwrap()(&data, channels)
    }

    #[test]
    fn integer_devices_are_converted_and_mixed_to_mono() {
        assert_eq!(mixed(&mut [0.5f32, -0.5, 1.0, 0.0], 2), [0.0, 0.5]);
        assert_eq!(mixed(&mut [i16::MIN, 0, 1 << 14], 1), [-1.0, 0.0, 0.5]);
        assert_eq!(mixed(&mut [i32::MIN, 0, 1 << 30], 1), [-1.0, 0.0, 0.5]);
        // Unsigned formats are centered on their midpoint, not on zero.
        assert_eq!(mixed(&mut [0u16, 1 << 15, 3 << 14], 1), [-1.0, 0.0, 0.5]);
        assert!(mixer(SampleFormat::DsdU8).is_none());
    }

    #[test]
    fn only_errors_that_end_the_stream_are_fatal() {
        for kind in [
            ErrorKind::Xrun,
            ErrorKind::DeviceChanged,
            ErrorKind::RealtimeDenied,
        ] {
            assert!(is_recoverable(kind), "{kind:?}");
        }
        for kind in [
            ErrorKind::DeviceNotAvailable,
            ErrorKind::StreamInvalidated,
            ErrorKind::PermissionDenied,
            ErrorKind::BackendError,
        ] {
            assert!(!is_recoverable(kind), "{kind:?}");
        }
    }
}
