//! Checking files on disk against their pins. Size alone is never proof: a tampered or
//! bit-rotted file keeps its length.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::catalog::ModelEntry;
use super::{RemoteFile, local_path};
use crate::error::Result;

/// How one file compares with its pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileState {
    Verified,
    Missing,
    /// The size or the SHA-256 differs.
    Mismatch,
}

/// One checked file of a model set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileCheck {
    /// Path in the source repo, as the catalog pins it.
    pub path: String,
    pub state: FileState,
}

/// Rehashes every pinned file of `entry` under `models_dir`. Read-only and lock-free:
/// downloads rename finished files into place, so a half-written one is never seen.
pub fn verify(models_dir: &Path, entry: &ModelEntry) -> Result<Vec<FileCheck>> {
    entry
        .files
        .iter()
        .map(|file| {
            Ok(FileCheck {
                path: file.path.to_owned(),
                state: check_file(&local_path(models_dir, &entry.id, file), file)?,
            })
        })
        .collect()
}

/// Compares the file at `path` with the pin. A wrong size skips the hash.
pub(super) fn check_file(path: &Path, pin: &RemoteFile) -> Result<FileState> {
    let size = match std::fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(FileState::Missing),
        Err(e) => return Err(e.into()),
    };
    if size == pin.size && to_hex(&hash_prefix(path, size)?.finalize()) == pin.sha256 {
        Ok(FileState::Verified)
    } else {
        Ok(FileState::Mismatch)
    }
}

/// A hasher fed with the first `len` bytes of `path`, ready to continue.
pub(super) fn hash_prefix(path: &Path, len: u64) -> std::io::Result<Sha256> {
    let mut reader = File::open(path)?.take(len);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        match reader.read(&mut buffer)? {
            0 => return Ok(hasher),
            read => hasher.update(&buffer[..read]),
        }
    }
}

pub(super) fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{SHA_1234567, test_file};

    #[test]
    fn verify_tells_good_tampered_truncated_and_missing_files_apart() {
        let dir = tempfile::tempdir().unwrap();
        let names = ["good", "tampered", "short", "missing"];
        let files = names.map(|name| test_file(name, 7, SHA_1234567)).to_vec();
        let entry = ModelEntry::new("set", "main", "embedding", "test", files);
        std::fs::create_dir(dir.path().join("set")).unwrap();
        for (name, body) in [("good", "1234567"), ("tampered", "1234568"), ("short", "1")] {
            std::fs::write(dir.path().join("set").join(name), body).unwrap();
        }
        let checks = verify(dir.path(), &entry).unwrap();
        let states: Vec<_> = checks.iter().map(|c| (c.path.as_str(), c.state)).collect();
        assert_eq!(
            states,
            [
                ("good", FileState::Verified),
                ("tampered", FileState::Mismatch),
                ("short", FileState::Mismatch),
                ("missing", FileState::Missing),
            ]
        );
    }
}
