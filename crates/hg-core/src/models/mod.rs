//! The model registry (IDX-17, from the IDX-4 "model manager lite"): what is known
//! ([`catalog`]), what is installed ([`manifest`]), how sets are fetched ([`ensure_model`],
//! [`hf`]), and how they are accounted (`remove`/`gc`/refcounting in [`manage`]).
//!
//! One JSON manifest at the models root, per-file expected sizes, refcounted `references`,
//! and lock files for concurrency ([`lock::ManifestLock`], `.manifest.lock`).
//!
//! Every catalog file is pinned by commit, size and SHA-256 ([`RemoteFile`]); [`verify`]
//! rechecks what is on disk.
//!
//! Layout per model set: a directory under the models dir named after the entry id
//! (`embeddinggemma-2-onnx/`), each file at its [`RemoteFile::local`] path.

pub mod catalog;
pub mod hf;
pub mod lock;
pub mod manage;
pub mod manifest;
pub mod ops;
pub mod source;
pub mod verify;

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

pub use catalog::{
    ANSWER_MODEL_NAME, ModelEntry, PARAKEET_MODEL_NAME, SPEAKERS_MODEL_NAME, VAD_MODEL_NAME,
    WHISPER_MODEL_NAME, catalog, entry as catalog_entry,
};
pub use hf::{DownloadProgress, ENV_HF_TOKEN, HfClient, OnProgress};
pub use lock::{DownloadLock, LOCK_FILENAME, ManifestLock};
pub use manage::{GcOutcome, RemoveVerdict, gc, register_ref, release, remove, reserve};
pub use manifest::{FileRecord, MANIFEST_FILENAME, ModelManifest, ModelRecord};
pub use ops::{ModelInfo, ModelState, survey};
pub use source::{ModelSource, discard_staging, install, staging_dir};
pub use verify::{FileCheck, FileState, verify};

/// The directory name a model set occupies under the models dir, and the local file
/// names (repo path basename) the provider expects.
pub const LOCAL_MODEL_NAME: &str = "embeddinggemma-2-onnx";

/// The same model for the Neural Engine, an addition to [`LOCAL_MODEL_NAME`] and not a
/// replacement: it has no tokenizer and still needs ONNX for long texts.
pub const COREML_MODEL_NAME: &str = "embeddinggemma-2-coreml";

/// Lets the local search model see pictures. An optional addition to [`LOCAL_MODEL_NAME`].
pub const VISION_MODEL_NAME: &str = "embeddinggemma-2-vision";

/// One pinned remote file of a model. The commit makes the URL immutable; the SHA-256
/// makes the bytes provable, whoever served them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteFile {
    /// Hugging Face repo id, e.g. `onnx-community/embeddinggemma-2-ONNX`.
    pub repo: &'static str,
    /// Full 40-hex commit the file is fetched at. Never a branch.
    pub commit: &'static str,
    /// Path inside the repo, e.g. `onnx/model.onnx`.
    pub path: &'static str,
    /// Path inside the model set's directory, `/`-separated. Explicit because some loaders
    /// want a flat directory and others (`.mlpackage`) need their tree kept.
    pub local: &'static str,
    /// Expected byte size.
    pub size: u64,
    /// Expected SHA-256, 64 lowercase hex digits.
    pub sha256: &'static str,
}

const ONNX_REPO: &str = "onnx-community/embeddinggemma-2-ONNX";
/// The commit of [`ONNX_REPO`], also recorded as the set's revision.
pub(crate) const ONNX_COMMIT: &str = "daa72c51243991dfcaf9f9137d2c573d8f7790c0";

/// The pinned files of the local embedding model (08-models HF map). The SentencePiece
/// tokenizer lives in the text-model repo (vocab 262144) because the ONNX repo only
/// ships the fast-tokenizer JSON; it lands in the same model directory the provider and
/// the chunker read it from.
pub fn embeddinggemma2_onnx() -> Vec<RemoteFile> {
    vec![
        RemoteFile {
            repo: ONNX_REPO,
            commit: ONNX_COMMIT,
            path: "onnx/model.onnx",
            local: "model.onnx",
            size: 421_421,
            sha256: "bc47de15f81208a5c99e5ab10f746d5e33b51ea228b7dc0bef9c133a94f1c1c3",
        },
        RemoteFile {
            repo: ONNX_REPO,
            commit: ONNX_COMMIT,
            path: "onnx/model.onnx_data",
            local: "model.onnx_data",
            size: 1_084_170_240,
            sha256: "9fd452bfc6916e5a92f080f8dada35598ca4512b21c65897d4c5974d5f9630a2",
        },
        RemoteFile {
            repo: "google/embeddinggemma-2",
            commit: "f9972ac22e696a105c482202646979e33e4b5a1e",
            path: "tokenizer.model",
            local: "tokenizer.model",
            size: 4_689_013,
            sha256: "e594c8a90eb08d8bda498ff4747977dc827ae0c3c56b5c0d41a605a22d02ef03",
        },
    ]
}

/// The pinned files of the vision encoder that belongs to [`embeddinggemma2_onnx`]. The 8-bit
/// one: a third of the size, and its vectors stay within 0.0003 of the full one's.
pub fn embeddinggemma2_vision() -> Vec<RemoteFile> {
    vec![
        RemoteFile {
            repo: ONNX_REPO,
            commit: ONNX_COMMIT,
            path: "onnx/vision_encoder_quantized.onnx",
            local: "vision_encoder_quantized.onnx",
            size: 162_495,
            sha256: "bb0de2df53a2448a32dc7908a187c168c8afd514d4d6f674f7f46024875fa4e3",
        },
        RemoteFile {
            repo: ONNX_REPO,
            commit: ONNX_COMMIT,
            path: "onnx/vision_encoder_quantized.onnx_data",
            local: "vision_encoder_quantized.onnx_data",
            size: 195_228_672,
            sha256: "3dabd69c0a36e9a8771ad82030dde74daa5a0e02b7047a5d3f3382b1137bab89",
        },
    ]
}

pub(crate) const COREML_COMMIT: &str = "3f978ddf92cac9aa07eb2dcf6eb36cf450f3dba4";

/// The pinned files of the Neural Engine model (bf16 text encoder and token table). Only
/// the desktop app on Apple silicon with macOS 15 uses them.
pub fn embeddinggemma2_coreml() -> Vec<RemoteFile> {
    let file = |path, size, sha256| RemoteFile {
        repo: "FluidInference/embeddinggemma-2-coreml",
        commit: COREML_COMMIT,
        path,
        local: path,
        size,
        sha256,
    };
    vec![
        file(
            "EmbeddingGemma2Text.mlpackage/Manifest.json",
            617,
            "83eace80b69b46f8415af620ba1b40d7c490d00f7c00ba9dedd2e29da6e9ac19",
        ),
        file(
            "EmbeddingGemma2Text.mlpackage/Data/com.apple.CoreML/model.mlmodel",
            7_323_423,
            "0df9aca02807cf490db6d4f1c68607a8c7f486ad23b376d1968fd3be5eb14677",
        ),
        file(
            "EmbeddingGemma2Text.mlpackage/Data/com.apple.CoreML/weights/weight.bin",
            276_815_424,
            "75b97ab036ca87eae60560c4034a63d604201498dc4b6f6971dd0b1e4558d61f",
        ),
        file(
            "embeddings.bf16",
            268_435_456,
            "56ebbdbfd706c827f3fae1d97aa39135c7ddc0f1e6d9b12f8565f84bbfbda877",
        ),
    ]
}

/// Where a pinned file lives: `<models_dir>/<model_id>/<file.local>`.
pub fn local_path(models_dir: &Path, model_id: &str, file: &RemoteFile) -> PathBuf {
    models_dir.join(model_id).join(file.local)
}

/// The result of [`ensure_model`]: where the set lives and what happened to each file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnsureReport {
    pub model_dir: PathBuf,
    /// Remote paths fetched this run (fresh or resumed).
    pub downloaded: Vec<String>,
    /// The subset of `downloaded` that continued an earlier `.part` file.
    pub resumed: Vec<String>,
    /// Remote paths already present with the pinned hash.
    pub already: Vec<String>,
    /// The subset of `downloaded` that replaced a file whose size or hash was wrong.
    pub replaced: Vec<String>,
}

/// Makes sure every pinned file of `entry` exists with its pinned SHA-256 under
/// `<models_dir>/<entry.id>`, downloading what is missing or wrong (with Range resume),
/// and records the set (model record + file records) in the manifest. Returns the model
/// directory the provider opens.
///
/// The model's [`DownloadLock`] is held throughout. The manifest lock is taken only to
/// record the result: a gigabyte can take an hour, and every search, answer and recording
/// started in that time needs that lock to open its own model. Both waits yield, so
/// concurrent futures (`tokio::join!` of two downloads) never freeze the executor.
pub async fn ensure_model(
    source: &dyn ModelSource,
    models_dir: &Path,
    entry: &ModelEntry,
    on_progress: hf::OnProgress<'_>,
) -> Result<EnsureReport> {
    let _download = DownloadLock::acquire_async(models_dir, &entry.id).await?;
    let mut report = EnsureReport {
        model_dir: models_dir.join(&entry.id),
        ..EnsureReport::default()
    };

    for file in &entry.files {
        let dest = local_path(models_dir, &entry.id, file);
        // Hashing a gigabyte takes seconds, so it must not sit on the async executor.
        let state = {
            let (dest, file) = (dest.clone(), file.clone());
            tokio::task::spawn_blocking(move || verify::check_file(&dest, &file))
                .await
                .map_err(|e| Error::Io(std::io::Error::other(e)))??
        };
        if state == FileState::Verified {
            report.already.push(file.path.to_owned());
            continue;
        }
        let resumed = source.fetch(file, &dest, on_progress).await?;
        report.downloaded.push(file.path.to_owned());
        if state == FileState::Mismatch {
            report.replaced.push(file.path.to_owned());
        }
        if resumed {
            report.resumed.push(file.path.to_owned());
        }
    }

    // Read only now: others changed the manifest while the files arrived.
    let _lock = ManifestLock::acquire_async(models_dir).await?;
    let mut manifest = ModelManifest::load(models_dir)?;
    let mut file_keys = Vec::with_capacity(entry.files.len());
    for file in &entry.files {
        file_keys.push(manifest::manifest_key(file.repo, file.path));
        if report.downloaded.iter().any(|path| path == file.path)
            || manifest.recorded_size(file.repo, file.path).is_none()
        {
            manifest.record(file);
        }
    }
    manifest.record_model(&entry.id, &entry.revision, &file_keys);
    manifest.save(models_dir)?;
    Ok(report)
}

/// SHA-256 of `1234567`, the fixture body shared by the model tests.
#[cfg(test)]
pub(crate) const SHA_1234567: &str =
    "8bb0cf6eb9b17d0f7d22b456f121257dc1254e1f01665370476383ea776df414";

/// A pinned fixture file stored under its own name.
#[cfg(test)]
pub(crate) fn test_file(path: &'static str, size: u64, sha256: &'static str) -> RemoteFile {
    RemoteFile {
        repo: "test/repo",
        commit: "0123456789abcdef0123456789abcdef01234567",
        path,
        local: path,
        size,
        sha256,
    }
}

#[cfg(test)]
mod download_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn small_entry() -> ModelEntry {
        ModelEntry {
            id: "tokenizer-test".to_owned(),
            revision: "main".to_owned(),
            role: "embedding".to_owned(),
            description: "test entry".to_owned(),
            files: vec![test_file("tokenizer.model", 7, SHA_1234567)],
        }
    }

    #[test]
    fn local_paths_follow_the_pin_including_trees() {
        let mut file = test_file("onnx/model.onnx", 7, SHA_1234567);
        file.local = "model.onnx";
        let set = Path::new("models").join("set");
        let path = |file: &RemoteFile| local_path(Path::new("models"), "set", file);
        assert_eq!(path(&file), set.join("model.onnx"));
        file.local = "Text.mlpackage/Data/weight.bin";
        assert_eq!(
            path(&file),
            set.join("Text.mlpackage").join("Data").join("weight.bin")
        );
    }

    #[tokio::test]
    async fn a_same_size_file_with_the_wrong_hash_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let entry = small_entry();
        let dest = local_path(dir.path(), &entry.id, &entry.files[0]);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, "1234568").unwrap();

        let server = hf::tests::TestServer::serve_static(b"1234567").await;
        let client = hf::HfClient::pointing_at(&server.url).unwrap();
        let report = ensure_model(&client, dir.path(), &entry, &|_| {})
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"1234567");
        assert_eq!(report.replaced, ["tokenizer.model"]);
        assert!(report.already.is_empty());
        server.shutdown().await;
    }

    #[test]
    fn the_pinned_model_matches_the_onnx_repo_layout() {
        let files = embeddinggemma2_onnx();
        assert_eq!(files.len(), 3);
        assert!(files.iter().any(|f| f.path == "onnx/model.onnx"));
        assert!(files.iter().any(|f| f.path == "onnx/model.onnx_data"));
        assert!(
            files
                .iter()
                .any(|f| f.path == "tokenizer.model" && f.repo == "google/embeddinggemma-2")
        );
    }

    #[tokio::test]
    async fn ensure_model_accepts_a_complete_directory_without_network() {
        let dir = tempfile::tempdir().unwrap();
        let entry = small_entry();
        let dest = local_path(dir.path(), &entry.id, &entry.files[0]);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, "1234567").unwrap(); // exactly 7 bytes

        // A client that would fail on any network call: the file is already complete.
        let client = hf::HfClient::pointing_at("http://127.0.0.1:1").unwrap();
        let report = ensure_model(&client, dir.path(), &entry, &|_| {})
            .await
            .unwrap();
        assert_eq!(report.model_dir, dir.path().join("tokenizer-test"));
        assert_eq!(report.already, ["tokenizer.model"]);
        let manifest = ModelManifest::load(dir.path()).unwrap();
        assert_eq!(
            manifest.recorded_size("test/repo", "tokenizer.model"),
            Some(7)
        );
        assert_eq!(manifest.model("tokenizer-test").unwrap().revision, "main");
        assert_eq!(
            manifest.model("tokenizer-test").unwrap().files,
            ["test/repo/tokenizer.model"]
        );
    }

    #[tokio::test]
    async fn ensure_model_downloads_an_incomplete_file_from_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let entry = small_entry();
        let server = hf::tests::TestServer::serve_static(b"1234567").await;
        let dest = local_path(dir.path(), &entry.id, &entry.files[0]);
        let part = hf::part_path(&dest);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&part, "1234").unwrap(); // a partial earlier download

        let client = hf::HfClient::pointing_at(&server.url).unwrap();
        let report = ensure_model(&client, dir.path(), &entry, &|_| {})
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"1234567");
        assert!(!part.exists());
        assert_eq!(report.downloaded, ["tokenizer.model"]);
        assert_eq!(report.resumed, ["tokenizer.model"]);
        assert!(report.already.is_empty());
        server.shutdown().await;
    }
}
