//! Files that are new at their path: whether one of them is a document that moved.

use std::path::{Path, PathBuf};

use hiddengems_core::error::Result;

use super::super::helpers::document_id_for;
use super::Indexer;
use crate::prune::is_offloaded;

impl Indexer {
    /// The id for a file that is not in the index. A file that was here before and moved away
    /// keeps the id of this path, and its text must not be replaced.
    pub(super) fn new_document_id(&self, uri: &str) -> Result<String> {
        let path = Path::new(uri);
        let mut document_id = document_id_for(uri, path);
        let mut other = 2;
        while self.store.is_document_of_another_file(&document_id, uri)? {
            document_id = document_id_for(&format!("{uri}#{other}"), path);
            other += 1;
        }
        Ok(document_id)
    }

    /// Relocates a moved or renamed file whose previous path no longer exists on disk.
    pub(super) fn try_relocate(
        &self,
        content_hash: &str,
        new_uri: &str,
        new_name: &str,
    ) -> Result<Option<String>> {
        for old in self.store.file_locations_by_hash(content_hash)? {
            if old.canonical_uri == new_uri {
                continue;
            }
            let gone = match std::fs::symlink_metadata(&old.canonical_uri) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    self.was_moved(Path::new(&old.canonical_uri))
                }
                // Case-only rename on APFS/NTFS: old path still resolves to the new real path,
                // but never let a symlink hijack another document's record.
                Ok(meta) if !meta.file_type().is_symlink() => {
                    std::fs::canonicalize(&old.canonical_uri)
                        .is_ok_and(|now| now == Path::new(new_uri))
                }
                _ => false,
            };
            if !gone
                || !self
                    .pipeline
                    .indexed_with_current_settings(&old.document_id)?
            {
                continue;
            }
            if self.store.relocate_document(
                &old.document_id,
                &old.canonical_uri,
                new_uri,
                new_name,
            )? {
                return Ok(Some(old.document_id));
            }
        }
        Ok(None)
    }

    /// Whether a missing file is really gone. A drive that is not plugged in takes the folder
    /// with it, or leaves an empty one. Below a watched folder, or one of this run, a missing
    /// folder has moved too: `prune` goes by the same sign, and what it takes out loses its
    /// translations. Anywhere else a whole folder that moved is indexed again.
    fn was_moved(&self, old: &Path) -> bool {
        let below = |folder: &&PathBuf| old.starts_with(folder);
        let mut folders = self.folders.iter().filter(below).map(PathBuf::as_path);
        (old.parent().is_some_and(has_entries) || folders.any(has_entries)) && !is_offloaded(old)
    }
}

fn has_entries(folder: &Path) -> bool {
    std::fs::read_dir(folder).is_ok_and(|mut entries| matches!(entries.next(), Some(Ok(_))))
}
