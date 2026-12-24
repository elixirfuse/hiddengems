//! The `hgem` subcommand implementations: `ingest`/`query` (IDX-8), `ask` (IDX-14),
//! `gc` (IDX-15), `setup`, `models` (IDX-17), `config`, `reindex`, `remove`, `translate`,
//! `ignore` (IDX-22), `record`, `transcribe`, `meetings`, `insights` and `speakers` (AUD-10,
//! feature `audio`), `map` (IDX-16, feature `docmap`) and the
//! `pirateface` download source (feature `pirateface`).

pub mod ask;
pub mod config;
pub mod gc;
pub mod ignore;
pub mod ingest;
#[cfg(feature = "audio")]
pub mod insights;
#[cfg(feature = "docmap")]
pub mod map;
#[cfg(feature = "audio")]
pub mod meetings;
pub mod models;
#[cfg(feature = "pirateface")]
pub mod pirateface;
pub mod query;
#[cfg(feature = "audio")]
pub mod record;
pub mod reindex;
pub mod remove;
pub mod setup;
#[cfg(feature = "audio")]
pub mod speakers;
pub(crate) mod stream;
#[cfg(feature = "audio")]
pub mod transcribe;
pub mod translate;

use std::sync::OnceLock;

use anyhow::Context;

use hiddengems::{Engine, EngineOptions, Language};
use hiddengems_core::config::Config;

/// `config` with the `--offline` flag applied.
pub(crate) fn with_offline(config: &Config, offline: bool) -> Config {
    let mut config = config.clone();
    config.offline |= offline;
    config
}

/// The library over the index `config` names, with keys and paths from `HG_*` variables.
pub(crate) fn open_engine(config: &Config, offline: bool) -> anyhow::Result<Engine> {
    let config = with_offline(config, offline);
    block_on(Engine::open(config, engine_options())).context("opening the index")
}

/// What the `HG_*` variables say, for a command.
pub(crate) fn engine_options() -> EngineOptions {
    EngineOptions {
        short_lived: true,
        ..EngineOptions::from_env()
    }
}

/// The language in a command-line option.
pub(crate) fn language(text: &str) -> anyhow::Result<Language> {
    Language::new(text).with_context(|| {
        format!("unknown language `{text}`; use a code such as en, de or pt-BR, or an English name")
    })
}

/// Runs one future to completion on the shared tokio runtime (the CLI surface is sync;
/// the pipeline and providers are async).
pub(crate) fn block_on<F: std::future::Future>(future: F) -> F::Output {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| tokio::runtime::Runtime::new().expect("tokio runtime"))
        .block_on(future)
}

/// Asks on the terminal. False unless the answer is yes.
pub(crate) fn confirmed(question: &str, out: &mut dyn std::io::Write) -> anyhow::Result<bool> {
    write!(out, "{question} [y/N] ")?;
    out.flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}
