//! Bounded, trust-checked discovery for project `hiddengems.toml` files and anchoring
//! of relative directory paths to the file that declared them.

use std::path::{Path, PathBuf};

use super::{CONFIG_FILENAME, ENV_TRUST_PROJECT_CONFIG};
use crate::error::{Error, Result};

/// Top-level keys that an auto-discovered project config must not set without explicit
/// user trust (`--config <path>` or `HG_TRUST_PROJECT_CONFIG=1`).
pub(super) const SENSITIVE_PROJECT_KEYS: [&str; 8] = [
    "data_dir",
    "db_path",
    "models_dir",
    "embedding_provider",
    "generation_provider",
    "offline",
    "providers",
    // `uds_path` names a file that `hgem serve` creates, and folders above it.
    "serve",
];

/// Nearest trusted `hiddengems.toml` at or above `start`, bounded by filesystem root,
/// `$HOME`, temp directory, `.git` repo boundary, and (on Unix) directory ownership /
/// world-writability.
pub(super) fn find_project_file(start: &Path) -> Option<PathBuf> {
    let boundaries = boundary_dirs();

    for dir in start.ancestors() {
        if dir.parent().is_none() || is_boundary(dir, &boundaries) {
            break;
        }
        if !is_trusted_dir(dir) {
            break;
        }

        let candidate = dir.join(CONFIG_FILENAME);
        if candidate.is_file() {
            if is_trusted_file(&candidate) {
                return Some(candidate);
            }
            tracing::warn!(
                path = %candidate.display(),
                "ignoring untrusted project config file"
            );
        }

        if dir.join(".git").exists() {
            break;
        }
    }
    None
}

/// Rejects sensitive keys in an auto-discovered project config file.
pub(super) fn reject_sensitive_project_keys(table: &toml::Table, path: &Path) -> Result<()> {
    for key in SENSITIVE_PROJECT_KEYS {
        if table.contains_key(key) {
            return Err(untrusted(key, path));
        }
    }
    // The rest of `[audio]` is harmless, but this decides whether recordings leave the
    // computer.
    let speech = table.get("audio").and_then(|audio| audio.get("asr"));
    if speech.is_some_and(|asr| asr.get("provider").is_some()) {
        return Err(untrusted("audio.asr.provider", path));
    }
    // And this whether the voices of other people are remembered.
    if table
        .get("audio")
        .is_some_and(|audio| audio.get("speakers").is_some())
    {
        return Err(untrusted("audio.speakers", path));
    }
    Ok(())
}

fn untrusted(key: &str, path: &Path) -> Error {
    let shown = path.display();
    Error::config(
        shown.to_string(),
        format!(
            "auto-discovered project config cannot set `{key}`; \
             pass `--config {shown}` or set `{ENV_TRUST_PROJECT_CONFIG}=1` to trust it"
        ),
    )
}

/// Highest layer naming either selector wins. A single provider pins the
/// selection when both keys occur in the same file.
pub(super) fn select_chain(layer: &toml::Table, inherited: bool) -> bool {
    if layer.contains_key("generation_provider") {
        return false;
    }
    inherited
        || layer
            .get("providers")
            .and_then(|providers| providers.get("chain"))
            .and_then(|chain| chain.get("generation"))
            .is_some()
}

/// Keys of `table` that are valid but that nothing reads yet, each with the reason.
/// Silently accepting them would let a user believe they had changed the embedding width
/// or its fallback order, or turned on live transcripts.
pub(super) fn unread_keys(table: &toml::Table) -> Vec<(&'static str, &'static str)> {
    let is_set = |section: &str, part: &str, key: &str| {
        table
            .get(section)
            .and_then(|section| section.get(part))
            .is_some_and(|part| part.get(key).is_some())
    };
    let mut keys = Vec::new();
    if table.contains_key("dimensions") {
        keys.push(("dimensions", EMBEDDING_MODEL_DECIDES));
    }
    if is_set("providers", "chain", "embedding") {
        keys.push(("providers.chain.embedding", EMBEDDING_MODEL_DECIDES));
    }
    if is_set("audio", "asr", "interim") {
        keys.push(("audio.asr.interim", "live transcripts do not exist yet"));
    }
    keys
}

/// Why the settings about the shape and order of embeddings do nothing.
pub(super) const EMBEDDING_MODEL_DECIDES: &str = "the embedding model decides";

/// Resolves relative `data_dir`, `models_dir` and `serve.uds_path` values against the config file's parent
/// directory (or `cwd` if the file path has no parent). Empty/whitespace strings are left
/// untouched so [`super::Config::validate`] rejects them.
pub(super) fn anchor_relative_paths(
    table: &mut toml::Table,
    file_path: &Path,
    cwd: &Path,
) -> Result<()> {
    let base_dir = file_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(cwd);

    // Resolve before merging so each path follows the file that declared it.
    if let Some(toml::Value::String(file)) = table
        .get_mut("providers")
        .and_then(|p| p.get_mut("local_llama"))
        .and_then(|llama| llama.get_mut("model_path"))
    {
        let key = "providers.local_llama.model_path";
        if file.trim().is_empty() {
            return Err(Error::config(key, "must not be empty"));
        }
        let path = cwd.join(base_dir).join(file.trim());
        if !path.is_absolute() {
            return Err(Error::config(key, "could not resolve absolute path"));
        }
        *file = path
            .into_os_string()
            .into_string()
            .map_err(|_| Error::config(key, "path is not valid UTF-8"))?;
    }

    for name in ["data_dir", "db_path", "models_dir", "serve.uds_path"] {
        let (parent, key) = match name.split_once('.') {
            Some((section, key)) => (table.get_mut(section).and_then(|s| s.as_table_mut()), key),
            None => (Some(&mut *table), name),
        };
        if let Some(toml::Value::String(raw)) = parent.and_then(|parent| parent.get_mut(key)) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let p = Path::new(trimmed);
            if p.is_relative() {
                let resolved = base_dir
                    .join(p)
                    .into_os_string()
                    .into_string()
                    .map_err(|_| Error::config(name, "config directory path is not valid UTF-8"))?;
                *raw = resolved;
            } else {
                *raw = trimmed.to_owned();
            }
        }
    }
    Ok(())
}

fn boundary_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_with_canonical = |path: PathBuf| {
        if let Ok(canon) = std::fs::canonicalize(&path)
            && canon != path
        {
            dirs.push(canon);
        }
        dirs.push(path);
    };
    if let Some(base) = directories::BaseDirs::new() {
        push_with_canonical(base.home_dir().to_path_buf());
    }
    push_with_canonical(std::env::temp_dir());
    dirs
}

fn is_boundary(dir: &Path, boundaries: &[PathBuf]) -> bool {
    if boundaries.iter().any(|b| b == dir) {
        return true;
    }
    if let Ok(canon) = std::fs::canonicalize(dir) {
        return boundaries.iter().any(|b| b == &canon);
    }
    false
}

#[cfg(unix)]
fn current_euid() -> u32 {
    // Safety: `geteuid` has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

#[cfg(unix)]
fn is_trusted_dir(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::metadata(dir) else {
        return false;
    };
    meta.uid() == current_euid() && meta.mode() & 0o002 == 0
}

#[cfg(not(unix))]
fn is_trusted_dir(_dir: &Path) -> bool {
    true
}

#[cfg(unix)]
fn is_trusted_file(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let euid = current_euid();
    let Ok(sym_meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if sym_meta.uid() != euid || sym_meta.mode() & 0o002 != 0 {
        return false;
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.uid() == euid && meta.mode() & 0o002 == 0
}

#[cfg(not(unix))]
fn is_trusted_file(_path: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_file_search_stops_at_git_root_and_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path().join("outer");
        let repo = outer.join("repo");
        let deep = repo.join("sub/deeper");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();

        std::fs::write(outer.join(CONFIG_FILENAME), "").unwrap();
        assert_eq!(find_project_file(&deep), None);

        std::fs::write(repo.join(CONFIG_FILENAME), "").unwrap();
        assert_eq!(find_project_file(&deep), Some(repo.join(CONFIG_FILENAME)));

        let sub = repo.join("sub");
        std::fs::write(sub.join(CONFIG_FILENAME), "").unwrap();
        assert_eq!(find_project_file(&deep), Some(sub.join(CONFIG_FILENAME)));
    }

    #[test]
    fn keys_that_nothing_reads_are_named() {
        let keys = |text: &str| -> Vec<&str> {
            let unread = super::unread_keys(&text.parse().unwrap());
            unread.into_iter().map(|(key, _)| key).collect()
        };
        assert!(keys("[providers.chain]\ngeneration = ['mock']").is_empty());
        assert_eq!(
            keys("dimensions = 256\n[providers.chain]\nembedding = ['ollama']"),
            ["dimensions", "providers.chain.embedding"]
        );
        assert!(keys("[audio.asr]\nlanguage = 'de'").is_empty());
        assert_eq!(keys("[audio.asr]\ninterim = true"), ["audio.asr.interim"]);
    }
}
