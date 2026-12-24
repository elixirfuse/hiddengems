//! Folders that are kept up to date.
//!
//! One round is [`Engine::changes`], which opens no file and loads no model,
//! [`Engine::sync_files`] for what it found, and [`Engine::prune_watched`]. They are apart so
//! that a program can let other work in between. With the feature `watch`,
//! `Engine::watch_changes` says when a round is due.

mod check;
mod ignored;
mod places;
mod rules;
#[cfg(feature = "watch")]
mod watch;

use std::io::{Error as IoError, ErrorKind};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hiddengems_core::error::Result;
use hiddengems_core::store::{StampOutcome, Watching as Stored};

pub use check::{Changes, FolderCheck, FolderState};
pub(crate) use ignored::Ignored;
pub use ignored::{IgnoreRule, Ignoring};
pub use places::{Place, PlaceKind, suggested_folders};
pub(crate) use rules::is_online_only;
pub use rules::{MAX_DOCUMENT_BYTES, Reading, Rules, Seen, is_document};
#[cfg(feature = "watch")]
pub use watch::{FolderWatcher, Noticed};

use crate::ingest::{IngestEvent, IngestReport};
use crate::{Engine, blocking};

/// The result of [`Engine::watch_folder`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Watching {
    /// `folder` is its real path, which the other methods take. It now also covers the
    /// `replaced` ones, which were watched before.
    Added {
        folder: PathBuf,
        replaced: Vec<PathBuf>,
    },
    /// This watched folder is the same one or contains it.
    Covered { by: PathBuf },
    /// The top of a drive. Most files there belong to the system or to other people.
    WholeDrive,
    /// It is where the index itself is kept.
    OwnData,
    /// It is in a watched folder, and a rule from [`Engine::ignored`] keeps it out.
    Ignored,
}

/// A path as the index stores it.
fn text(path: &Path) -> Result<&str> {
    let invalid = "the name is not valid text";
    path.to_str()
        .ok_or_else(|| IoError::new(ErrorKind::InvalidInput, invalid).into())
}

impl Engine {
    /// The rules for walking a folder, with what is ignored now.
    pub async fn rules(&self, reading: Reading) -> Result<Rules> {
        let (config, store) = (Arc::clone(&self.config), Arc::clone(&self.store));
        blocking(move || {
            Ok(Rules::new(reading, &config.data_dir).without(ignored::Ignored::load(&store)?))
        })
        .await
    }

    /// The folders that are kept up to date, in the order of their paths.
    pub async fn watched_folders(&self) -> Result<Vec<PathBuf>> {
        let store = Arc::clone(&self.store);
        blocking(move || {
            let folders = store.watched_folders()?;
            Ok(folders.into_iter().map(PathBuf::from).collect())
        })
        .await
    }

    /// Adds `folder` to those that are kept up to date. Reads nothing in it yet.
    pub async fn watch_folder(&self, folder: &Path) -> Result<Watching> {
        let (store, folder) = (Arc::clone(&self.store), folder.to_owned());
        let own = self.config.data_dir.clone();
        blocking(move || {
            let real = std::fs::canonicalize(&folder)?;
            if !real.is_dir() {
                return Err(IoError::from(ErrorKind::NotADirectory).into());
            }
            if real.parent().is_none() {
                return Ok(Watching::WholeDrive);
            }
            if std::fs::canonicalize(own).is_ok_and(|own| real.starts_with(own)) {
                return Ok(Watching::OwnData);
            }
            let path = text(&real)?;
            Ok(match store.watch_folder(path)? {
                Stored::Added { replaced } => Watching::Added {
                    replaced: replaced.into_iter().map(PathBuf::from).collect(),
                    folder: real,
                },
                Stored::Covered { by } => {
                    let by = PathBuf::from(by);
                    if ignored::Ignored::load(&store)?.hides(&by, &real, true) {
                        Watching::Ignored
                    } else {
                        Watching::Covered { by }
                    }
                }
            })
        })
        .await
    }

    /// Stops keeping a folder up to date. `folder` is a path from [`Self::watched_folders`],
    /// and does not have to exist any more. With `remove_documents`, everything in the index
    /// that came from a file in it goes too. False when it was not watched.
    pub async fn unwatch_folder(&self, folder: &Path, remove_documents: bool) -> Result<bool> {
        let (store, folder) = (Arc::clone(&self.store), folder.to_owned());
        blocking(move || {
            let folder = folder.to_string_lossy();
            if !store.unwatch_folder(&folder)? {
                return Ok(false);
            }
            if remove_documents {
                for seen in store.file_locations_below(&folder)? {
                    store.delete_source(&seen.document_id)?;
                }
            }
            Ok(true)
        })
        .await
    }

    /// Looks for new and changed documents in `scopes`: watched folders, or single files and
    /// folders in one, such as those a file event names. Anything else is ignored. Reads
    /// names, sizes and times, and no file. Loads no model.
    pub async fn changes(&self, scopes: &[PathBuf]) -> Result<Changes> {
        let (config, store) = (Arc::clone(&self.config), Arc::clone(&self.store));
        let scopes = scopes.to_vec();
        blocking(move || check::changes(&config, &store, &scopes)).await
    }

    /// Indexes the files that [`Self::changes`] found. Like [`Self::ingest`], except that a
    /// document that was taken out by hand or is ignored stays out, also when it is taken out
    /// during the run. The report does not have it. Loads no model when `files` is empty.
    pub async fn sync_files(
        &self,
        files: &[PathBuf],
        on_event: impl FnMut(IngestEvent<'_>) -> ControlFlow<()>,
    ) -> Result<IngestReport> {
        if files.is_empty() {
            return Ok(IngestReport::default());
        }
        let (store, files) = (Arc::clone(&self.store), files.to_vec());
        // Someone may have removed or ignored one since the check.
        let find = move || {
            let mut wanted = Vec::with_capacity(files.len());
            let (watched, ignored) = (store.watched_folders()?, ignored::Ignored::load(&store)?);
            for file in files {
                let uri = file.to_string_lossy();
                let stamp = store.file_stamp(&uri)?;
                if ignored.hides_document(&watched, &uri) {
                    continue;
                }
                if stamp.is_none_or(|stamp| stamp.outcome != StampOutcome::Removed) {
                    wanted.push((file, None));
                }
            }
            Ok(wanted)
        };
        self.index_files(find, Vec::new(), true, on_event).await
    }
}
