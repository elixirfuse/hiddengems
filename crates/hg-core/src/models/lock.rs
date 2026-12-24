//! The advisory locks of the models directory (roadmap §1 "Model Manager & Manifest"):
//!
//! * [`ManifestLock`], one `.manifest.lock` at the root, held for each change to the
//!   manifest, so concurrent `hgem` processes never interleave writes. Everything that opens
//!   a model takes it, so nobody may hold it for longer than such a change;
//! * [`DownloadLock`], one `.download-<id>.lock` per model, held while files arrive. It
//!   keeps a second download out of the same `.part` files, and `gc` and `remove` away
//!   from a directory that is being filled.
//!
//! A holder of the first only ever *tries* the second, so the two cannot deadlock.
//!
//! Uses std's portable `File::lock` / `File::try_lock` (stable since 1.89; an exclusive
//! lock per process/handle) — no third-party crate. The lock files are never
//! deleted: another program could hold one open and lock a file that nobody else sees.

use std::path::Path;

use crate::error::{Error, Result};

/// The advisory lock file name inside the models directory.
pub const LOCK_FILENAME: &str = ".manifest.lock";

/// The yield interval between `try_lock` attempts in the async acquisitions.
const ASYNC_WAIT: std::time::Duration = std::time::Duration::from_millis(25);

/// A held manifest lock; released on drop.
#[derive(Debug)]
pub struct ManifestLock {
    file: std::fs::File,
}

impl ManifestLock {
    /// Acquires the lock, blocking until any other holder releases it. Only for sync
    /// contexts (the short manifest mutations); async callers must use
    /// [`ManifestLock::acquire_async`], because a blocking `File::lock` inside a future
    /// freezes the whole executor thread — `tokio::join!` of two downloads would
    /// deadlock on a single-threaded runtime.
    pub fn acquire(models_dir: &Path) -> Result<Self> {
        let file = open(models_dir, LOCK_FILENAME)?;
        file.lock().map_err(Error::Io)?;
        Ok(Self { file })
    }

    /// Acquires the lock from async code: instead of blocking, polls `try_lock` and
    /// yields between attempts, so concurrent futures (joined downloads, a callback
    /// that wants the lock) keep making progress. Semantics are the same as
    /// [`ManifestLock::acquire`]: holders serialize.
    pub async fn acquire_async(models_dir: &Path) -> Result<Self> {
        loop {
            if let Some(lock) = Self::try_acquire(models_dir)? {
                return Ok(lock);
            }
            tokio::time::sleep(ASYNC_WAIT).await;
        }
    }

    /// Acquires the lock without blocking: `Ok(None)` when another holder has it.
    pub fn try_acquire(models_dir: &Path) -> Result<Option<Self>> {
        Ok(try_lock(models_dir, LOCK_FILENAME)?.map(|file| Self { file }))
    }
}

impl Drop for ManifestLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// The right to change the files of one model; released on drop.
#[derive(Debug)]
pub struct DownloadLock {
    file: std::fs::File,
}

impl DownloadLock {
    /// Waits for another download of `model_id` to end, without blocking the executor.
    pub async fn acquire_async(models_dir: &Path, model_id: &str) -> Result<Self> {
        loop {
            if let Some(lock) = Self::try_acquire(models_dir, model_id)? {
                return Ok(lock);
            }
            tokio::time::sleep(ASYNC_WAIT).await;
        }
    }

    /// `Ok(None)` while the model is being downloaded. `model_id` must be a directory
    /// name, which the callers have checked.
    pub fn try_acquire(models_dir: &Path, model_id: &str) -> Result<Option<Self>> {
        super::manage::validate_model_id(model_id)?;
        let name = format!(".download-{model_id}.lock");
        Ok(try_lock(models_dir, &name)?.map(|file| Self { file }))
    }
}

impl Drop for DownloadLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn try_lock(models_dir: &Path, name: &str) -> Result<Option<std::fs::File>> {
    let file = open(models_dir, name)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

/// Opens (creating if needed) the lock file `name` inside `models_dir`.
fn open(models_dir: &Path, name: &str) -> Result<std::fs::File> {
    std::fs::create_dir_all(models_dir)?;
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(models_dir.join(name))
        .map_err(Error::Io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequential_acquisitions_and_releases_work() {
        let dir = tempfile::tempdir().unwrap();
        {
            let _lock = ManifestLock::acquire(dir.path()).unwrap();
            assert!(dir.path().join(LOCK_FILENAME).is_file());
        }
        // The previous holder dropped: acquiring again succeeds.
        let _lock = ManifestLock::acquire(dir.path()).unwrap();
    }

    #[test]
    fn a_held_lock_blocks_other_holders_without_sleeping() {
        let dir = tempfile::tempdir().unwrap();
        let held = ManifestLock::acquire(dir.path()).unwrap();
        assert!(
            ManifestLock::try_acquire(dir.path()).unwrap().is_none(),
            "try_acquire reports the held lock as busy"
        );
        drop(held);
        assert!(
            ManifestLock::try_acquire(dir.path()).unwrap().is_some(),
            "released: the next holder gets in"
        );
    }

    #[test]
    fn acquiring_creates_missing_directories() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("models");
        let _lock = ManifestLock::acquire(&nested).unwrap();
        assert!(nested.join(LOCK_FILENAME).is_file());
    }

    /// Hardening regression (found during IDX-17 implementation): two futures
    /// acquiring the lock under `tokio::join!` on a CURRENT-THREAD runtime — a blocking
    /// `File::lock` would freeze the executor here; the polling acquisition completes.
    #[tokio::test]
    async fn joined_async_acquisitions_do_not_deadlock_the_executor() {
        let dir = tempfile::tempdir().unwrap();
        // The first holder parks the lock for a while; the second must wait (yielding,
        // not blocking) and both futures complete inside the join.
        let (a, b) = tokio::join!(
            async {
                let lock = ManifestLock::acquire_async(dir.path()).await.unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                drop(lock);
                "a"
            },
            async {
                ManifestLock::acquire_async(dir.path()).await.unwrap();
                "b"
            },
        );
        assert_eq!((a, b), ("a", "b"));
    }
}
