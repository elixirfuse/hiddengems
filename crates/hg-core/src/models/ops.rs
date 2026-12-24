//! `hgem models list` (IDX-17): surveys the models directory into one row per known or
//! recorded model — installed state, bytes on disk, refcount — plus the catalog entries
//! that are not installed and directories the manifest does not account for.

use std::collections::BTreeSet;
use std::path::Path;

use super::catalog::ModelEntry;
use super::manifest::ModelManifest;
use crate::error::Result;

/// Installation state of a model set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModelState {
    /// Every pinned file is present at its expected size (or, for unpinned tiers, the
    /// directory holds files). Listing stays cheap; `verify` checks the hashes.
    Installed,
    /// The directory exists but is missing files (or a recorded model lost its files).
    Partial,
    /// Nothing on disk for this catalog entry / record.
    Missing,
    /// A directory under the models dir the manifest and catalog do not account for.
    /// Never touched by `gc`; `remove` handles it explicitly.
    Untracked,
}

/// One surveyed model row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub revision: String,
    pub role: String,
    pub description: String,
    pub state: ModelState,
    /// Holder names; the refcount is this list's length (manifest.json `references`).
    pub refs: Vec<String>,
    /// Actual bytes of the model directory (partials excluded), 0 when absent.
    pub size_on_disk: u64,
    /// Sum of the pinned expected sizes; `None` for unpinned tiers and bare records.
    pub expected_bytes: Option<u64>,
    /// Whether `hgem models download <id>` can fetch this set.
    pub downloadable: bool,
}

/// Surveys `models_dir` against `entries` (the catalog). Reads the manifest without
/// taking the advisory lock: listing never mutates.
pub fn survey(models_dir: &Path, entries: &[ModelEntry]) -> Result<Vec<ModelInfo>> {
    let manifest = ModelManifest::load(models_dir)?;
    let mut rows = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    for entry in entries {
        seen.insert(entry.id.to_owned());
        let dir = models_dir.join(&entry.id);
        let refs = manifest
            .model(&entry.id)
            .map(|record| record.references.clone())
            .unwrap_or_default();
        let revision = manifest
            .model(&entry.id)
            .map(|record| record.revision.clone())
            .filter(|revision| !revision.is_empty())
            .unwrap_or_else(|| entry.revision.to_owned());
        let expected_bytes =
            (!entry.files.is_empty()).then(|| entry.files.iter().map(|file| file.size).sum());

        let (state, size_on_disk) = if entry.files.is_empty() {
            let size = dir_size(&dir);
            let state = if dir.is_dir() && size > 0 {
                ModelState::Installed
            } else {
                ModelState::Missing
            };
            (state, size)
        } else {
            let complete = entry.files.iter().all(|file| {
                std::fs::metadata(super::local_path(models_dir, &entry.id, file))
                    .map(|meta| meta.len() == file.size)
                    .unwrap_or(false)
            });
            let size = dir_size(&dir);
            let state = if complete {
                ModelState::Installed
            } else if dir.is_dir() {
                ModelState::Partial
            } else {
                ModelState::Missing
            };
            (state, size)
        };

        rows.push(ModelInfo {
            id: entry.id.to_owned(),
            revision,
            role: entry.role.to_owned(),
            description: entry.description.to_owned(),
            state,
            refs,
            size_on_disk,
            expected_bytes,
            downloadable: entry.downloadable(),
        });
    }

    // Manifest records the catalog does not know (hand-seeded dirs, older writes).
    for (id, record) in &manifest.models {
        if seen.contains(id) {
            continue;
        }
        let dir = models_dir.join(id);
        let size = dir_size(&dir);
        rows.push(ModelInfo {
            id: id.clone(),
            revision: if record.revision.is_empty() {
                "main".to_owned()
            } else {
                record.revision.clone()
            },
            role: "recorded".to_owned(),
            description: "recorded in manifest.json".to_owned(),
            state: if dir.is_dir() && size > 0 {
                ModelState::Installed
            } else {
                ModelState::Partial
            },
            refs: record.references.clone(),
            size_on_disk: size,
            expected_bytes: None,
            downloadable: false,
        });
        seen.insert(id.clone());
    }

    // Directories neither the catalog nor the manifest accounts for.
    if let Ok(entries_on_disk) = std::fs::read_dir(models_dir) {
        for found in entries_on_disk.flatten() {
            let path = found.path();
            let Some(name) = found.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !path.is_dir() || seen.contains(&name) {
                continue;
            }
            rows.push(ModelInfo {
                id: name.clone(),
                revision: "-".to_owned(),
                role: "unknown".to_owned(),
                description: "not in the manifest or catalog".to_owned(),
                state: ModelState::Untracked,
                refs: Vec::new(),
                size_on_disk: dir_size(&path),
                expected_bytes: None,
                downloadable: false,
            });
        }
    }

    rows.sort_by(|a, b| (a.state, a.id.as_str()).cmp(&(b.state, b.id.as_str())));
    Ok(rows)
}

/// Total bytes of every regular file under `dir` (recursive, `.part` partials
/// excluded — they are `gc`'s concern, not the model's size).
pub(super) fn dir_size(dir: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return 0;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "part") {
                return 0;
            }
            let Ok(ft) = entry.file_type() else {
                return 0;
            };
            if ft.is_symlink() {
                0
            } else if ft.is_dir() {
                dir_size(&path)
            } else if ft.is_file() {
                entry.metadata().map(|meta| meta.len()).unwrap_or(0)
            } else {
                0
            }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::test_file;

    fn pinned_entry(id: &str, files: &[(&'static str, u64)]) -> ModelEntry {
        ModelEntry {
            id: id.to_owned(),
            revision: "main".to_owned(),
            role: "embedding".to_owned(),
            description: "pinned test entry".to_owned(),
            files: files
                .iter()
                .map(|(path, size)| test_file(path, *size, ""))
                .collect(),
        }
    }

    fn tier_entry(id: &str) -> ModelEntry {
        ModelEntry {
            id: id.to_owned(),
            revision: "main".to_owned(),
            role: "generation".to_owned(),
            description: "unpinned tier".to_owned(),
            files: Vec::new(),
        }
    }

    fn seed_file(models_dir: &Path, model: &str, name: &str, bytes: &[u8]) {
        let dir = models_dir.join(model);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), bytes).unwrap();
    }

    #[test]
    fn survey_reports_installed_missing_partial_and_untracked() {
        let dir = tempfile::tempdir().unwrap();
        let entries = vec![
            pinned_entry("pinned", &[("a.bin", 3), ("b.bin", 4)]),
            tier_entry("tier"),
        ];

        // Nothing on disk yet.
        let rows = survey(dir.path(), &entries).unwrap();
        assert_eq!(rows[0].id, "pinned");
        assert_eq!(rows[0].state, ModelState::Missing);
        assert_eq!(rows[0].expected_bytes, Some(7));
        assert!(rows[0].downloadable);
        assert_eq!(rows[1].id, "tier");
        assert_eq!(rows[1].state, ModelState::Missing);
        assert!(!rows[1].downloadable);

        // Half the pinned set: partial.
        seed_file(dir.path(), "pinned", "a.bin", b"abc");
        let rows = survey(dir.path(), &entries).unwrap();
        assert_eq!(rows[0].state, ModelState::Partial);
        assert_eq!(rows[0].size_on_disk, 3);

        // Complete + an untracked directory the manifest never recorded.
        seed_file(dir.path(), "pinned", "b.bin", b"defg");
        seed_file(dir.path(), "stray", "orphan.bin", b"zz");
        let rows = survey(dir.path(), &entries).unwrap();
        assert_eq!(rows[0].state, ModelState::Installed);
        assert_eq!(rows[0].size_on_disk, 7);
        let last = rows.last().unwrap();
        assert_eq!(last.id, "stray");
        assert_eq!(last.state, ModelState::Untracked);
        assert_eq!(last.size_on_disk, 2);
    }

    #[test]
    fn recorded_manifest_models_show_their_refs_and_revision() {
        let dir = tempfile::tempdir().unwrap();
        seed_file(dir.path(), "seeded", "weights.bin", b"1234567");
        let mut manifest = ModelManifest::load(dir.path()).unwrap();
        manifest.record_model("seeded", "r42", &["test/repo/weights.bin".to_owned()]);
        manifest.register_ref("seeded", "index");
        manifest.save(dir.path()).unwrap();

        let rows = survey(dir.path(), &[]).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "seeded");
        assert_eq!(rows[0].revision, "r42");
        assert_eq!(rows[0].refs, vec!["index"]);
        assert_eq!(rows[0].state, ModelState::Installed);
        assert_eq!(rows[0].size_on_disk, 7);
        assert!(!rows[0].downloadable);
    }

    #[test]
    fn pinned_sizes_disagreeing_with_disk_are_partial_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let entries = vec![pinned_entry("pinned", &[("a.bin", 3)])];
        seed_file(dir.path(), "pinned", "a.bin", b"wrong size!");
        let rows = survey(dir.path(), &entries).unwrap();
        assert_eq!(rows[0].state, ModelState::Partial);
    }

    #[test]
    fn missing_models_dir_surveys_to_the_catalog_only() {
        let dir = tempfile::tempdir().unwrap();
        let nowhere = dir.path().join("does-not-exist");
        let entries = vec![tier_entry("tier")];
        let rows = survey(&nowhere, &entries).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].state, ModelState::Missing);
    }
}
