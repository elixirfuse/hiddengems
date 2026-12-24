//! Where the Parakeet and speaker models run: on an NVIDIA card with the feature `cuda`, if
//! there is a usable one, else on the CPU.

use ort::environment::Environment;
use parakeet_rs::{ExecutionConfig, Result};

pub(crate) fn open<T>(
    environment: &Environment,
    threads: usize,
    open: impl Fn(ExecutionConfig) -> Result<T>,
) -> Result<T> {
    let config = ExecutionConfig::new()
        .with_intra_threads(threads)
        .with_environment(environment.clone());
    #[cfg(feature = "cuda")]
    match hiddengems_core::onnx::nvidia(environment) {
        Ok(()) => {
            let cuda = parakeet_rs::ExecutionProvider::Cuda;
            match open(config.clone().with_execution_provider(cuda)) {
                Ok(model) => return Ok(model),
                // Such as a card with too little memory.
                Err(error) => tracing::warn!(target: "audio", %error, "using the CPU"),
            }
        }
        Err(reason) => tracing::warn!(target: "audio", reason, "using the CPU"),
    }
    open(config)
}
