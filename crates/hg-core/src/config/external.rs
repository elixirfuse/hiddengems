//! The user's own model servers (`[providers.external_embedding]`,
//! `[providers.external_answers]`, `[providers.external_speech]`): anything that speaks the OpenAI HTTP API, such as LM
//! Studio, llama.cpp, vLLM, or a hosted service.
//!
//! They are under `[providers]` because a project file found automatically may not set that
//! section: a cloned repository must not choose where files and recordings are sent. Keys
//! never live here (system keychain or environment).

use reqwest::Url;
use serde::{Deserialize, Serialize};

use super::settings::Config;
use crate::error::{Error, Result};

/// The value of `embedding_provider`, `generation_provider` and `audio.asr.provider` that selects these servers.
pub const EXTERNAL_PROVIDER: &str = "external";

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExternalEmbeddingConfig {
    /// See [`api_root`] for the accepted forms.
    pub base_url: Option<String>,
    /// The name the server knows the model by.
    pub model: Option<String>,
    /// Length of the model's vectors. Without it, one short test request finds out.
    pub dimensions: Option<u32>,
}

/// The server that writes answers, with the chat completions API.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExternalAnswersConfig {
    /// See [`api_root`] for the accepted forms.
    pub base_url: Option<String>,
    /// The name the server knows the model by.
    pub model: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExternalSpeechConfig {
    /// See [`api_root`] for the accepted forms.
    pub base_url: Option<String>,
    /// The name the server knows the model by.
    pub model: Option<String>,
}

impl Config {
    /// Embeds with the server at `url`. Giving an address is the choice to use it.
    pub(super) fn use_external_embedding(&mut self, url: &str) {
        self.embedding_provider = EXTERNAL_PROVIDER.to_owned();
        self.providers.external_embedding.base_url = Some(url.trim().to_owned());
    }

    /// Answers with the server at `url`, and with nothing else.
    pub(super) fn use_external_answers(&mut self, url: &str) {
        self.generation_provider = EXTERNAL_PROVIDER.to_owned();
        self.use_generation_chain = false;
        self.providers.external_answers.base_url = Some(url.trim().to_owned());
    }
}

impl ExternalEmbeddingConfig {
    /// Names another model. A length configured for the previous one no longer applies.
    pub(super) fn set_model(&mut self, model: &str) {
        let model = Some(model.trim().to_owned());
        if self.model != model {
            self.model = model;
            self.dimensions = None;
        }
    }

    pub(super) fn validate(&self) -> Result<()> {
        if self.dimensions == Some(0) {
            return Err(Error::config(
                "providers.external_embedding.dimensions",
                "must be greater than 0",
            ));
        }
        validate_server("external_embedding", &self.base_url, &self.model)
    }
}

impl ExternalAnswersConfig {
    pub(super) fn validate(&self) -> Result<()> {
        validate_server("external_answers", &self.base_url, &self.model)
    }
}

impl ExternalSpeechConfig {
    pub(super) fn validate(&self) -> Result<()> {
        validate_server("external_speech", &self.base_url, &self.model)
    }
}

/// Whether a server is *missing* only matters once it is used, so that is checked there.
fn validate_server(section: &str, base_url: &Option<String>, model: &Option<String>) -> Result<()> {
    if let Some(url) = base_url {
        api_root(url)
            .map_err(|message| Error::config(format!("providers.{section}.base_url"), message))?;
    }
    if model.as_ref().is_some_and(|model| model.trim().is_empty()) {
        return Err(Error::config(
            format!("providers.{section}.model"),
            "must not be empty",
        ));
    }
    Ok(())
}

/// The address that `/embeddings` and the like are appended to. OpenAI clients expect it to
/// end in the version (`http://localhost:1234/v1`); a bare host gets `/v1`, and any other
/// path is kept, since some services use one (`https://host/v1beta/openai`).
pub fn api_root(base_url: &str) -> std::result::Result<String, &'static str> {
    // `localhost:1234` parses, with `localhost` as the scheme.
    let url = Url::parse(base_url.trim())
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or("must be a full address such as http://localhost:1234/v1")?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("must not contain a user name or password; give the API key separately");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("must not contain `?` or `#`");
    }
    let root = url.as_str().trim_end_matches('/');
    Ok(if url.path().trim_matches('/').is_empty() {
        format!("{root}/v1")
    } else {
        root.to_owned()
    })
}

/// Whether `base_url` names this machine. An unparsable URL is not loopback; the request
/// itself reports what is wrong with it.
pub fn is_loopback(base_url: &str) -> bool {
    let Ok(url) = Url::parse(base_url) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    // `host_str` lowercases names and keeps the brackets of an IPv6 literal.
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<std::net::IpAddr>() {
        Ok(address) => address.to_canonical().is_loopback(),
        Err(_) => host == "localhost" || host.ends_with(".localhost"),
    }
}

/// Plain HTTP is normal for a server at home, so it works, but a key sent over it can be
/// read by anyone on the way.
pub fn warn_if_key_is_readable(base_url: &str) {
    if let Ok(url) = Url::parse(base_url.trim())
        && url.scheme() == "http"
        && !is_loopback(base_url.trim())
    {
        tracing::warn!("the API key is sent without encryption to {base_url}; use https");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_host_gets_the_version_and_a_path_is_kept() {
        for (given, root) in [
            ("http://localhost:1234", "http://localhost:1234/v1"),
            ("http://localhost:1234/", "http://localhost:1234/v1"),
            (" http://localhost:1234/v1/ ", "http://localhost:1234/v1"),
            ("https://host/v1beta/openai", "https://host/v1beta/openai"),
        ] {
            assert_eq!(api_root(given).unwrap(), root);
        }
        for bad in [
            "",
            "localhost:1234",
            "ftp://host/v1",
            "https://user:secret@host/v1",
            "https://host/v1?key=secret",
        ] {
            assert!(api_root(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_rejected_address_is_named_by_its_key_and_not_printed() {
        let config = ExternalEmbeddingConfig {
            base_url: Some("https://user:secret@host/v1".into()),
            ..Default::default()
        };
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("external_embedding.base_url"), "{error}");
        assert!(!error.contains("secret"), "{error}");
    }

    #[test]
    fn another_model_forgets_the_length_of_the_first() {
        let mut config = ExternalEmbeddingConfig {
            model: Some("a".into()),
            dimensions: Some(384),
            ..Default::default()
        };
        config.set_model("a");
        assert_eq!(config.dimensions, Some(384));
        config.set_model("b");
        assert_eq!(config.dimensions, None);
    }

    #[test]
    fn loopback_covers_names_and_addresses_but_not_lookalikes() {
        for local in [
            "http://127.0.0.1:11434",
            "http://127.8.8.8",
            "http://LOCALHOST:8080/",
            "http://ollama.localhost",
            "http://[::1]:8080",
            "http://[::ffff:127.0.0.1]:8080",
        ] {
            assert!(is_loopback(local), "{local}");
        }
        for remote in [
            "https://api.openai.com",
            "http://192.168.1.4:11434",
            "http://localhost.example.com",
            "http://127.0.0.1.example.com",
            "http://user@example.com",
            "localhost:8080",
            "",
        ] {
            assert!(!is_loopback(remote), "{remote}");
        }
    }
}
