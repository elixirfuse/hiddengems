//! Keys for the cloud providers, the same way for search and for answers: the one the
//! program passed in, else the system keychain (only with the `keyring` feature).
//!
//! The lookup blocks, and the system may ask the user for permission.

use hiddengems_core::error::{Error, Result};

use crate::options::{ENV_GEMINI_KEY, ENV_OPENAI_KEY, EngineOptions};

pub(crate) fn openai(options: &EngineOptions) -> Result<String> {
    given(&options.openai_api_key)
        .or_else(|| saved("openai-api-key"))
        .ok_or_else(|| missing(ENV_OPENAI_KEY, "openai"))
}

pub(crate) fn gemini(options: &EngineOptions) -> Result<String> {
    given(&options.gemini_api_key)
        .or_else(|| saved("gemini-api-key"))
        .ok_or_else(|| missing(ENV_GEMINI_KEY, "gemini"))
}

/// A blank key is no key: `HG_OPENAI_API_KEY=` is how a shell clears one.
fn given(key: &Option<String>) -> Option<String> {
    key.clone().filter(|key| !key.trim().is_empty())
}

#[cfg(feature = "keyring")]
fn saved(account: &str) -> Option<String> {
    hiddengems_providers::secret::lookup(account).unwrap_or_else(|error| {
        tracing::warn!("keyring lookup for `{account}` failed: {error}");
        None
    })
}

#[cfg(not(feature = "keyring"))]
fn saved(_: &str) -> Option<String> {
    None
}

fn missing(variable: &str, provider: &str) -> Error {
    Error::config(variable, format!("is required for the {provider} provider"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_key_counts_as_missing() {
        assert_eq!(given(&None), None);
        assert_eq!(given(&Some("  ".into())), None);
        assert_eq!(given(&Some("key".into())).as_deref(), Some("key"));
    }

    #[test]
    fn a_given_key_wins_and_each_provider_has_its_own() {
        let options = EngineOptions {
            openai_api_key: Some("one".into()),
            gemini_api_key: Some("two".into()),
            ..EngineOptions::default()
        };
        assert_eq!(openai(&options).unwrap(), "one");
        assert_eq!(gemini(&options).unwrap(), "two");
        assert!(
            missing(ENV_OPENAI_KEY, "openai")
                .to_string()
                .contains(ENV_OPENAI_KEY)
        );
    }
}
