//! Where the pinned files of a model come from. Hugging Face ([`HfClient`]) is the only
//! source in this crate; the CLI adds others.

use std::path::{Path, PathBuf};

use async_trait::async_trait;

use super::RemoteFile;
use super::hf::{HfClient, OnProgress};
use super::lock::DownloadLock;
use super::verify::{FileState, check_file};
use crate::error::{Error, Result};

/// Folder inside a model's directory for a source that needs more than one `.part` file.
/// It is a partial download too: kept to resume, deleted by `gc`.
pub(super) const STAGING_NAME: &str = ".staging.part";

/// Something that can deliver a pinned file.
#[async_trait]
pub trait ModelSource: Sync {
    /// Puts `file` at `dest` and returns whether it resumed an earlier attempt. `dest` must
    /// never hold bytes that differ from the pin: finish with [`install`] unless the
    /// source hashes them itself.
    async fn fetch(
        &self,
        file: &RemoteFile,
        dest: &Path,
        on_progress: OnProgress<'_>,
    ) -> Result<bool>;
}

#[async_trait]
impl ModelSource for HfClient {
    async fn fetch(
        &self,
        file: &RemoteFile,
        dest: &Path,
        on_progress: OnProgress<'_>,
    ) -> Result<bool> {
        self.download_file(file, dest, on_progress).await
    }
}

/// The staging folder of model `id`. On the same disk as the model, so [`install`] can rename.
pub fn staging_dir(models_dir: &Path, id: &str) -> PathBuf {
    models_dir.join(id).join(STAGING_NAME)
}

/// Moves a downloaded file to `dest` if it matches the pin, and deletes it if not. Reads
/// the whole file, so call it off the async executor.
pub fn install(staged: &Path, file: &RemoteFile, dest: &Path) -> Result<()> {
    if check_file(staged, file)? != FileState::Verified {
        std::fs::remove_file(staged)?;
        return Err(Error::Io(std::io::Error::other(format!(
            "{} does not match its pinned SHA-256; the download was deleted",
            file.path
        ))));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(staged, dest)?;
    Ok(())
}

/// Deletes the staging folder of model `id`, unless another download is using it.
pub fn discard_staging(models_dir: &Path, id: &str) -> Result<()> {
    super::manage::validate_model_id(id)?;
    let staging = staging_dir(models_dir, id);
    if staging.is_dir()
        && let Some(_download) = DownloadLock::try_acquire(models_dir, id)?
    {
        std::fs::remove_dir_all(staging)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{SHA_1234567, local_path, test_file};

    #[test]
    fn install_accepts_only_the_pinned_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let file = test_file("tree/weights.bin", 7, SHA_1234567);
        let staged = staging_dir(dir.path(), "set").join("weights.bin");
        let dest = local_path(dir.path(), "set", &file);
        std::fs::create_dir_all(staged.parent().unwrap()).unwrap();

        std::fs::write(&staged, "1234568").unwrap();
        let error = install(&staged, &file, &dest).unwrap_err().to_string();
        assert!(error.contains("pinned SHA-256"), "{error}");
        assert!(!staged.exists() && !dest.exists());

        std::fs::write(&staged, "1234567").unwrap();
        install(&staged, &file, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"1234567");

        discard_staging(dir.path(), "set").unwrap();
        assert!(!staging_dir(dir.path(), "set").exists());
        assert!(dest.exists());
    }

    #[test]
    fn staging_in_use_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let staging = staging_dir(dir.path(), "set");
        std::fs::create_dir_all(&staging).unwrap();
        let _busy = DownloadLock::try_acquire(dir.path(), "set").unwrap();
        discard_staging(dir.path(), "set").unwrap();
        assert!(staging.exists());
    }
}
