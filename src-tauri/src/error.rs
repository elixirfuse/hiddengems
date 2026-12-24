//! The one error shape commands return. `kind` lets the interface offer the right next
//! step (download a model, open settings) instead of printing a message and stopping.

use hiddengems_audio::error::AsrError;
use hiddengems_core::error::ProviderError;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UiError {
    pub kind: &'static str,
    pub message: String,
}

pub type UiResult<T> = std::result::Result<T, UiError>;

impl UiError {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn other(error: impl std::fmt::Display) -> Self {
        Self::new("other", error.to_string())
    }

    /// `server` is `host:port`.
    pub fn unreachable(server: &str) -> Self {
        Self::new(
            "unreachable",
            format!(
                "{server} did not answer. Check that the server is running and the address is right."
            ),
        )
    }
}

impl From<hiddengems_core::Error> for UiError {
    fn from(error: hiddengems_core::Error) -> Self {
        // The core names the `hgem` command that fixes this; the page has a button for it.
        if matches!(error, hiddengems_core::Error::DimMismatch { .. }) {
            return Self::new(
                "other_model",
                "Your files were read with another search model.",
            );
        }
        match &error {
            hiddengems_core::Error::Config { .. } => Self::new("config", error.to_string()),
            hiddengems_core::Error::Provider(ProviderError {
                unreachable: Some(server),
                ..
            }) => Self::unreachable(server),
            _ => Self::other(error),
        }
    }
}

impl From<hiddengems_audio::Error> for UiError {
    fn from(error: hiddengems_audio::Error) -> Self {
        Self::from(&error)
    }
}

impl From<&hiddengems_audio::Error> for UiError {
    fn from(error: &hiddengems_audio::Error) -> Self {
        match error {
            hiddengems_audio::Error::Asr(AsrError::Unreachable { server, .. }) => {
                Self::unreachable(server)
            }
            _ => Self::new("audio", error.to_string()),
        }
    }
}

/// Runs blocking work (SQLite, model loads, device setup) off the async workers.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> UiResult<T> + Send + 'static,
) -> UiResult<T> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(UiError::other)?
}
