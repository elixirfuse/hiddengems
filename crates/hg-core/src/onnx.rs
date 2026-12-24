//! The ONNX Runtime environment (feature `onnx`). Runtime and `ort` allow one per process,
//! so the embedder, the VAD and the speaker model must share it: whichever opened second
//! with an environment of its own would fail for the rest of the process.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::SessionBuilder;

static ENVIRONMENT: OnceLock<Result<Environment, String>> = OnceLock::new();

/// The environment, created on the first call. `dylib` names the runtime library to load
/// and counts only on that call, because a loaded library cannot be exchanged. Without it
/// it is `ORT_DYLIB_PATH`, else the one beside the program, else the system's.
pub fn environment(dylib: Option<&Path>) -> Result<&'static Environment, &'static str> {
    ENVIRONMENT
        .get_or_init(|| {
            // Always loaded here: `ort::init` panics when it finds no library.
            let path = dylib.map_or_else(default_dylib, Path::to_path_buf);
            ort::init_from(path)
                .map_err(|e| {
                    format!("{e} (point HG_ORT_DYLIB at the ONNX Runtime shared library)")
                })?
                .with_name("hiddengems")
                // Microsoft's builds from 1.29 on send usage data to it unless told not to.
                .with_telemetry(false)
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(String::as_str)
}

/// The start of every session of ours: on the CPU. Never use `Session::builder` directly.
///
/// `parakeet-rs` turns on `api-22` of `ort` for the whole program, and then a session chooses
/// a device itself. On macOS that is always Core ML, which cannot run the search model.
/// Naming the CPU as its provider does not change that.
pub fn session(environment: &Environment) -> ort::Result<SessionBuilder> {
    let builder = Session::builder(environment)?;
    #[cfg(feature = "onnx-api-22")]
    let builder = builder.with_auto_device(ort::session::builder::AutoDevicePolicy::PreferCPU)?;
    Ok(builder)
}

/// Whether models can run on an NVIDIA card, or why not. This needs a build of ONNX Runtime
/// for it, beside its `onnxruntime_providers_cuda` library, and the CUDA libraries.
#[cfg(feature = "cuda")]
pub fn nvidia(environment: &Environment) -> Result<(), &'static str> {
    static ANSWER: OnceLock<Result<(), String>> = OnceLock::new();
    ANSWER
        .get_or_init(|| {
            let cuda = ort::ep::CUDA::default().build().error_on_failure();
            Session::builder(environment)
                .and_then(|builder| Ok(builder.with_execution_providers([cuda])?))
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .copied()
        .map_err(String::as_str)
}

fn default_dylib() -> PathBuf {
    use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
    if let Some(path) = std::env::var_os("ORT_DYLIB_PATH").filter(|path| !path.is_empty()) {
        return path.into();
    }
    let name = format!("{DLL_PREFIX}onnxruntime{DLL_SUFFIX}");
    crate::program::folder()
        .map(|folder| folder.join(&name))
        .filter(|file| file.is_file())
        .unwrap_or_else(|| name.into())
}
