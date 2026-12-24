//! What is new or different in the watched folders, told from sizes and times.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use hiddengems_core::config::Config;
use hiddengems_core::error::Result;
use hiddengems_core::store::{StampOutcome, Store};

use super::ignored::Ignored;
use super::rules::{Reading, Rules, Seen};
use crate::ingest::{Look, expected_reader};

/// The result of [`Engine::changes`](crate::Engine::changes).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    /// To be read, for [`Engine::sync_files`](crate::Engine::sync_files). Those with the
    /// shortest way from the top come first.
    pub files: Vec<PathBuf>,
    /// One for each watched folder that was checked completely.
    pub folders: Vec<FolderCheck>,
}

/// A watched folder at the time of a check.
#[derive(Clone, Debug, PartialEq)]
pub struct FolderCheck {
    pub path: PathBuf,
    pub state: FolderState,
    /// Files that are indexed as they are now.
    pub up_to_date: usize,
    /// Files and folders that the system does not let this program read, and damaged or
    /// protected documents.
    pub unreadable: usize,
    /// Documents over [`MAX_DOCUMENT_BYTES`](super::MAX_DOCUMENT_BYTES).
    pub too_large: usize,
    /// Documents that would have to be downloaded first. They are left alone.
    pub online_only: usize,
}

impl FolderCheck {
    fn empty(path: &Path, state: FolderState) -> Self {
        Self {
            path: path.to_owned(),
            state,
            up_to_date: 0,
            unreadable: 0,
            too_large: 0,
            online_only: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FolderState {
    Ready,
    /// It is gone, or its drive does not answer. Its documents stay.
    Missing,
    /// The system does not let this program read it. Its documents stay.
    NotAllowed,
}

pub(super) fn changes(config: &Config, store: &Store, scopes: &[PathBuf]) -> Result<Changes> {
    let watched = store.watched_folders()?;
    let rules = Rules::new(Reading::Watched, &config.data_dir).without(Ignored::load(store)?);
    let mut check = Check {
        store,
        reader: expected_reader(config),
        changes: Changes::default(),
    };
    for scope in scopes {
        if watched.iter().any(|folder| Path::new(folder) == scope) {
            check.folder(&rules, scope)?;
            continue;
        }
        // What is gone is for `prune_watched`. A link is only followed to a watched place.
        let Ok(real) = std::fs::canonicalize(scope) else {
            continue;
        };
        let reached = watched
            .iter()
            .any(|folder| rules.reaches(Path::new(folder), &real));
        if reached {
            check.walk(&rules, &real)?;
        }
    }
    let mut changes = check.changes;
    // What someone put there themselves lies near the top. Below can be an unpacked archive
    // with thousands of files, which would keep it waiting for hours.
    changes
        .files
        .sort_by_cached_key(|file| (file.components().count(), file.clone()));
    changes.files.dedup();
    Ok(changes)
}

struct Check<'a> {
    store: &'a Store,
    reader: String,
    changes: Changes,
}

impl Check<'_> {
    fn folder(&mut self, rules: &Rules, path: &Path) -> Result<()> {
        let found = match std::fs::read_dir(path) {
            Ok(_) => self.walk(rules, path)?,
            Err(error) if error.kind() == ErrorKind::PermissionDenied => {
                FolderCheck::empty(path, FolderState::NotAllowed)
            }
            Err(_) => FolderCheck::empty(path, FolderState::Missing),
        };
        self.changes.folders.push(found);
        Ok(())
    }

    fn walk(&mut self, rules: &Rules, path: &Path) -> Result<FolderCheck> {
        let mut found = FolderCheck::empty(path, FolderState::Ready);
        let mut failed = None;
        rules.walk(path, |seen| match seen {
            Seen::Document(file, meta) if failed.is_none() => {
                match self.known(&file, Look::of(&meta)) {
                    Ok(None) => self.changes.files.push(file),
                    Ok(Some(StampOutcome::Indexed)) => found.up_to_date += 1,
                    Ok(Some(StampOutcome::Unreadable)) => found.unreadable += 1,
                    Ok(Some(StampOutcome::Removed)) => {}
                    Err(error) => failed = Some(error),
                }
            }
            Seen::Document(..) | Seen::Other => {}
            Seen::TooLarge(_) => found.too_large += 1,
            Seen::OnlineOnly(_) => found.online_only += 1,
            Seen::Unreadable(..) => found.unreadable += 1,
        });
        failed.map_or(Ok(found), Err)
    }

    /// What reading this file came to, unless it has to be read again.
    fn known(&self, file: &Path, look: Option<Look>) -> Result<Option<StampOutcome>> {
        let uri = file.to_string_lossy();
        let Some(stamp) = self.store.file_stamp(&uri)? else {
            return Ok(None);
        };
        if stamp.outcome == StampOutcome::Removed {
            return Ok(Some(stamp.outcome));
        }
        let same = look.is_some_and(|look| {
            look.size_bytes == stamp.size_bytes && look.modified_ns == stamp.modified_ns
        });
        if !same || stamp.reader != self.reader {
            return Ok(None);
        }
        // The document can have gone another way, for example through an older program.
        if stamp.outcome == StampOutcome::Indexed && self.store.file_location(&uri)?.is_none() {
            return Ok(None);
        }
        Ok(Some(stamp.outcome))
    }
}
