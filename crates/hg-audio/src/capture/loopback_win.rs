//! System sound on Windows (AUD-1): WASAPI loopback. `cpal` sets the loopback flag itself
//! when an output device is opened for input. While nothing plays, WASAPI delivers nothing;
//! [`super::lasting`] fills that time.

use cpal::traits::{DeviceTrait, HostTrait};

use super::Channel;
use super::device::{capture_error, device_name, open_device};
use super::lasting::Opened;
use crate::error::{CaptureError, Result};

pub(super) fn open() -> Result<Opened> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or(CaptureError::NoOutputDevice)?;
    let name = device_name(&device).map_err(|e| capture_error("default output", &e))?;
    // An output device offers no input formats; loopback delivers what it plays.
    let format = device
        .default_output_config()
        .map_err(|e| capture_error(&name, &e))?;
    let mut opened = open_device(Channel::Remote, &device, &name, Some(format))?;
    let current = default_output();
    opened.stale = Some(Box::new(move || {
        let now = default_output();
        now.is_some() && now != current
    }));
    Ok(opened)
}

fn default_output() -> Option<cpal::DeviceId> {
    cpal::default_host().default_output_device()?.id().ok()
}
