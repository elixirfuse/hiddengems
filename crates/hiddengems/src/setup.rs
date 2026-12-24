//! Which models are still to download before search and answers work without a network. Nothing
//! here downloads: that is [`ensure_model`](hiddengems_core::models::ensure_model), once a
//! person has agreed.

use std::path::Path;

use hiddengems_core::config::Config;
use hiddengems_core::error::Result;
use hiddengems_core::models::{
    self, ANSWER_MODEL_NAME, COREML_MODEL_NAME, LOCAL_MODEL_NAME, ModelEntry,
};
use hiddengems_providers::generation::preflight::{self, Decision, TIERS, Tier};

use crate::embedder::{self, core_ml_supported};
use crate::{EngineOptions, blocking};

/// The models that `config` uses on this computer and that are not here yet. Empty when all are,
/// or when a server does the work.
pub fn missing(config: &Config, options: &EngineOptions) -> Vec<ModelEntry> {
    let mut entries = Vec::new();
    if uses_search_model(config, options) {
        entries = search_models();
        entries.retain(|entry| !installed(&config.models_dir(), entry));
    }
    let own_answer_model = options.fake_answer_model || options.answer_model_file.is_some();
    let answers_here = cfg!(feature = "local-llama")
        && config
            .generation_order()
            .iter()
            .any(|name| name.trim() == "local-llama");
    if answers_here && !own_answer_model && !has_answer_model(config) {
        entries.extend(answer_model(config));
    }
    entries
}

/// Whether search runs on the Neural Engine, or only after [`prepare_core_ml`]. `None` if it
/// cannot run there, or its model is not here.
pub fn core_ml_prepared(config: &Config, options: &EngineOptions) -> Option<bool> {
    uses_search_model(config, options)
        .then(|| embedder::core_ml_prepared(config))
        .flatten()
}

/// Prepares search on the Neural Engine for this program, which takes about half a minute, once. Search
/// works without it, on the processor.
pub async fn prepare_core_ml(config: &Config, options: &EngineOptions) -> Result<()> {
    let (config, options) = (config.clone(), options.clone());
    blocking(move || embedder::prepare_core_ml(&config, &options)).await
}

fn uses_search_model(config: &Config, options: &EngineOptions) -> bool {
    let own = options.fake_search_model || options.search_model_dir.is_some();
    config.embedding_provider.trim() == "local-onnx" && !own
}

/// What search needs. The first one is enough, the others make it faster.
pub fn search_models() -> Vec<ModelEntry> {
    let core_ml = core_ml_supported().then_some(COREML_MODEL_NAME);
    std::iter::once(LOCAL_MODEL_NAME)
        .chain(core_ml)
        .filter_map(models::catalog_entry)
        .collect()
}

/// The answer model to download: the one the settings name, otherwise the usual one, or a
/// smaller one if this computer has little memory.
pub fn answer_model(config: &Config) -> Option<ModelEntry> {
    let wanted = config.providers.local_llama.tier.as_str();
    models::catalog_entry(answer_slug(wanted, preflight::total_ram()))
}

/// Every answer model that can be downloaded, the largest first.
pub fn answer_models() -> Vec<ModelEntry> {
    TIERS
        .iter()
        .filter_map(|tier| models::catalog_entry(tier.slug))
        .collect()
}

fn answer_slug(wanted: &str, total_ram: Option<u64>) -> &'static str {
    if let Some(tier) = TIERS.iter().find(|tier| tier.name == wanted) {
        return tier.slug;
    }
    let start = TIERS
        .iter()
        .position(|tier| tier.slug == ANSWER_MODEL_NAME)
        .unwrap_or(0);
    let smaller: Vec<_> = TIERS[start + 1..]
        .iter()
        .map(|tier| (tier.name, tier.approx_bytes))
        .collect();
    // Half, for the system and other programs. What is free right now says little about later.
    let ram = total_ram.map(|bytes| bytes / 2);
    match preflight::decide(ram, TIERS[start].approx_bytes, &smaller) {
        Decision::Proceed => ANSWER_MODEL_NAME,
        // The smallest may still run once other programs are closed.
        Decision::Downgrade { .. } | Decision::Refuse { .. } => TIERS[TIERS.len() - 1].slug,
    }
}

/// Whether there is an answer model that the settings allow. A named size is never replaced by
/// another one that is installed.
pub fn has_answer_model(config: &Config) -> bool {
    let llama = &config.providers.local_llama;
    let allowed = |tier: &&Tier| llama.tier == "auto" || tier.name == llama.tier;
    llama.model_path.is_some()
        || TIERS.iter().filter(allowed).any(|tier| {
            let folder = config.models_dir().join(tier.slug);
            folder.join("model.gguf").is_file()
        })
}

/// Size only: hashing gigabytes takes long, and the downloader already verified what it wrote.
pub fn installed(models_dir: &Path, entry: &ModelEntry) -> bool {
    entry.files.iter().all(|file| {
        models::local_path(models_dir, &entry.id, file)
            .metadata()
            .is_ok_and(|meta| meta.len() == file.size)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn config(dir: &Path) -> Config {
        Config {
            data_dir: dir.to_path_buf(),
            ..Config::default()
        }
    }

    fn ids(config: &Config, options: &EngineOptions) -> Vec<String> {
        let entries = missing(config, options).into_iter();
        entries.map(|entry| entry.id).collect()
    }

    #[test]
    fn a_small_computer_gets_the_small_answer_model() {
        assert_eq!(answer_slug("auto", Some(8 * GIB)), "gemma-3-4b-it-gguf");
        assert_eq!(answer_slug("auto", Some(4 * GIB)), "gemma-3-1b-it-gguf");
        assert_eq!(answer_slug("auto", Some(GIB)), "gemma-3-1b-it-gguf");
        assert_eq!(answer_slug("auto", None), ANSWER_MODEL_NAME);
        // More memory does not mean a much larger download, unless someone asks for it.
        assert_eq!(answer_slug("auto", Some(128 * GIB)), ANSWER_MODEL_NAME);
        assert_eq!(answer_slug("12b", Some(8 * GIB)), "gemma-4-12b-it-gguf");
    }

    #[test]
    fn every_size_can_be_downloaded_and_is_as_large_as_expected() {
        for tier in TIERS {
            let entry = models::catalog_entry(tier.slug).unwrap();
            let bytes: u64 = entry.files.iter().map(|file| file.size).sum();
            assert!(bytes > 0 && bytes.abs_diff(tier.approx_bytes) < tier.approx_bytes / 20);
        }
    }

    #[test]
    fn only_what_is_used_here_and_not_there_yet_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(dir.path());
        let options = EngineOptions::default();
        assert!(ids(&config, &options).contains(&LOCAL_MODEL_NAME.to_owned()));

        let answers = |config: &Config| {
            let ids = ids(config, &options);
            ids.iter().any(|id| id.ends_with("-gguf"))
        };
        assert_eq!(answers(&config), cfg!(feature = "local-llama"));
        let folder = config.models_dir().join("gemma-3-1b-it-gguf");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("model.gguf"), "x").unwrap();
        assert!(!answers(&config));
        config.providers.local_llama.tier = "4b".to_owned();
        assert_eq!(answers(&config), cfg!(feature = "local-llama"));

        // Others do the work.
        config.embedding_provider = "openai".to_owned();
        config.generation_provider = "gemini".to_owned();
        config.providers.chain.generation = Vec::new();
        assert!(ids(&config, &options).is_empty());
    }
}
