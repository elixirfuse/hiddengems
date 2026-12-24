//! The answer models (IDX-14): resolves `config.generation_order()` to a
//! [`ProviderChain`], honoring `config.offline` (local providers only).
//!
//! Providers that cannot be constructed in this build (feature missing, key absent,
//! model file absent) are skipped with a warning in the log; the chain fails over at call
//! time anyway, so a broken entry must not hide the working ones behind it. An empty
//! usable chain is a config error with the fix in the message.

#[cfg(feature = "local-llama")]
mod llama;

use std::sync::Arc;

use hiddengems_core::config::{Config, EXTERNAL_PROVIDER};
use hiddengems_core::contract::GenerationProvider;
use hiddengems_core::error::{Error, Result};
use hiddengems_core::store::Store;
use hiddengems_providers::ProviderChain;
use hiddengems_providers::chain::ledger::UsageLedger;
// The providers crate re-exports its `gen` module (a reserved keyword in edition 2024,
// declared with the raw identifier there) under the legal name `generation`.
use hiddengems_providers::generation;
use hiddengems_providers::mock::MockGenerator;

use crate::options::EngineOptions;
use crate::servers::{self, Server};
use crate::{blocking, keys};
#[cfg(feature = "local-llama")]
use llama::local_llama;

/// The provider names `--offline` keeps (invariant 9: nothing leaves the machine).
const LOCAL_PROVIDERS: [&str; 2] = ["local-llama", "mock"];

/// Builds the generation chain. `store` receives the usage ledger
/// (`ledger/gen/<provider>` keys).
pub async fn build(
    config: &Config,
    options: &EngineOptions,
    store: Arc<Store>,
) -> Result<Arc<ProviderChain>> {
    let offline = config.offline;
    if options.fake_answer_model {
        let chain = ProviderChain::new()
            .with_backoff(config.providers.chain.backoff.clone())
            .with_breaker_config(config.providers.chain.circuit_breaker.clone())
            .generator("mock", Arc::new(MockGenerator::new()))
            .with_ledger(Arc::new(UsageLedger::new(store)));
        return Ok(Arc::new(chain));
    }

    let mut chain = ProviderChain::new()
        .with_backoff(config.providers.chain.backoff.clone())
        .with_breaker_config(config.providers.chain.circuit_breaker.clone())
        .with_ledger(Arc::new(UsageLedger::new(store)));
    let mut problems = Vec::new();
    for raw_name in config.generation_order() {
        let name = raw_name.trim();
        if offline && !LOCAL_PROVIDERS.contains(&name) {
            continue;
        }
        match make(config, options, name).await {
            Ok(provider) => chain = chain.generator(name.to_owned(), provider),
            // Its settings are the user's own, or the provider was found and says what is
            // missing, such as memory: advice on how to build `hgem` would hide that.
            Err(error)
                if config.generation_order().len() == 1
                    && (name == EXTERNAL_PROVIDER || matches!(error, Error::Provider(_))) =>
            {
                return Err(error);
            }
            Err(error) => {
                tracing::warn!("generation provider `{name}` unavailable: {error}");
                problems.push(format!("{name}: {error}"));
            }
        }
    }
    if chain.generators_len() == 0 {
        let advice = if offline {
            "no usable local generation provider under --offline; set generation_provider to \
                 local-llama and run `hgem setup`, or set HG_GEN_DUMMY=1 for the mock"
        } else {
            "no usable generation provider; set generation_provider to local-llama and run \
                 `hgem setup` for a model on this computer, configure another provider and its \
                 key, or set HG_GEN_DUMMY=1 for the mock"
        };
        let message = if problems.is_empty() {
            advice.to_owned()
        } else {
            format!("{advice} ({})", problems.join("; "))
        };
        return Err(Error::config("providers.chain.generation", message));
    }
    Ok(Arc::new(chain))
}

/// For a program that is about to exit: gives up every answer model that is still loading,
/// and waits until none is in memory. On a Mac, llama.cpp aborts a process that exits earlier,
/// and an answer that was dropped still holds the model for a moment. Afterwards none can be
/// loaded any more.
///
/// First drop every [`Engine`](crate::Engine), or call
/// [`unload_answer_model`](crate::Engine::unload_answer_model). Set a time limit: this waits
/// for as long as something else holds a model.
pub async fn free_for_exit() {
    #[cfg(feature = "local-llama")]
    generation::local_llama::free_for_exit().await;
}

/// What the built-in answer model runs on, for people: the name of the graphics card, or `CPU`.
/// `None` if the settings or this build do not use it. Blocks while it looks for a card.
pub fn local_device(config: &Config) -> Result<Option<String>> {
    #[cfg(feature = "local-llama")]
    if config
        .generation_order()
        .iter()
        .any(|name| name.trim() == "local-llama")
    {
        let card = generation::local_llama::card_name(&config.providers.local_llama)?;
        return Ok(Some(card.unwrap_or_else(|| "CPU".to_owned())));
    }
    let _ = config;
    Ok(None)
}

/// Resolves one provider name to its concrete implementation.
async fn make(
    config: &Config,
    options: &EngineOptions,
    name: &str,
) -> Result<Arc<dyn GenerationProvider>> {
    // The others block while they read a model file or ask the system keychain.
    if name == EXTERNAL_PROVIDER {
        return external(config, options).await;
    }
    let (config, options, name) = (config.clone(), options.clone(), name.to_owned());
    blocking(move || make_blocking(&config, &options, &name)).await
}

async fn external(config: &Config, options: &EngineOptions) -> Result<Arc<dyn GenerationProvider>> {
    let Server { base_url, model } = servers::for_answers(config)?;
    let key = servers::key_for(&base_url, &options.answer_api_key).await;
    let generator = generation::OpenAiGenerator::external(&base_url, key, &model)?;
    Ok(Arc::new(generator))
}

fn make_blocking(
    config: &Config,
    options: &EngineOptions,
    name: &str,
) -> Result<Arc<dyn GenerationProvider>> {
    match name {
        "mock" => Ok(Arc::new(MockGenerator::new())),
        "openai" => {
            let key = keys::openai(options)?;
            let model = model_or(
                &options.openai_answer_model,
                generation::openai::DEFAULT_MODEL,
            );
            // No backoff handed over: the wrapping chain owns the single retry budget.
            Ok(Arc::new(generation::OpenAiGenerator::new(
                key, model, None,
            )?))
        }
        "gemini" => {
            let key = keys::gemini(options)?;
            let model = model_or(
                &options.gemini_answer_model,
                generation::gemini::DEFAULT_MODEL,
            );
            Ok(Arc::new(generation::GeminiGenerator::new(
                key, model, None,
            )?))
        }
        "local-llama" => local_llama(config, options.answer_model_file.as_deref()),
        other => Err(Error::config(
            "providers.chain.generation",
            format!(
                "`{other}` has no generation provider in this build; known: local-llama, \
                 openai, gemini, external, mock (features gate the local/API ones)"
            ),
        )),
    }
}

fn model_or(chosen: &Option<String>, default: &str) -> String {
    chosen
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .unwrap_or(default)
        .to_owned()
}

#[cfg(not(feature = "local-llama"))]
fn local_llama(_: &Config, _: Option<&std::path::Path>) -> Result<Arc<dyn GenerationProvider>> {
    Err(Error::config(
        "providers.chain.generation",
        "`local-llama` is not built into this binary; rebuild with \
         `cargo build --features local-llama` (or pick openai / gemini / mock)",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_or_trims_and_ignores_blank_overrides() {
        assert_eq!(model_or(&None, "default-model"), "default-model");
        assert_eq!(
            model_or(&Some("   ".into()), "default-model"),
            "default-model"
        );
        assert_eq!(
            model_or(&Some("  gpt-4.1  ".into()), "default-model"),
            "gpt-4.1"
        );
    }

    #[tokio::test]
    async fn build_trims_whitespace_padded_provider_names() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let options = EngineOptions::default();

        let single = Config {
            generation_provider: " mock ".into(),
            ..Config::default()
        };
        let chain = build(&single, &options, Arc::clone(&store)).await.unwrap();
        assert_eq!(chain.generators_len(), 1);

        let mut chained = Config {
            use_generation_chain: true,
            ..Config::default()
        };
        chained.providers.chain.generation = vec![" mock ".into()];
        let chain = build(&chained, &options, store).await.unwrap();
        assert_eq!(chain.generators_len(), 1);
    }
}
