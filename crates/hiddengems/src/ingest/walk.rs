//! Which files the given paths name.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::Found;
use crate::folders::Rules;

/// Walks `paths`, deduplicating overlapping files/symlinks and skipping the index
/// database file itself (and its `-wal`/`-shm`/`-journal` side files).
pub(super) fn collect(
    rules: &Rules,
    paths: &[PathBuf],
    recursive: bool,
    db_path: &Path,
) -> Vec<Found> {
    let mut seen: HashSet<PathBuf> = own_db_files(db_path);
    let mut collected = Vec::new();
    for path in paths {
        for (entry, unreadable) in walk(rules, path, recursive) {
            let key = canonical_key(&entry);
            if seen.insert(key) {
                collected.push((entry, unreadable));
            }
        }
    }
    collected
}

fn canonical_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn own_db_files(db_path: &Path) -> HashSet<PathBuf> {
    let mut set = HashSet::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut os = db_path.as_os_str().to_os_string();
        os.push(suffix);
        set.insert(canonical_key(Path::new(&os)));
    }
    set
}

/// The files under `path` in a stable order, after what could not be read: a missing path
/// or a folder without permission is not an empty folder.
fn walk(rules: &Rules, path: &Path, recursive: bool) -> Vec<Found> {
    let root_meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) => return vec![(path.to_owned(), Some(error))],
    };
    if root_meta.is_file() {
        return vec![(path.to_owned(), None)];
    }
    if !root_meta.is_dir() {
        // Reading a pipe could wait forever.
        let error = std::io::Error::other("neither a file nor a folder");
        return vec![(path.to_owned(), Some(error))];
    }
    let is_symlink =
        std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink());
    let root = if is_symlink {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
    } else {
        path.to_owned()
    };
    let mut files = Vec::new();
    let mut found = Vec::new();
    let max_depth = (!recursive).then_some(1);
    for entry in rules.entries_with_depth(&root, max_depth) {
        match entry {
            Ok(entry) if entry.file_type().is_file() => files.push(entry.into_path()),
            Ok(_) => {}
            Err(error) => {
                let at = error.path().unwrap_or(path).to_owned();
                let error = error
                    .into_io_error()
                    .unwrap_or_else(|| std::io::Error::other("a loop in the file system"));
                found.push((at, Some(error)));
            }
        }
    }
    files.sort();
    found.extend(files.into_iter().map(|file| (file, None)));
    found
}
