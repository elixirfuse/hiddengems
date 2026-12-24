//! Trying out the user's own model servers before relying on them, and the keys for them.
//!
//! A check sends one short made-up text, never anything from the index.

use hiddengems_core::config::{Config, EXTERNAL_PROVIDER, api_root};
use hiddengems_core::contract::{EmbeddingProvider, GenRequest, GenerationProvider};
use hiddengems_core::error::{Error, ProviderError, Result};
use hiddengems_providers::embed::ExternalEmbedder;
use hiddengems_providers::generation::OpenAiGenerator;
pub use hiddengems_providers::model_list::list_models;

use crate::EngineOptions;

/// How many models an error lists. A hosted service can have hundreds.
const LISTED: usize = 12;
/// Bounds connection probes so a hung server cannot stall Settings.
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// A configured server.
#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub base_url: String,
    pub model: String,
}

/// What a server is used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Search,
    Answers,
    /// Writes down recordings. Checked only with the feature `record`.
    Speech,
}

/// The server in `[providers.external_embedding]`.
pub(crate) fn for_search(config: &Config) -> Result<Server> {
    let server = &config.providers.external_embedding;
    required("embedding", &server.base_url, &server.model)
}

/// The server in `[providers.external_answers]`.
pub(crate) fn for_answers(config: &Config) -> Result<Server> {
    let server = &config.providers.external_answers;
    required("answers", &server.base_url, &server.model)
}

fn required(section: &str, base_url: &Option<String>, model: &Option<String>) -> Result<Server> {
    let option = section.trim_end_matches('s');
    let get = |value: &Option<String>, name: &str, short: &str| {
        value.clone().ok_or_else(|| {
            Error::config(
                format!("providers.external_{section}.{name}"),
                format!(
                    "is required for the external provider; set it, HG_{}_{} or --{option}-{short}",
                    option.to_uppercase(),
                    short.to_uppercase()
                ),
            )
        })
    };
    Ok(Server {
        base_url: get(base_url, "base_url", "url")?,
        model: get(model, "model", "model")?,
    })
}

/// Tries every server that `config` selects for search, answers and recordings. Sends nothing when
/// `config.offline` is set: those checks fail.
pub async fn check(config: &Config, options: &EngineOptions) -> Vec<(Purpose, Result<Server>)> {
    let mut checks = Vec::new();
    if config.embedding_provider.trim() == EXTERNAL_PROVIDER {
        checks.push((Purpose::Search, try_search(config, options).await));
    }
    if config
        .generation_order()
        .iter()
        .any(|name| name.trim() == EXTERNAL_PROVIDER)
    {
        checks.push((Purpose::Answers, try_answers(config, options).await));
    }
    #[cfg(feature = "record")]
    if config.audio.asr.provider.trim() == EXTERNAL_PROVIDER {
        checks.push((Purpose::Speech, try_speech(config, options).await));
    }
    checks
}

async fn try_search(config: &Config, options: &EngineOptions) -> Result<Server> {
    let server = online(config, for_search(config)?)?;
    let key = key_for(&server.base_url, &options.embedding_api_key).await;
    let length = check_search(&server.base_url, key, &server.model).await?;
    match config.providers.external_embedding.dimensions {
        Some(configured) if configured != length => Err(Error::config(
            "providers.external_embedding.dimensions",
            format!("is {configured}, but the model's vectors have {length}"),
        )),
        _ => Ok(server),
    }
}

async fn try_answers(config: &Config, options: &EngineOptions) -> Result<Server> {
    let server = online(config, for_answers(config)?)?;
    let key = key_for(&server.base_url, &options.answer_api_key).await;
    check_answers(&server.base_url, key, &server.model).await?;
    Ok(server)
}

/// Sends a second of silence.
#[cfg(feature = "record")]
async fn try_speech(config: &Config, options: &EngineOptions) -> Result<Server> {
    use hiddengems_audio::asr::{AsrProvider, external::ExternalAsr};

    let server = &config.providers.external_speech;
    let (Some(base_url), Some(model)) = (server.base_url.clone(), server.model.clone()) else {
        let message = "needs base_url and model";
        return Err(Error::config("providers.external_speech", message));
    };
    let server = online(config, Server { base_url, model })?;
    let key = key_for(&server.base_url, &options.speech_api_key).await;
    let failed = |error: hiddengems_audio::Error| ProviderError::new("speech", error.to_string());
    let asr = ExternalAsr::new(&server.base_url, key, &server.model).map_err(failed)?;
    let asr = asr.without_retries().with_timeout(PROBE_TIMEOUT);
    let silence = [0.0; 16_000];
    asr.transcribe(&silence, 16_000, None)
        .await
        .map_err(failed)?;
    Ok(server)
}

fn online(config: &Config, server: Server) -> Result<Server> {
    if config.offline {
        return Err(Error::config("offline", "excludes external servers"));
    }
    Ok(server)
}

/// Asks the model for one vector. Returns its length, for
/// `providers.external_embedding.dimensions`.
pub async fn check_search(base_url: &str, key: Option<String>, model: &str) -> Result<u32> {
    let connected = tokio::time::timeout(
        PROBE_TIMEOUT,
        ExternalEmbedder::connect(base_url, key.clone(), model, None),
    )
    .await
    .map_err(|_| probe_timeout(base_url))?;
    match connected {
        Ok(embedder) => Ok(embedder.dimensions()),
        Err(error) => Err(with_models(error, base_url, key).await),
    }
}

/// Asks the model for one word, and stops as soon as it writes.
pub async fn check_answers(base_url: &str, key: Option<String>, model: &str) -> Result<()> {
    let generator = OpenAiGenerator::external(base_url, key.clone(), model)?;
    let mut wrote = false;
    let answered = tokio::time::timeout(
        PROBE_TIMEOUT,
        generator.generate_stream(
            GenRequest::new("Reply with the word OK."),
            &mut |_: &str| {
                wrote = true;
                Err(ProviderError::new("check", "seen enough").into())
            },
        ),
    )
    .await
    .map_err(|_| probe_timeout(base_url))?;
    match answered {
        Err(error) if !wrote => Err(with_models(error, base_url, key).await),
        _ => Ok(()),
    }
}

fn probe_timeout(base_url: &str) -> Error {
    let mut error = ProviderError::new("check", "the server did not answer in time");
    if let Ok(root) = api_root(base_url)
        && let Some((_, rest)) = root.split_once("://")
    {
        let host_port = rest.split('/').next().unwrap_or(rest);
        if !host_port.is_empty() {
            error.unreachable = Some(host_port.to_owned());
        }
    }
    error.into()
}

/// Most failed checks are a misspelled name, so add what the server has.
async fn with_models(error: Error, base_url: &str, key: Option<String>) -> Error {
    let Error::Provider(mut problem) = error else {
        return error;
    };
    // Without a connection a second attempt only takes longer.
    if !problem.retryable
        && let Ok(models) = list_models(base_url, key.as_deref()).await
        && !models.is_empty()
    {
        let more = models.len().saturating_sub(LISTED);
        let mut names = models[..models.len() - more].join(", ");
        if more > 0 {
            names.push_str(&format!(" and {more} more"));
        }
        problem.message.push_str(&format!(". It offers: {names}"));
    }
    problem.into()
}

/// The key for the server at `base_url`: the one saved in the system keychain (only with the
/// `keyring` feature), else `fallback`.
pub async fn key_for(base_url: &str, fallback: &Option<String>) -> Option<String> {
    let saved = match saved_key(base_url).await {
        Ok(saved) => saved,
        Err(error) => {
            tracing::warn!("could not read the key for {base_url}: {error}");
            None
        }
    };
    saved
        .or_else(|| fallback.clone())
        .filter(|s| !s.trim().is_empty())
}

/// The key in the system keychain for this address. Always `None` without the `keyring`
/// feature.
pub async fn saved_key(base_url: &str) -> Result<Option<String>> {
    let Ok(root) = api_root(base_url) else {
        return Ok(None);
    };
    #[cfg(feature = "keyring")]
    return crate::blocking(move || {
        use hiddengems_providers::secret;
        secret::lookup(&secret::server_account(&root)).map_err(keychain)
    })
    .await;
    #[cfg(not(feature = "keyring"))]
    {
        let _ = root;
        Ok(None)
    }
}

/// Saves the key for this address in the system keychain, or deletes it with `None`.
#[cfg(feature = "keyring")]
pub async fn save_key(base_url: &str, key: Option<String>) -> Result<()> {
    let root = api_root(base_url).map_err(|message| Error::config("base_url", message))?;
    let key = key.filter(|s| !s.trim().is_empty());
    crate::blocking(move || {
        use hiddengems_providers::secret;
        secret::save(&secret::server_account(&root), key.as_deref()).map_err(keychain)
    })
    .await
}

#[cfg(feature = "keyring")]
fn keychain(error: impl std::fmt::Display) -> Error {
    ProviderError::new("keychain", error.to_string()).into()
}
