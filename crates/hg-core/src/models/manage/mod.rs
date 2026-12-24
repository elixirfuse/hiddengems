//! The mutating model operations (IDX-17): reference registration, `remove`, and `gc`
//! (roadmap §1 "Refcounting & GC"). Every mutation runs under the advisory
//! [`.manifest.lock`](super::lock::ManifestLock), so concurrent `hgem` processes
//! serialize their manifest writes. Deleting also takes the model's
//! [`DownloadLock`]: a model that is being downloaded is not garbage.
//!
//! GC semantics (roadmap §1): a tracked model with a zero refcount is
//! unreferenced — its directory, its manifest record and its file records are removed,
//! as are stale `.part` partial downloads in the folders of models from the manifest or the
//! catalog. Everything else is left alone (no silent deletion of untracked
//! data; `remove` handles those explicitly).

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use super::catalog;
use super::lock::{DownloadLock, ManifestLock};
use super::manifest::{ModelManifest, ModelRecord};
use super::ops;
use super::source::STAGING_NAME;
use crate::error::{Error, Result};

/// What `remove` decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoveVerdict {
    /// The model directory and its manifest records are gone.
    Removed { id: String, bytes: u64 },
    /// The model is still referenced; the holder names are what the CLI prints.
    Refused { id: String, refs: Vec<String> },
}

/// Registers `holder` as a user of model `id` in the manifest (idempotent; creates the
/// record when the model was never written down, e.g. a pre-seeded directory). This is
/// what `hgem ingest` / `hgem ask` call at provider-build time (IDX-17 refcounting).
pub fn register_ref(models_dir: &Path, id: &str, holder: &str) -> Result<usize> {
    validate_model_id(id)?;
    let _lock = ManifestLock::acquire(models_dir)?;
    let mut manifest = ModelManifest::load(models_dir)?;
    let refcount = manifest.register_ref(id, holder);
    manifest.save(models_dir)?;
    Ok(refcount)
}

/// Checks AND registers in one locked step (concurrency follow-up "reserve the selected
/// model before GC can remove it"): the caller has picked `models_dir/<id>` for use;
/// the reservation lands before the model is opened, so an interleaved `gc` sees the
/// refcount and leaves the directory alone. The record is created when missing.
/// Returns whether this call added the reference. If the load then fails, undo with
/// [`release`] only when it did: a reference an earlier run registered is not ours to
/// drop, or a bad dylib would hand a model in use to `gc`.
pub fn reserve(models_dir: &Path, id: &str, holder: &str) -> Result<bool> {
    validate_model_id(id)?;
    let _lock = ManifestLock::acquire(models_dir)?;
    if !has_exact_dir(models_dir, id) {
        return Err(Error::config(
            "models",
            format!(
                "no model `{id}` under {}; run `hgem models list`",
                models_dir.display()
            ),
        ));
    }
    let mut manifest = ModelManifest::load(models_dir)?;
    let held = manifest
        .model(id)
        .is_some_and(|record| record.references.iter().any(|existing| existing == holder));
    manifest.register_ref(id, holder);
    manifest.save(models_dir)?;
    Ok(!held)
}

/// Releases a [`reserve`] registration (the load failed, so the model must stay
/// reclaimable). `register_ref` remains for callers that hold the model already and
/// cannot undo.
pub fn release(models_dir: &Path, id: &str, holder: &str) -> Result<()> {
    validate_model_id(id)?;
    let _lock = ManifestLock::acquire(models_dir)?;
    let mut manifest = ModelManifest::load(models_dir)?;
    manifest.release_ref(id, holder);
    if manifest.model(id).is_some_and(is_placeholder) {
        manifest.remove_model(id);
    }
    manifest.save(models_dir)?;
    Ok(())
}

/// A record that only ever carried a reference: `hgem` did not download these files, the
/// user placed them, so an empty reference list does not make them `gc`'s to delete.
fn is_placeholder(record: &ModelRecord) -> bool {
    record.references.is_empty() && record.files.is_empty() && record.revision.is_empty()
}

/// Whether `models_dir` lists a directory spelled exactly `id`. `is_dir` alone also finds
/// other letter cases on macOS and Windows, and the reference check would then look up a
/// name the manifest does not have and allow the deletion.
fn has_exact_dir(models_dir: &Path, id: &str) -> bool {
    std::fs::read_dir(models_dir).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.file_name() == id && entry.path().is_dir())
    })
}

/// Removes model `id`'s directory and manifest records. A referenced model is refused
/// unless `force`; the refusal names the holders (the acceptance criterion).
pub fn remove(models_dir: &Path, id: &str, force: bool) -> Result<RemoveVerdict> {
    validate_model_id(id)?;
    let _lock = ManifestLock::acquire(models_dir)?;
    let mut manifest = ModelManifest::load(models_dir)?;
    let record = manifest.model(id);

    if record.is_none() && !has_exact_dir(models_dir, id) {
        return Err(Error::config(
            "models",
            format!(
                "no model `{id}` under {}; run `hgem models list`",
                models_dir.display()
            ),
        ));
    }

    let refs = record
        .map(|record| record.references.clone())
        .unwrap_or_default();
    if !refs.is_empty() && !force {
        return Ok(RemoveVerdict::Refused {
            id: id.to_owned(),
            refs,
        });
    }

    let Some(bytes) = delete_model(models_dir, id)? else {
        return Err(Error::config(
            "models",
            format!("model `{id}` is being downloaded; stop the download first"),
        ));
    };
    manifest.remove_model(id);
    manifest.save(models_dir)?;
    Ok(RemoveVerdict::Removed {
        id: id.to_owned(),
        bytes,
    })
}

/// Model ids double as directory names: they must be a single ordinary component, or a
/// crafted id (`../`, absolute paths, separators, a Windows drive like `C:`) could delete
/// outside the models dir.
pub(super) fn validate_model_id(id: &str) -> Result<()> {
    let mut components = Path::new(id).components();
    let ordinary = matches!(components.next(), Some(Component::Normal(_)))
        && components.next().is_none()
        && !id.contains(['/', '\\', '\0']);
    if ordinary {
        Ok(())
    } else {
        Err(Error::config(
            "models",
            format!("`{id}` is not a valid model id (single path component required)"),
        ))
    }
}

/// Deletes one model directory, refusing symlinked targets outright (a manifest or CLI
/// id must never delete through a link into arbitrary filesystem locations).
fn remove_model_dir(dir: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() {
        return Err(Error::config(
            "models",
            format!("refusing to remove {}: it is a symlink", dir.display()),
        ));
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

/// What `gc` reclaimed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GcOutcome {
    /// Ids of the removed unreferenced models (directory + records).
    pub models: Vec<String>,
    /// Number of stale `.part` partial downloads deleted.
    pub part_files: Vec<PathBuf>,
    /// Bytes reclaimed (directories + partials).
    pub bytes_reclaimed: u64,
}

/// Deletes unreferenced tracked models and stale `.part` partial downloads.
/// Referenced models, and directories the manifest does not track, are never touched. A
/// model that cannot be deleted is reported after the rest is collected and recorded.
pub fn gc(models_dir: &Path) -> Result<GcOutcome> {
    let _lock = ManifestLock::acquire(models_dir)?;
    let mut manifest = ModelManifest::load(models_dir)?;
    let mut outcome = GcOutcome::default();

    // A download that was stopped is in the catalog, but not in the manifest yet.
    let mut ours: HashSet<String> = manifest.models.keys().cloned().collect();
    ours.extend(catalog().into_iter().map(|entry| entry.id.to_string()));

    manifest.models.retain(|_, record| !is_placeholder(record));

    let unreferenced: Vec<String> = manifest
        .models
        .iter()
        .filter(|(_, record)| record.references.is_empty())
        .map(|(id, _)| id.clone())
        .collect();
    let mut refusal = None;
    for id in unreferenced {
        match delete_model(models_dir, &id) {
            Ok(None) => tracing::info!(target: "models", %id, "kept: it is being downloaded"),
            Ok(Some(bytes)) => {
                outcome.bytes_reclaimed += bytes;
                manifest.remove_model(&id);
                outcome.models.push(id);
            }
            Err(error) => refusal = refusal.or(Some(error)),
        }
    }

    for part in part_files(models_dir) {
        // Browsers end their own unfinished downloads in `.part` too.
        let Some(id) = model_of(models_dir, &part).filter(|id| ours.contains(id)) else {
            continue;
        };
        let Ok(Some(_download)) = DownloadLock::try_acquire(models_dir, &id) else {
            continue; // not stale: a download is writing it
        };
        let (bytes, removed) = if part.is_dir() {
            (ops::dir_size(&part), std::fs::remove_dir_all(&part))
        } else {
            let bytes = std::fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0);
            (bytes, std::fs::remove_file(&part))
        };
        match removed {
            Ok(()) => {
                outcome.part_files.push(part);
                outcome.bytes_reclaimed += bytes;
            }
            Err(error) => refusal = refusal.or(Some(error.into())),
        }
    }

    manifest.save(models_dir)?;
    refusal.map_or(Ok(outcome), Err)
}

/// Deletes the directory of one model and returns its size, or `None` without touching it
/// while a download is filling it.
fn delete_model(models_dir: &Path, id: &str) -> Result<Option<u64>> {
    validate_model_id(id)?;
    let Some(_download) = DownloadLock::try_acquire(models_dir, id)? else {
        return Ok(None);
    };
    let dir = models_dir.join(id);
    if let Ok(meta) = std::fs::symlink_metadata(&dir)
        && meta.file_type().is_symlink()
    {
        return Err(Error::config(
            "models",
            format!("refusing to remove {}: it is a symlink", dir.display()),
        ));
    }
    let bytes = ops::dir_size(&dir);
    if dir.is_dir() {
        remove_model_dir(&dir)?;
    }
    Ok(Some(bytes))
}

/// The model directory that `part` is in, if it is in one.
fn model_of(models_dir: &Path, part: &Path) -> Option<String> {
    let mut components = part.strip_prefix(models_dir).ok()?.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(id)), Some(_)) => Some(id.to_string_lossy().into_owned()),
        _ => None,
    }
}

/// Every partial download under `models_dir` (recursive): `*.part` files and the staging
/// folders of [`source`](super::source). Traversal never
/// follows symlinks, so a planted link cannot pull outside files into the cleanup.
fn part_files(models_dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(models_dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() && entry.file_name() == STAGING_NAME {
            found.push(path);
        } else if file_type.is_dir() {
            found.extend(part_files(&path));
        } else if !file_type.is_symlink() && path.extension().is_some_and(|ext| ext == "part") {
            found.push(path);
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod safety_tests;
#[cfg(test)]
mod tests;
