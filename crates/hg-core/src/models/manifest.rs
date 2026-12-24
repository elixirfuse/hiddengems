//! The model manifest (`<models_dir>/manifest.json`): what was downloaded, where
//! from, at what size, and who uses it. One JSON file at the models root with per-file
//! expected sizes and refcounted `references` per holder.
//!
//! Two record layers:
//! - [`ModelManifest::files`] — one [`FileRecord`] per downloaded remote file, keyed by
//!   `"<repo>/<path>"` (written by [`ModelManifest::record`], IDX-4).
//! - [`ModelManifest::models`] — one [`ModelRecord`] per model set, holding the revision,
//!   the file keys that belong to it, and its `references` (IDX-17 refcounting; the
//!   `references` list length IS the refcount).
//!
//! The format is additive and backward compatible: readers default missing `files`,
//! `models` and `references` to empty collections, so a pre-IDX-17 manifest loads as is.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::RemoteFile;
use crate::error::{Error, Result};

/// Manifest file name inside the models directory.
pub const MANIFEST_FILENAME: &str = "manifest.json";

/// Manifest describing what a models directory holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelManifest {
    pub schema_version: u32,
    /// Per-file records, keyed by `"<repo>/<path>"`, so the same tokenizer file fetched
    /// from two model sets is recorded once per source.
    #[serde(default)]
    pub files: BTreeMap<String, FileRecord>,
    /// Model-level records (IDX-17), keyed by the model id (the directory slug).
    #[serde(default)]
    pub models: BTreeMap<String, ModelRecord>,
}

/// One recorded file: where it came from and how big it should be.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileRecord {
    pub repo: String,
    pub remote_path: String,
    pub size: u64,
    /// Superseded by the model-level [`ModelRecord::references`] (IDX-17); kept for
    /// format stability — the writer still emits an empty list.
    #[serde(default)]
    pub references: Vec<String>,
}

/// One model set (IDX-17): the revision it was fetched at, the manifest file keys that
/// belong to it, and the holders that currently reference it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelRecord {
    /// The ref/branch the files were resolved from (a commit for the catalog pins; `main`
    /// in sets downloaded before pinning).
    #[serde(default)]
    pub revision: String,
    /// The `files` map keys (`"<repo>/<path>"`) this model set owns.
    #[serde(default)]
    pub files: Vec<String>,
    /// Holder names; the refcount is this list's length.
    #[serde(default)]
    pub references: Vec<String>,
}

impl ModelManifest {
    pub const SCHEMA_VERSION: u32 = 1;

    /// The manifest of `models_dir`; an empty one when the file does not exist yet.
    pub fn load(models_dir: &Path) -> Result<Self> {
        let path = models_dir.join(MANIFEST_FILENAME);
        if !path.is_file() {
            return Ok(Self {
                schema_version: Self::SCHEMA_VERSION,
                files: BTreeMap::new(),
                models: BTreeMap::new(),
            });
        }
        let text = std::fs::read_to_string(&path)?;
        serde_json::from_str(&text)
            .map_err(|e| Error::config(path.display().to_string(), e.to_string()))
    }

    /// Writes the manifest back atomically: the JSON lands in a sibling temporary file
    /// that is flushed and renamed over the live one, so a reader (the lock-free
    /// `hgem models list` survey) never sees a truncated or half-written document, and an
    /// interrupted save leaves the previous manifest intact.
    pub fn save(&self, models_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(models_dir)?;
        let path = models_dir.join(MANIFEST_FILENAME);
        let temp = models_dir.join(format!("{MANIFEST_FILENAME}.tmp"));
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| Error::config(MANIFEST_FILENAME, e.to_string()))?;
        let written = (|| -> Result<()> {
            use std::io::Write as _;
            let mut file = std::fs::File::create(&temp)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temp, &path)?;
            Ok(())
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written
    }

    /// Records a completed file.
    pub fn record(&mut self, file: &RemoteFile) {
        let key = manifest_key(file.repo, file.path);
        self.files.insert(
            key,
            FileRecord {
                repo: file.repo.to_owned(),
                remote_path: file.path.to_owned(),
                size: file.size,
                references: Vec::new(),
            },
        );
        self.schema_version = Self::SCHEMA_VERSION;
    }

    /// The recorded size of a file, if it was downloaded before.
    pub fn recorded_size(&self, repo: &str, path: &str) -> Option<u64> {
        self.files
            .get(&manifest_key(repo, path))
            .map(|record| record.size)
    }

    /// Upserts the model-level record, keeping any `references` the model already has
    /// (a re-download must not drop usage registrations).
    pub fn record_model(&mut self, id: &str, revision: &str, file_keys: &[String]) {
        let references = self
            .models
            .get(id)
            .map(|record| record.references.clone())
            .unwrap_or_default();
        self.models.insert(
            id.to_owned(),
            ModelRecord {
                revision: revision.to_owned(),
                files: file_keys.to_vec(),
                references,
            },
        );
        self.schema_version = Self::SCHEMA_VERSION;
    }

    /// The model-level record of `id`, if one exists.
    pub fn model(&self, id: &str) -> Option<&ModelRecord> {
        self.models.get(id)
    }

    /// Registers `holder` as a user of model `id` (idempotent; the record is created
    /// when missing, e.g. for a pre-seeded directory). Returns the new refcount.
    pub fn register_ref(&mut self, id: &str, holder: &str) -> usize {
        let record = self.models.entry(id.to_owned()).or_default();
        if !record.references.iter().any(|existing| existing == holder) {
            record.references.push(holder.to_owned());
        }
        record.references.len()
    }

    /// Releases `holder`'s reference on model `id`; returns the remaining refcount.
    pub fn release_ref(&mut self, id: &str, holder: &str) -> usize {
        match self.models.get_mut(id) {
            Some(record) => {
                record.references.retain(|existing| existing != holder);
                record.references.len()
            }
            None => 0,
        }
    }

    /// Drops the model record and every file record that belongs to it. Returns whether
    /// a record existed.
    pub fn remove_model(&mut self, id: &str) -> bool {
        let Some(record) = self.models.remove(id) else {
            return false;
        };
        for key in &record.files {
            let still_used = self
                .models
                .values()
                .any(|other| other.files.iter().any(|existing| existing == key));
            if !still_used {
                self.files.remove(key);
            }
        }
        true
    }
}

/// The `files` map key of a remote file: `"<repo>/<path>"`.
pub(crate) fn manifest_key(repo: &str, path: &str) -> String {
    format!("{repo}/{path}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{SHA_1234567, test_file};

    fn manifest_with_model(references: &[&str]) -> (ModelManifest, String) {
        let mut manifest = ModelManifest::default();
        let key = manifest_key("test/repo", "tokenizer.model");
        manifest.record(&test_file("tokenizer.model", 7, SHA_1234567));
        manifest.record_model("test-model", "main", std::slice::from_ref(&key));
        for holder in references {
            manifest.register_ref("test-model", holder);
        }
        (manifest, key)
    }

    #[test]
    fn model_records_round_trip_and_keep_references_on_re_record() {
        let (manifest, key) = manifest_with_model(&["index"]);
        assert_eq!(manifest.model("test-model").unwrap().revision, "main");
        assert_eq!(
            manifest.model("test-model").unwrap().files,
            vec![key.clone()]
        );
        assert_eq!(
            manifest.model("test-model").unwrap().references,
            vec!["index"]
        );

        // A re-record (re-download) keeps the usage registration.
        let mut manifest = manifest;
        manifest.record_model("test-model", "main", std::slice::from_ref(&key));
        assert_eq!(
            manifest.model("test-model").unwrap().references,
            vec!["index"]
        );

        let dir = tempfile::tempdir().unwrap();
        manifest.save(dir.path()).unwrap();
        let reloaded = ModelManifest::load(dir.path()).unwrap();
        assert_eq!(reloaded, manifest);
    }

    #[test]
    fn references_are_idempotent_and_releasable() {
        let mut manifest = ModelManifest::default();
        assert_eq!(manifest.register_ref("m", "index"), 1);
        assert_eq!(manifest.register_ref("m", "index"), 1, "same holder: no-op");
        assert_eq!(manifest.register_ref("m", "query"), 2);
        assert_eq!(manifest.release_ref("m", "index"), 1);
        assert_eq!(manifest.release_ref("m", "index"), 1, "already gone");
        assert_eq!(manifest.release_ref("missing", "index"), 0);
        assert_eq!(manifest.model("m").unwrap().references, vec!["query"]);
    }

    #[test]
    fn remove_model_drops_the_record_and_its_file_records() {
        let (mut manifest, key) = manifest_with_model(&[]);
        assert!(manifest.remove_model("test-model"));
        assert!(manifest.model("test-model").is_none());
        assert!(!manifest.files.contains_key(&key));
        assert!(!manifest.remove_model("test-model"), "already gone");
    }

    #[test]
    fn a_pre_idx17_manifest_without_model_records_loads() {
        // What the IDX-4 writer produced: files only, no `models` map.
        let text = r#"{
            "schema_version": 1,
            "files": {
                "google/embeddinggemma-2/tokenizer.model": {
                    "repo": "google/embeddinggemma-2",
                    "remote_path": "tokenizer.model",
                    "size": 4689013,
                    "references": []
                }
            }
        }"#;
        let manifest: ModelManifest = serde_json::from_str(text).unwrap();
        assert!(manifest.models.is_empty());
        assert_eq!(
            manifest.recorded_size("google/embeddinggemma-2", "tokenizer.model"),
            Some(4_689_013)
        );
        // ...and a manifest with no `references` on its file records loads too.
        let text = text.replace(",\n                    \"references\": []", "");
        let manifest: ModelManifest = serde_json::from_str(&text).unwrap();
        assert_eq!(manifest.files.len(), 1);
    }

    /// The atomic save (concurrency follow-up): every completed save leaves a valid
    /// document, and the temporary sibling never survives the rename.
    #[test]
    fn saving_replaces_the_manifest_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manifest, key) = manifest_with_model(&[]);
        manifest.save(dir.path()).unwrap();
        assert_eq!(ModelManifest::load(dir.path()).unwrap(), manifest);
        assert!(!dir.path().join(format!("{MANIFEST_FILENAME}.tmp")).exists());

        manifest.release_ref("nope", "x"); // no-op change
        manifest.record_model("second", "main", std::slice::from_ref(&key));
        manifest.save(dir.path()).unwrap();
        let reloaded = ModelManifest::load(dir.path()).unwrap();
        assert!(reloaded.model("second").is_some());
        assert!(
            reloaded.model("test-model").is_some(),
            "replaced, not appended"
        );
        assert!(!dir.path().join(format!("{MANIFEST_FILENAME}.tmp")).exists());
    }
}
