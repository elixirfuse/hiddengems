//! Search on the Neural Engine, where the build (feature `local-coreml`) and the computer have it.
//! Plain ONNX gives the same results, only slower, so nothing here fails a search.

use std::path::Path;
use std::sync::Arc;

use hiddengems_core::config::Config;
use hiddengems_core::contract::EmbeddingProvider;
use hiddengems_core::error::Result;
use hiddengems_providers::embed::VisionEncoder;

use crate::options::EngineOptions;

#[cfg(all(feature = "local-coreml", target_os = "macos", target_arch = "aarch64"))]
mod here {
    use std::path::PathBuf;

    use hiddengems_core::models::{self, COREML_MODEL_NAME, LOCAL_MODEL_NAME};
    use hiddengems_providers::embed::LocalCoreMlProvider;
    use hiddengems_providers::embed::local_onnx::DEFAULT_MAX_BATCH;

    use super::*;

    pub fn supported() -> bool {
        LocalCoreMlProvider::supported()
    }

    /// The folder of the model, if all of it is there.
    fn model_dir(config: &Config) -> Option<PathBuf> {
        let models_dir = config.models_dir();
        let entry = models::catalog_entry(COREML_MODEL_NAME)?;
        // The downloader renames a file into place only once it is complete and verified.
        let present = |file| models::local_path(&models_dir, &entry.id, file).is_file();
        (supported() && entry.files.iter().all(present)).then(|| models_dir.join(entry.id))
    }

    /// `None` if the computer cannot, or the model is not here.
    pub fn prepared(config: &Config) -> Option<bool> {
        model_dir(config).map(|dir| LocalCoreMlProvider::prepared(&dir))
    }

    pub fn prepare(config: &Config, options: &EngineOptions) -> Result<()> {
        let Some(dir) = model_dir(config) else {
            return Ok(());
        };
        let models_dir = config.models_dir();
        for model in [LOCAL_MODEL_NAME, COREML_MODEL_NAME] {
            models::reserve(&models_dir, model, "index")?;
        }
        let onnx_dir = models_dir.join(LOCAL_MODEL_NAME);
        LocalCoreMlProvider::prepare(&dir, &onnx_dir, options.onnx_runtime.as_deref())
    }

    pub fn open(
        config: &Config,
        options: &EngineOptions,
        onnx_dir: &Path,
        vision: Option<Arc<VisionEncoder>>,
    ) -> Option<Arc<dyn EmbeddingProvider>> {
        let dir = model_dir(config)?;
        if options.short_lived && !LocalCoreMlProvider::prepared(&dir) {
            return None;
        }
        let models_dir = config.models_dir();
        let newly_reserved = models::reserve(&models_dir, COREML_MODEL_NAME, "index")
            .unwrap_or_else(|error| {
                tracing::warn!("could not register the model reference: {error}");
                false
            });
        let dylib = options.onnx_runtime.as_deref();
        match LocalCoreMlProvider::open(
            &dir,
            onnx_dir,
            dylib,
            DEFAULT_MAX_BATCH,
            vision,
            options.short_lived,
        ) {
            Ok(provider) => Some(Arc::new(provider)),
            Err(error) => {
                if newly_reserved
                    && let Err(release_error) =
                        models::release(&models_dir, COREML_MODEL_NAME, "index")
                {
                    tracing::warn!("could not release the model reference: {release_error}");
                }
                tracing::warn!("the Neural Engine model is not usable: {error}");
                None
            }
        }
    }
}

#[cfg(not(all(feature = "local-coreml", target_os = "macos", target_arch = "aarch64")))]
mod here {
    use super::*;

    pub fn supported() -> bool {
        false
    }

    pub fn prepared(_: &Config) -> Option<bool> {
        None
    }

    pub fn prepare(_: &Config, _: &EngineOptions) -> Result<()> {
        Ok(())
    }

    pub fn open(
        _: &Config,
        _: &EngineOptions,
        _: &Path,
        _: Option<Arc<VisionEncoder>>,
    ) -> Option<Arc<dyn EmbeddingProvider>> {
        None
    }
}

/// Whether this build and computer can run search on the Neural Engine.
pub fn supported() -> bool {
    here::supported()
}

pub(crate) use here::{open, prepare, prepared};
