//! Finding documents by their file, and dropping those whose file is gone (RV-21, IDX-20).

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hiddengems_core::error::Result;
use hiddengems_core::store::Store;

use crate::{Engine, blocking};

/// The result of [`Engine::prune`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pruned {
    pub removed: Vec<PrunedFile>,
    /// Folders left alone because nothing at all is in them, while the index has files from
    /// there. That is what a drive that is not connected looks like.
    pub empty_folders: Vec<PathBuf>,
}

/// A document that left the index because its file is gone.
#[derive(Clone, Debug, PartialEq)]
pub struct PrunedFile {
    pub document_id: String,
    /// Where the file was.
    pub path: PathBuf,
}

impl Engine {
    /// The id of the document that [`Self::ingest`] made from the file at `path`. Also works
    /// after the file was deleted.
    pub async fn document_at(&self, path: &Path) -> Result<Option<String>> {
        let (store, path) = (Arc::clone(&self.store), path.to_owned());
        blocking(move || {
            let uri = canonical(&path)?;
            Ok(store
                .file_location(&uri.to_string_lossy())?
                .map(|seen| seen.document_id))
        })
        .await
    }

    /// Takes documents out of the index whose file was under one of `folders` and is gone.
    /// Call it after [`Self::ingest`], so that a moved file is already indexed at its new
    /// place. A path that is not a folder is ignored. Documents that never had a file, such
    /// as transcripts, stay, and so does a file that only cannot be read at the moment.
    pub async fn prune(&self, folders: &[PathBuf]) -> Result<Pruned> {
        let (store, folders) = (Arc::clone(&self.store), folders.to_vec());
        blocking(move || {
            let mut pruned = Pruned::default();
            for folder in &folders {
                if let Ok(root) = std::fs::canonicalize(folder) {
                    let removed = &mut |file| pruned.removed.push(file);
                    let empty = prune(&store, &root, &root, removed)?;
                    pruned.empty_folders.extend(empty.then(|| folder.clone()));
                }
            }
            Ok(pruned)
        })
        .await
    }

    /// [`Self::prune`] for the watched folders. `scopes` are as for [`Self::changes`], and can
    /// be files and folders that are gone. A watched folder that is itself gone or cannot be
    /// read keeps its documents. Call it after [`Self::sync_files`].
    pub async fn prune_watched(&self, scopes: &[PathBuf]) -> Result<Pruned> {
        let (store, scopes) = (Arc::clone(&self.store), scopes.to_vec());
        blocking(move || {
            let mut pruned = Pruned::default();
            let watched = store.watched_folders()?;
            for scope in scopes {
                let scope = canonical(&scope)?;
                let root = watched.iter().map(Path::new);
                if let Some(root) = root.into_iter().find(|root| scope.starts_with(root)) {
                    let removed = &mut |file| pruned.removed.push(file);
                    let empty = prune(&store, root, &scope, removed)?;
                    pruned.empty_folders.extend(empty.then(|| root.to_owned()));
                }
            }
            Ok(pruned)
        })
        .await
    }
}

/// Drops what is gone at and below `scope`, which is `root` or something in it. True when
/// documents stayed because nothing at all is in `root`.
fn prune(
    store: &Store,
    root: &Path,
    scope: &Path,
    removed: &mut dyn FnMut(PrunedFile),
) -> Result<bool> {
    if root_state(root) == RootState::Unreadable {
        return Ok(false);
    }
    let uri = scope.to_string_lossy();
    let mut documents = store.file_locations_below(&uri)?;
    documents.extend(store.file_location(&uri)?);
    for seen in documents {
        let path = PathBuf::from(&seen.canonical_uri);
        if !is_gone(store, &path)? {
            continue;
        }
        // Every time, because a drive can go while this runs, and all its files with it.
        match root_state(root) {
            RootState::Unreadable => return Ok(false),
            RootState::Empty => return Ok(true),
            RootState::HasEntries => {}
        }
        if store.delete_source(&seen.document_id)? {
            removed(PrunedFile {
                document_id: seen.document_id,
                path,
            });
        }
    }
    let mut stamped = store.stamped_below(&uri)?;
    stamped.push(uri.into_owned());
    for uri in stamped {
        if is_gone(store, Path::new(&uri))? {
            if root_state(root) != RootState::HasEntries {
                return Ok(false);
            }
            store.forget_file_stamp(&uri)?;
        }
    }
    Ok(false)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RootState {
    Unreadable,
    /// Also what the place of a drive that is not connected looks like.
    Empty,
    HasEntries,
}

fn root_state(root: &Path) -> RootState {
    match std::fs::read_dir(root).map(|mut entries| entries.next()) {
        Ok(Some(Ok(_))) => RootState::HasEntries,
        Ok(None) => RootState::Empty,
        Ok(Some(Err(_))) | Err(_) => RootState::Unreadable,
    }
}

/// Only a clear answer counts: a missing permission or a failing disk is not a deletion.
fn is_gone(store: &Store, path: &Path) -> Result<bool> {
    // The index stores paths as text. In a name that was not valid Unicode some characters
    // were replaced, so the file cannot be looked up.
    if path.to_string_lossy().contains(char::REPLACEMENT_CHARACTER) {
        return Ok(false);
    }
    match std::fs::canonicalize(path) {
        Ok(now) if now == path => Ok(false),
        // Renamed in letter case only: the old name still opens the file. The old document
        // is a duplicate once the new name is indexed.
        Ok(now) => Ok(store.file_location(&now.to_string_lossy())?.is_some()),
        Err(error) => Ok(
            matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
                && !is_offloaded(path),
        ),
    }
}

/// Up to macOS 13, iCloud Drive replaces a file it takes off the disk with `.<name>.icloud`.
pub(crate) fn is_offloaded(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        path.with_file_name(format!(".{}.icloud", name.to_string_lossy()))
            .exists()
    })
}

/// `path` as ingest stored it. When the file is gone, its nearest existing folder is
/// resolved and the rest is taken as typed.
pub(crate) fn canonical(path: &Path) -> std::io::Result<PathBuf> {
    let full = std::path::absolute(path)?;
    for folder in full.ancestors() {
        if let Ok(real) = std::fs::canonicalize(folder) {
            let rest = full.strip_prefix(folder).unwrap_or(Path::new(""));
            // Joining an empty rest would add a trailing separator.
            return Ok(if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(rest)
            });
        }
    }
    Ok(full)
}

#[cfg(test)]
mod tests {
    use hiddengems_core::contract::{SourceRecord, SourceType};
    use hiddengems_core::store::{FileStamp, StampOutcome};

    use super::*;

    /// Each name is a document and has a stamp, and only `there` are files.
    fn library(root: &Path, names: &[&str], there: &[&str]) -> Store {
        let store = Store::open_in_memory().unwrap();
        for name in names {
            let uri = root.join(name).to_string_lossy().into_owned();
            let record = SourceRecord {
                document_id: (*name).into(),
                content: "text".into(),
                source_link: uri.clone(),
                source_type: SourceType::Text,
                timestamp: 0,
                document_name: None,
                image: None,
                mime_type: None,
                user_id: String::new(),
                embedding_model_id: String::new(),
            };
            store.insert_source(&record, "h").unwrap();
            store.record_file_location(&uri, name, "h").unwrap();
            let stamp = FileStamp {
                size_bytes: 4,
                modified_ns: 0,
                reader: String::new(),
                outcome: StampOutcome::Indexed,
            };
            store.put_file_stamp(&uri, &stamp).unwrap();
        }
        for name in there {
            std::fs::write(root.join(name), "text").unwrap();
        }
        store
    }

    #[test]
    fn a_drive_that_goes_while_it_is_checked_keeps_its_documents() {
        // Some systems leave the empty folder that the drive was mounted at.
        for stays_empty in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap().join("drive");
            std::fs::create_dir(&root).unwrap();
            let store = library(&root, &["a", "b", "c"], &["b", "c"]);
            let mut removed = Vec::new();
            let empty = prune(&store, &root, &root, &mut |file| {
                removed.push(file.document_id);
                if removed.len() == 1 {
                    std::fs::rename(&root, dir.path().join("away")).unwrap();
                    if stays_empty {
                        std::fs::create_dir(&root).unwrap();
                    }
                }
            });
            assert_eq!(empty.unwrap(), stays_empty);
            assert_eq!(removed, ["a"]);
            let uri = root.to_string_lossy();
            assert_eq!(store.file_locations_below(&uri).unwrap().len(), 2);
            assert_eq!(store.stamped_below(&uri).unwrap().len(), 3);
        }
    }

    #[test]
    fn a_drive_that_goes_after_its_documents_were_checked_keeps_its_stamps() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap().join("drive");
        std::fs::create_dir(&root).unwrap();
        let store = library(&root, &["a", "b"], &["a"]);
        // Taken out by hand: without its stamp it would come back.
        let by_hand = root.join("a").to_string_lossy().into_owned();
        store.delete_source("a").unwrap();
        prune(&store, &root, &root, &mut |_| {
            std::fs::rename(&root, dir.path().join("away")).unwrap();
        })
        .unwrap();
        assert!(store.source("b").unwrap().is_none(), "it was gone before");
        assert!(store.file_stamp(&by_hand).unwrap().is_some());
    }
}
