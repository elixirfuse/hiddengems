//! What turns recorded speech into text: Parakeet or whisper.cpp in this app, or the user's
//! own server.

use std::path::Path;
use std::sync::Arc;

use hiddengems::{EngineOptions, servers};
use hiddengems_audio::asr::AsrProvider;
use hiddengems_audio::asr::external::ExternalAsr;
use hiddengems_audio::asr::parakeet::{self, ParakeetAsr};
use hiddengems_core::config::{Config, EXTERNAL_PROVIDER};

use crate::error::{UiError, UiResult};

pub fn is_external(config: &Config) -> bool {
    config.audio.asr.provider.trim() == EXTERNAL_PROVIDER
}

/// The transcribers that run in this app.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Local {
    Parakeet,
    Whisper,
}

/// Parakeet, unless whisper.cpp was asked for, the language is not one Parakeet knows, or
/// only whisper.cpp is installed: an app from before Parakeet goes on without a download.
pub fn local(config: &Config) -> Local {
    let asr = &config.audio.asr;
    let models_dir = config.models_dir();
    if asr.provider.trim() == "whisper"
        || !parakeet::speaks(&asr.language)
        || (!ParakeetAsr::installed(&models_dir) && whisper_available(config))
    {
        Local::Whisper
    } else {
        Local::Parakeet
    }
}

/// Loads the model, or prepares requests to the server.
pub fn open(
    config: &Config,
    key: Option<String>,
    onnx: Option<&Path>,
) -> UiResult<Arc<dyn AsrProvider>> {
    if is_external(config) {
        external(config, key)
    } else {
        match local(config) {
            Local::Parakeet => Ok(Arc::new(ParakeetAsr::open(&config.models_dir(), onnx)?)),
            Local::Whisper => whisper(config),
        }
    }
}

/// The key for the chosen server, if it has one.
pub async fn key(config: &Config, options: &EngineOptions) -> Option<String> {
    let url = config.providers.external_speech.base_url.as_deref();
    match url.filter(|_| is_external(config)) {
        Some(url) => servers::key_for(url, &options.speech_api_key).await,
        None => None,
    }
}

/// Sends one second of a quiet tone, and no recording.
pub async fn check(base_url: &str, key: Option<String>, model: &str) -> UiResult<()> {
    const RATE: u32 = 16_000;
    let tone: Vec<f32> = (0..RATE).map(|n| (n as f32 * 0.17).sin() * 0.05).collect();
    ExternalAsr::new(base_url, key, model)?
        .with_timeout(std::time::Duration::from_secs(15))
        .without_retries()
        .transcribe(&tone, RATE, None)
        .await?;
    Ok(())
}

/// Says what is wrong with the settings of a chosen server. No download fixes that.
pub fn check_server(config: &Config) -> UiResult<()> {
    if is_external(config) {
        external(config, None)?;
    }
    Ok(())
}

pub fn available(config: &Config) -> bool {
    if is_external(config) {
        let server = &config.providers.external_speech;
        return !config.offline && server.base_url.is_some() && server.model.is_some();
    }
    match local(config) {
        Local::Parakeet => ParakeetAsr::installed(&config.models_dir()),
        Local::Whisper => whisper_available(config),
    }
}

/// The transcriber on the user's own server.
fn external(config: &Config, key: Option<String>) -> UiResult<Arc<dyn AsrProvider>> {
    let server = &config.providers.external_speech;
    match (&server.base_url, &server.model) {
        _ if config.offline => Err(UiError::new(
            "offline",
            "Offline mode is on in hiddengems.toml, so the speech server cannot be used.",
        )),
        (Some(url), Some(model)) => Ok(Arc::new(ExternalAsr::new(url, key, model)?)),
        _ => Err(UiError::new(
            "config",
            "Speech is set to your own server, but its address or model is missing. Add them in \
             Settings.",
        )),
    }
}

#[cfg(feature = "whisper")]
fn whisper_available(config: &Config) -> bool {
    use hiddengems_audio::asr::whisper::WhisperAsr;
    WhisperAsr::discover(&config.models_dir(), &config.audio.asr.model).is_ok()
}

#[cfg(not(feature = "whisper"))]
fn whisper_available(_config: &Config) -> bool {
    false
}

/// whisper.cpp's own copy of ggml, renamed by `native/whisper-own-ggml.cmake`. Without the
/// renaming, whisper.cpp would silently run on llama.cpp's copy. Calling a renamed function
/// turns that into a link error.
#[cfg(all(feature = "whisper", feature = "local-llama"))]
fn whisper_ggml_version() -> String {
    unsafe extern "C" {
        fn whisper_own_ggml_version() -> *const std::ffi::c_char;
    }
    // SAFETY: takes nothing and returns a string constant.
    let version = unsafe { std::ffi::CStr::from_ptr(whisper_own_ggml_version()) };
    version.to_string_lossy().into_owned()
}

#[cfg(feature = "whisper")]
fn whisper(config: &Config) -> UiResult<Arc<dyn AsrProvider>> {
    use hiddengems_audio::asr::whisper::WhisperAsr;
    #[cfg(feature = "local-llama")]
    tracing::debug!(ggml = whisper_ggml_version(), "loading whisper.cpp");
    let asr = &config.audio.asr;
    Ok(Arc::new(WhisperAsr::open_discovered(
        &config.models_dir(),
        &asr.model,
        &asr.language,
    )?))
}

#[cfg(not(feature = "whisper"))]
fn whisper(_config: &Config) -> UiResult<Arc<dyn AsrProvider>> {
    Err(UiError::new(
        "audio",
        "This build cannot transcribe speech.",
    ))
}
