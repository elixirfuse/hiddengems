//! Where llama.cpp computes: which graphics card it found, how much of a model fits on it, and
//! the way back to the CPU when the card cannot be used.

use std::path::Path;

use hiddengems_core::config::LocalLlamaConfig;
use hiddengems_core::error::Result;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::{
    LlamaBackendDevice, LlamaBackendDeviceType, LlamaModelLoadError,
    list_llama_ggml_backend_devices,
};

use super::is_exiting;
use crate::chain::log;

/// Loads the parts of llama.cpp for this computer's processor and card from the folder of the
/// program. They are apart so that the program also starts without a Vulkan driver, and so that
/// one download is fast on every processor.
#[cfg(feature = "llama-modules")]
pub(super) fn load_modules() -> std::result::Result<(), String> {
    use llama_cpp_2::llama_backend::{load_backends, load_backends_from_path};

    // Always a folder of ours: left alone, llama.cpp also runs what lies in the current one.
    let folder = hiddengems_core::program::folder();
    if let Some(folder) = folder
        && folder.to_str().is_some_and(|path| !path.contains('\0'))
    {
        load_backends_from_path(&folder);
    }
    // `cargo test` and `cargo run` leave them where they were built. That path must not be
    // looked at anywhere else, because someone else could create it.
    if cfg!(debug_assertions) && list_llama_ggml_backend_devices().is_empty() {
        load_backends();
    }
    if list_llama_ggml_backend_devices().is_empty() {
        return Err(
            "the llama.cpp libraries are missing. Keep the files that came with this program \
             in one folder"
                .to_owned(),
        );
    }
    Ok(())
}

/// The card that a model is put on: a card of its own before a part of the processor, as
/// llama.cpp chooses.
fn graphics_card() -> Option<LlamaBackendDevice> {
    let mut devices = list_llama_ggml_backend_devices();
    let kinds = [
        LlamaBackendDeviceType::Gpu,
        LlamaBackendDeviceType::IntegratedGpu,
    ];
    let index = kinds.iter().find_map(|kind| {
        devices
            .iter()
            .position(|device| device.device_type == *kind)
    })?;
    Some(devices.swap_remove(index))
}

/// What answers are computed on, for people: the name of the card, or `None` for the CPU.
pub fn card_name(options: &LocalLlamaConfig) -> Result<Option<String>> {
    super::backend()?;
    let card = (options.n_gpu_layers != 0).then(graphics_card).flatten();
    Ok(card.map(|card| format!("{} ({})", card.description, card.backend)))
}

/// Loads `path`, on the CPU if the card cannot be used.
pub(super) fn load(
    backend: &LlamaBackend,
    path: &Path,
    options: &LocalLlamaConfig,
) -> std::result::Result<LlamaModel, LlamaModelLoadError> {
    let on_cpu = || {
        let params = params().with_n_gpu_layers(0);
        // Without layers, llama.cpp would still use the card for the prompt.
        let params = params.with_devices(&[]).expect("no device is always valid");
        LlamaModel::load_from_file(backend, path, &params)
    };
    let Some(card) = graphics_card().filter(|_| options.n_gpu_layers != 0) else {
        return on_cpu();
    };
    let error = match on_card(backend, path, options) {
        Ok(model) => return Ok(model),
        Err(error) if is_exiting() => return Err(error),
        Err(error) => error,
    };
    // A file that cannot be read fails again here, and then the first error is the better one.
    let model = on_cpu().map_err(|_| error)?;
    log::warn(&format!(
        "{} could not load the answer model, so answers are computed on the CPU",
        card.description
    ));
    Ok(model)
}

fn params() -> LlamaModelParams {
    // False gives up the load.
    LlamaModelParams::default().with_progress_callback(|_| !is_exiting())
}

fn on_card(
    backend: &LlamaBackend,
    path: &Path,
    options: &LocalLlamaConfig,
) -> std::result::Result<LlamaModel, LlamaModelLoadError> {
    if let Ok(layers) = u32::try_from(options.n_gpu_layers) {
        return LlamaModel::load_from_file(backend, path, &params().with_n_gpu_layers(layers));
    }
    // A Mac has one memory for everything, which the preflight has checked already.
    #[cfg(target_os = "macos")]
    let params = params().with_n_gpu_layers(u32::MAX);
    #[cfg(not(target_os = "macos"))]
    let params = fitted(path, options);
    LlamaModel::load_from_file(backend, path, &params)
}

/// As many layers on the card as its free memory holds, together with the context.
#[cfg(not(target_os = "macos"))]
fn fitted(path: &Path, options: &LocalLlamaConfig) -> std::pin::Pin<Box<LlamaModelParams>> {
    /// Left free on each card, for the desktop and other programs. llama.cpp's own default.
    const MARGIN: usize = 1 << 30;
    /// `GGML_LOG_LEVEL_WARN`.
    const WARN: u8 = 3;

    let mut fitted = Box::pin(params());
    let mut context = super::context_params(options.context_tokens, 1);
    let mut margins = vec![MARGIN; llama_cpp_2::max_devices()];
    let result = path
        .to_str()
        .and_then(|path| std::ffi::CString::new(path).ok())
        .map(|path| {
            let least = options.context_tokens;
            fitted
                .as_mut()
                .fit_params(&path, &mut context, &mut margins, least, WARN.into())
        });
    match result {
        Some(Ok(_)) => fitted,
        // Too little for even one layer, or an unreadable file, which the load then reports.
        _ => Box::pin(params().with_n_gpu_layers(0)),
    }
}
