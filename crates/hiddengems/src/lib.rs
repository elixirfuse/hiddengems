//! `hiddengems`: index files, search them by meaning and answer questions about them.
//!
//! This is the crate a program uses. [`Engine`] joins the parts that live in
//! `hiddengems-core` (store, parsers, pipelines) and `hiddengems-providers` (models), and
//! `hgem` is a command line over it. Nothing here prints. Settings and keys come from the
//! caller, or from `HG_*` variables with [`EngineOptions::from_env`] and [`Config::load`].
//!
//! The guide is `docs/library.md`.

pub mod embedder;
mod engine;
pub mod folders;
pub mod generator;
mod ingest;
mod keys;
#[cfg(target_os = "macos")]
mod mac_pages;
#[cfg(feature = "meetings")]
pub mod meetings;
pub mod options;
mod prune;
mod reindex;
pub mod servers;
pub mod setup;
mod slot;
mod translate;
mod vision;

pub use engine::{Engine, SearchHit, SearchOptions, scanned_page};
pub use folders::{
    Changes, FolderCheck, FolderState, IgnoreRule, Ignoring, Place, PlaceKind, Watching,
    suggested_folders,
};
pub use ingest::{
    Failure, FileOutcome, FileReport, IngestEvent, IngestOptions, IngestReport, MAX_FILE_BYTES,
};
pub use options::EngineOptions;
pub use prune::{Pruned, PrunedFile};
pub use reindex::Reindexed;
pub use translate::{Language, TranslateOutcome};

pub use hiddengems_core;
pub use hiddengems_core::config::Config;
pub use hiddengems_core::contract::{ChatMessage, ChatRole, ScoredChunk, SourceRecord, SourceType};
pub use hiddengems_core::index::{IndexStatus, SkipReason};
pub use hiddengems_core::rag::{AnswerOptions, AnswerOutcome};
pub use hiddengems_core::store::{EverythingHit, SourceSummary, Translation};
pub use hiddengems_core::{Error, Result};

/// Keeps the examples in the guide compiling.
#[cfg(doctest)]
#[doc = include_str!("../../../docs/library.md")]
struct Guide;

/// The same for the longer examples.
#[cfg(doctest)]
#[doc = include_str!("../../../docs/library-examples.md")]
struct Examples;

/// The same for the front page of the documentation site.
#[cfg(doctest)]
#[doc = include_str!("../../../docs/README.md")]
struct Site;

/// Runs blocking work (files, SQLite, model loading) off the async threads. A panic in it
/// continues in the caller.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    joined(tokio::task::spawn_blocking(work).await)
}

/// The result of a task. A panic in it continues in the caller.
fn joined<T>(task: std::result::Result<Result<T>, tokio::task::JoinError>) -> Result<T> {
    match task {
        Ok(result) => result,
        Err(error) => match error.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            // The runtime is shutting down, or the work was given up.
            Err(error) => Err(Error::Io(std::io::Error::other(error))),
        },
    }
}
