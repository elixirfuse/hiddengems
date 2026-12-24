//! `hgem` only reads the files it is given: no command changes, moves, copies or deletes one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

type Entry = (Vec<u8>, SystemTime, bool, u64);

/// Every file and folder below `dir`: content, time of change, read-only, and on Unix the inode,
/// which tells a file from an identical copy put in its place.
fn everything(dir: &Path) -> BTreeMap<PathBuf, Entry> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = path.metadata().unwrap();
        let content = if meta.is_dir() {
            found.extend(everything(&path));
            Vec::new()
        } else {
            std::fs::read(&path).unwrap()
        };
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&meta);
        #[cfg(not(unix))]
        let inode = 0;
        let read_only = meta.permissions().readonly();
        found.insert(path, (content, meta.modified().unwrap(), read_only, inode));
    }
    found
}

#[test]
fn no_command_changes_or_copies_the_files_it_reads() {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join("docs");
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(docs.join("nested")).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let icon = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/icons/128x128.png");
    let picture = std::fs::read(icon).unwrap();
    std::fs::write(docs.join("photo.png"), &picture).unwrap();
    std::fs::write(docs.join("lease.txt"), "The lease ends in May.\n").unwrap();
    std::fs::write(docs.join("nested/table.csv"), "name,days\nAna,25\n").unwrap();
    std::fs::write(docs.join("broken.pdf"), "%PDF-1.4 not really").unwrap();

    let before = everything(&docs);
    let folder = docs.to_str().unwrap();
    let file = docs.join("lease.txt");
    let file = file.to_str().unwrap();
    for args in [
        &["ingest", folder][..],
        &["ingest", folder],
        &["search", "lease"],
        &["ask", "When does the lease end?"],
        &["reindex"],
        &["status"],
        &["ignore", file],
        &["remove", file],
        &["gc"],
        &["models", "gc"],
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
        for key in hiddengems_core::config::ENV_KEYS {
            command.env_remove(key);
        }
        let output = command
            .env("HG_EMBED_DUMMY", "1")
            .env("HG_GEN_DUMMY", "1")
            .env("HG_DATA_DIR", dir.path().join("data"))
            .env("HG_MODELS_DIR", dir.path().join("models"))
            .envs(["TMPDIR", "TMP", "TEMP"].map(|key| (key, &scratch)))
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        // 1: the broken PDF. It has to be left alone as well.
        assert!(
            matches!(output.status.code(), Some(0 | 1)),
            "{args:?}: {error}"
        );
        assert!(everything(&docs) == before, "{args:?} changed a file");
        assert!(
            everything(&scratch).is_empty(),
            "{args:?} left a temporary file"
        );
        for (path, (content, ..)) in everything(&dir.path().join("data")) {
            let copied = content.windows(picture.len()).any(|part| part == picture);
            assert!(!copied, "{args:?} copied a picture to {}", path.display());
        }
    }
}
