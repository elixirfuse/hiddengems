//! System sound on Linux (AUD-1): the monitor source that PulseAudio, and PipeWire through
//! `pipewire-pulse`, keep for every output. Plain ALSA has nothing like it.

use cpal::HostId;
use cpal::traits::{DeviceTrait, HostTrait};

use super::Channel;
use super::device::{capture_error, device_name, is_monitor, open_device};
use super::lasting::Opened;
use crate::error::{CaptureError, Result};

pub(super) fn open() -> Result<Opened> {
    let host =
        cpal::host_from_id(HostId::PulseAudio).map_err(|e| CaptureError::LoopbackUnavailable {
            platform: "linux",
            reason: format!("it needs PulseAudio or PipeWire: {e}"),
        })?;
    let output = default_output(&host).ok_or(CaptureError::NoOutputDevice)?;
    let monitor = format!("{output}.monitor");
    let device = host
        .input_devices()
        .map_err(|e| capture_error("device enumeration", &e))?
        .find(|device| is_monitor(device) && device.id().is_ok_and(|id| id.id() == monitor))
        .ok_or_else(|| CaptureError::Device {
            device: output.clone(),
            message: "this output has no monitor source".into(),
        })?;
    let name = device_name(&device).map_err(|e| capture_error(&monitor, &e))?;
    let format = device.default_input_config().ok();
    let mut opened = open_device(Channel::Remote, &device, &name, format)?;
    // Asks over the connection that is already open.
    opened.stale = Some(Box::new(move || {
        default_output(&host).is_some_and(|now| now != output)
    }));
    Ok(opened)
}

fn default_output(host: &cpal::Host) -> Option<String> {
    let id = host.default_output_device()?.id().ok()?;
    Some(id.id().to_owned())
}
