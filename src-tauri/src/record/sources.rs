//! What a meeting is recorded from: the microphone, and what the computer plays, which on a
//! call is everyone else.

use std::sync::Arc;
use std::time::{Duration, Instant};

use hiddengems_audio::capture::{CaptureSource, mic, open_loopback};
use hiddengems_core::config::Config;
use serde::Serialize;

use super::meter::Meter;
use crate::error::{UiError, UiResult};

/// macOS does not say when it withholds system sound. This long without any may mean that,
/// or that nobody has spoken yet.
const SILENCE_IS_WORTH_A_HINT: Duration = Duration::from_secs(8);

pub struct Sources {
    pub microphone: Box<dyn CaptureSource>,
    pub system: Option<Box<dyn CaptureSource>>,
}

impl Sources {
    /// Without system sound a meeting is still worth recording, so only the microphone is
    /// required.
    pub(super) fn open(config: &Config) -> UiResult<Self> {
        let microphone = mic::open(Some(&config.audio.device))
            .map_err(|error| UiError::new("microphone", error.to_string()))?;
        let since = Instant::now();
        let system = open_loopback(since)
            .inspect_err(|error| tracing::warn!(%error, "recording the microphone only"))
            .ok();
        Ok(Self { microphone, system })
    }
}

/// Whether the other side of a call is recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum SystemSound {
    On,
    /// Nothing was heard so far.
    Quiet,
    /// It could not be opened, or was lost.
    Off,
}

impl SystemSound {
    pub(super) fn of(meter: Option<&Arc<Meter>>, recorded: Duration) -> Self {
        match meter {
            None => Self::Off,
            Some(meter) if meter.is_lost() => Self::Off,
            Some(meter) if !meter.heard_anything() && recorded > SILENCE_IS_WORTH_A_HINT => {
                Self::Quiet
            }
            Some(_) => Self::On,
        }
    }
}
