//! The microphone backend (AUD-1, feature `capture`): `cpal` default input device (or
//! a case-insensitive device-name substring from `audio.device`). [`super::device`] turns it
//! into 16 kHz mono, and [`Lasting`] opens it again when it fails.
//!
//! Device-free tests never construct a stream; the live path is `#[ignore]`-gated behind `HG_LIVE_AUDIO_TESTS=1`.

use cpal::traits::{DeviceTrait, HostTrait};

use super::device::{capture_error, device_name, is_monitor, open_device};
use super::lasting::{Lasting, Opened};
use super::{CaptureSource, Channel};
use crate::error::{CaptureError, Result};

/// One input device as [`list_input_devices`] reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    /// The OS default input device (what an empty `audio.device` selects).
    pub is_default: bool,
}

/// Lists input devices, default first (AUD-1's enumeration; `--list-devices` in the
/// CLI renders this in A3).
pub fn list_input_devices() -> Result<Vec<DeviceInfo>> {
    let host = cpal::default_host();
    let default_name = host
        .default_input_device()
        .and_then(|device| device_name(&device).ok());
    let mut devices = Vec::new();
    for device in host
        .input_devices()
        .map_err(|e| capture_error("device enumeration", &e))?
        .filter(|device| !is_monitor(device))
    {
        let Ok(name) = device_name(&device) else {
            continue;
        };
        devices.push(DeviceInfo {
            is_default: default_name.as_deref() == Some(name.as_str()),
            name,
        });
    }
    devices.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));
    Ok(devices)
}

/// Opens the microphone. `Some(pattern)` matches a case-insensitive substring of the
/// device name (config `audio.device`); `None` takes the OS default.
///
/// When the device fails later (unplugged, its sample rate changed), the source opens the
/// same choice again, which for the default can be another device. Until then it is silent.
/// It reports the failure only when none could be opened for a while.
pub fn open(device_spec: Option<&str>) -> Result<Box<dyn CaptureSource>> {
    let spec = device_spec.map(str::to_owned);
    Ok(Box::new(Lasting::new(Channel::Microphone, move || {
        open_stream(spec.as_deref())
    })?))
}

fn open_stream(device_spec: Option<&str>) -> Result<Opened> {
    let host = cpal::default_host();
    let (device, device_name) = match device_spec.filter(|spec| !spec.trim().is_empty()) {
        None => {
            let device = host
                .default_input_device()
                .ok_or(CaptureError::NoInputDevice)?;
            let name = device_name(&device).map_err(|e| capture_error("default device", &e))?;
            (device, name)
        }
        Some(pattern) => {
            let default_name = host
                .default_input_device()
                .and_then(|device| device_name(&device).ok());
            let mut candidates: Vec<(cpal::Device, String, bool)> = host
                .input_devices()
                .map_err(|e| capture_error("device enumeration", &e))?
                .filter(|device| !is_monitor(device))
                .filter_map(|device| {
                    let name = device_name(&device).ok()?;
                    let is_default = default_name.as_deref() == Some(name.as_str());
                    Some((device, name, is_default))
                })
                .collect();
            candidates.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)));
            let needle = pattern.to_lowercase();
            let pos = candidates
                .iter()
                .position(|(_, name, _)| name.to_lowercase().contains(&needle))
                .ok_or_else(|| CaptureError::NotFound {
                    pattern: pattern.to_owned(),
                    devices: candidates
                        .iter()
                        .map(|(_, name, _)| name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                })?;
            let (device, name, _) = candidates.swap_remove(pos);
            (device, name)
        }
    };

    let current = device.default_input_config().ok();
    open_device(Channel::Microphone, &device, &device_name, current)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live acceptance (AUD-1): the default device opens and delivers 16 kHz frames.
    /// Requires hardware + microphone permission; run with
    /// `HG_LIVE_AUDIO_TESTS=1 cargo test -p hiddengems-audio --features capture -- --include-ignored`.
    #[test]
    #[ignore = "needs a real microphone and permission (HG_LIVE_AUDIO_TESTS=1)"]
    fn the_default_device_streams_16khz_frames() {
        if std::env::var("HG_LIVE_AUDIO_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut source = open(None).expect("default input device");
        assert_eq!(source.sample_rate(), 16_000);
        let mut frames = 0;
        while frames < 5 {
            let Some(frame) = source.next_frame() else {
                break;
            };
            let frame = frame.expect("live stream stays healthy for 5 frames");
            assert!(frame.samples.iter().all(|s| s.is_finite()));
            frames += usize::from(!frame.samples.is_empty());
        }
        assert!(frames > 0, "no frames arrived from the live device");
    }
}
