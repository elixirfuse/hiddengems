//! Error taxonomy for the audio track (`hiddengems-audio`): one variant per source of
//! failure — capture devices, VAD, ASR — in the `hg-core` `thiserror` style. Missing
//! models and backends are explicit `*Unavailable` errors, never panics: like the
//! IDX-11 OCR path, the session layer records them as skips/events instead of crashing
//! a live recording.

/// `Result` defaulting to the audio crate [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Every failure `hiddengems-audio` reports.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("capture: {0}")]
    Capture(#[from] CaptureError),

    #[error(transparent)]
    Vad(#[from] VadError),

    #[error(transparent)]
    Asr(#[from] AsrError),

    #[error(transparent)]
    Diarize(#[from] DiarizeError),

    /// A failure of the `hg-core` store the session manager persists through
    /// (A2 session manager; the store has its own detailed taxonomy).
    #[error("store: {0}")]
    Store(#[from] hiddengems_core::Error),

    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("config `{key}`: {message}")]
    Config { key: String, message: String },
}

impl Error {
    /// Builds [`Error::Config`]. `key` names the `[audio.*]` setting at fault.
    pub fn config(key: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Config {
            key: key.into(),
            message: message.into(),
        }
    }
}

impl From<hound::Error> for Error {
    /// WAV I/O problems ride the Io variant with their hound context.
    fn from(error: hound::Error) -> Self {
        Self::Io(std::io::Error::other(format!("wav: {error}")))
    }
}

/// Why capture failed (AUD-1).
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    /// The OS reports no default input device (headless CI, no mic connected, or the
    /// process lacks microphone permission).
    #[error("no default input device found (is a microphone connected and permitted?)")]
    NoInputDevice,

    /// The device was found but its stream could not be opened or delivered data.
    #[error("input device `{device}`: {message}")]
    Device { device: String, message: String },

    /// A requested device substring matched nothing.
    #[error("no input device matching `{pattern}` (devices: {devices})")]
    NotFound { pattern: String, devices: String },

    /// The system plays through nothing, so there is no sound to record.
    #[error("no default output device found")]
    NoOutputDevice,

    /// This system cannot record what it plays.
    #[error("system sound cannot be recorded on {platform}: {reason}")]
    LoopbackUnavailable {
        platform: &'static str,
        reason: String,
    },
}

/// Why VAD failed (AUD-2).
#[derive(Debug, thiserror::Error)]
pub enum VadError {
    /// The Silero ONNX model was not found anywhere in the discovery order.
    #[error(
        "silero VAD model unavailable (searched: {searched}); place `silero_vad.onnx` under \
         <models_dir>/silero-vad/ or point HG_SILERO_VAD at the file"
    )]
    ModelUnavailable { searched: String },

    /// Silero v5 consumes fixed windows at 16 kHz; anything else is a caller bug.
    #[error("vad window must be exactly {expected} samples (16 kHz mono), got {got}")]
    Window { expected: usize, got: usize },

    /// The onnxruntime session could not be built or run.
    #[error("vad runtime: {0}")]
    Runtime(String),
}

/// Why ASR failed (AUD-3).
#[derive(Debug, thiserror::Error)]
pub enum AsrError {
    /// The configured model was not found in the discovery order.
    #[error("asr model `{model}` unavailable (searched: {searched})")]
    ModelUnavailable { model: String, searched: String },

    /// The backend could not be constructed or its inference failed.
    #[error("asr runtime: {0}")]
    Runtime(String),

    /// The external transcription endpoint could not be reached, or did not answer in time.
    #[error("asr endpoint {server} unreachable: {message}")]
    Unreachable { server: String, message: String },

    /// The external transcription endpoint answered with a non-success status.
    #[error("asr endpoint returned {status}: {body}")]
    Request { status: u16, body: String },

    /// The endpoint's body was not the JSON shape we requested.
    #[error("asr endpoint response malformed: {0}")]
    Response(String),
}

/// Why diarization failed (AUD-4). Mirrors the VAD/ASR posture: a missing model is
/// an explicit `ModelUnavailable`, never a panic — without it, diarization degrades
/// to channel-only speaker labels.
#[derive(Debug, thiserror::Error)]
pub enum DiarizeError {
    /// The ECAPA-TDNN ONNX model was not found anywhere in the discovery order.
    #[error(
        "speaker embedding model unavailable (searched: {searched}); place the ECAPA-TDNN \
         ONNX under <models_dir>/ecapa-voxceleb/ or point HG_ECAPA_MODEL at the file"
    )]
    ModelUnavailable { searched: String },

    /// The onnxruntime session could not be built or run.
    #[error("diarization runtime: {0}")]
    Runtime(String),

    /// Voice-print enrollment was attempted without the explicit consent flag: no
    /// centroid may be computed or stored (AUD-4 consent gate, `speaker_profiles`).
    #[error(
        "voice-print enrollment requires explicit consent; enrollment is only recorded \
         when the caller passes consent=true"
    )]
    ConsentRequired,

    /// An embedder produced a vector whose length is not the ECAPA 192-d space.
    #[error("speaker embedding must be 192 dimensions, got {got}")]
    Dimension { got: usize },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_errors_name_the_discovery_order() {
        let err = VadError::ModelUnavailable {
            searched: "HG_SILERO_VAD, <data_dir>/models/silero-vad".into(),
        };
        assert!(err.to_string().contains("HG_SILERO_VAD"), "{err}");

        let err = AsrError::ModelUnavailable {
            model: "large-v3-turbo-q5_0".into(),
            searched: "<data_dir>/models/whisper".into(),
        };
        assert!(err.to_string().contains("large-v3-turbo-q5_0"), "{err}");
    }

    #[test]
    fn loopback_unavailable_names_the_platform() {
        let err = CaptureError::LoopbackUnavailable {
            platform: "macos",
            reason: "it needs macOS 14.2 or later".into(),
        };
        assert!(err.to_string().contains("macos"), "{err}");
    }
}
