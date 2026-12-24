//! The precedence machinery (`hg-core/src/config`, part of the IDX-2 split): file
//! discovery and merge, and the `HG_*` layer. The CLI flags are in [`super::overrides`].
//!
//! Each layer is applied atomically: a rejected value leaves the config untouched.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use super::settings::Config;
use super::{
    CONFIG_FILENAME, ENV_ANSWER_MODEL, ENV_ANSWER_URL, ENV_CHUNK_OVERLAP, ENV_CHUNK_TOKENS,
    ENV_DATA_DIR, ENV_DB_PATH, ENV_DIMENSIONS, ENV_EMBEDDING_MODEL, ENV_EMBEDDING_PROVIDER,
    ENV_EMBEDDING_URL, ENV_GENERATION_PROVIDER, ENV_MIN_SIMILARITY, ENV_MODELS_DIR, ENV_OFFLINE,
    ENV_TOP_K, ENV_TRUST_PROJECT_CONFIG,
};
use super::{discovery, retired};
use crate::error::{Error, Result};

/// Where [`Config::load_from`] should look. Tests inject their own; production uses
/// [`Config::load`] / [`Config::load_with_project_file`].
pub struct ConfigSources<'a> {
    /// Directory the project-file search starts from (normally the process cwd).
    pub cwd: &'a Path,
    /// `--config <path>`: replaces the bounded cwd-upward search for the project file.
    pub project_file: Option<&'a Path>,
    /// User-level file location; `None` uses the platform config directory.
    pub user_file: Option<&'a Path>,
    /// Environment lookup; `None` for an unset variable.
    pub env: &'a dyn Fn(&str) -> Option<String>,
}

/// `<data_dir>` per platform convention: `~/Library/Application Support/hiddengems` on
/// macOS, `$XDG_DATA_HOME/hiddengems` on Linux, `%APPDATA%\hiddengems\data` on Windows.
pub(super) fn default_data_dir() -> PathBuf {
    directories::ProjectDirs::from("", "", "hiddengems")
        .map(|dirs| dirs.data_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".hiddengems"))
}

pub(super) fn user_config_file() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "hiddengems")
        .map(|dirs| dirs.config_dir().join(CONFIG_FILENAME))
}

/// Deep-merges `over` onto `base`: tables are merged key by key, anything else is replaced.
fn merge(base: &mut toml::Table, over: toml::Table) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(base_table)), toml::Value::Table(over_table)) => {
                merge(base_table, over_table);
            }
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// Reads an env variable and rejects non-UTF-8 values instead of silently dropping them.
fn env_utf8(env: &dyn Fn(&str) -> Option<OsString>, key: &str) -> Result<Option<String>> {
    match env(key) {
        None => Ok(None),
        Some(raw) => raw
            .into_string()
            .map(Some)
            .map_err(|_| Error::config(key, "value is not valid UTF-8")),
    }
}

/// Reads a directory env variable without losing non-UTF-8 paths on Unix.
fn env_path(env: &dyn Fn(&str) -> Option<OsString>, key: &str) -> Result<Option<PathBuf>> {
    let Some(raw) = env(key) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err(Error::config(key, "must not be empty"));
    }
    match raw.into_string() {
        Ok(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err(Error::config(key, "must not be empty"));
            }
            Ok(Some(PathBuf::from(trimmed)))
        }
        Err(raw) => Ok(Some(PathBuf::from(raw))),
    }
}

/// Reads `key` and parses it as `T`. An unparsable or non-UTF-8 value is a config error.
fn parse_env<T: FromStr>(
    env: &dyn Fn(&str) -> Option<OsString>,
    key: &str,
    expected: &str,
) -> Result<Option<T>> {
    let Some(raw) = env_utf8(env, key)? else {
        return Ok(None);
    };
    match raw.trim().parse::<T>() {
        Ok(value) => Ok(Some(value)),
        Err(_) => Err(Error::config(
            key,
            format!("invalid value {raw:?}, expected {expected}"),
        )),
    }
}

/// Like [`parse_env`] for booleans; accepts true/false, 1/0, yes/no, on/off.
fn parse_env_bool(env: &dyn Fn(&str) -> Option<OsString>, key: &str) -> Result<Option<bool>> {
    let Some(raw) = env_utf8(env, key)? else {
        return Ok(None);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(Some(true)),
        "false" | "0" | "no" | "off" => Ok(Some(false)),
        _ => Err(Error::config(
            key,
            format!("invalid value {raw:?}, expected true or false"),
        )),
    }
}

/// The `HG_*` variable that sets a config key, for error reporting.
pub(super) fn env_key_for(setting: &str) -> Option<&'static str> {
    Some(match setting {
        "data_dir" => ENV_DATA_DIR,
        "db_path" => ENV_DB_PATH,
        "models_dir" => ENV_MODELS_DIR,
        "dimensions" => ENV_DIMENSIONS,
        "embedding_provider" => ENV_EMBEDDING_PROVIDER,
        "generation_provider" => ENV_GENERATION_PROVIDER,
        "providers.external_embedding.base_url" => ENV_EMBEDDING_URL,
        "providers.external_embedding.model" => ENV_EMBEDDING_MODEL,
        "providers.external_answers.base_url" => ENV_ANSWER_URL,
        "providers.external_answers.model" => ENV_ANSWER_MODEL,
        "offline" => ENV_OFFLINE,
        "retrieval.top_k" => ENV_TOP_K,
        "retrieval.min_similarity" => ENV_MIN_SIMILARITY,
        "chunking.max_tokens_per_chunk" => ENV_CHUNK_TOKENS,
        "chunking.chunk_overlap" => ENV_CHUNK_OVERLAP,
        _ => return None,
    })
}

/// Applies the `HG_*` layer on top of an already valid `config`. All or nothing.
fn apply_env(config: &mut Config, env: &dyn Fn(&str) -> Option<OsString>) -> Result<()> {
    let mut candidate = config.clone();
    if let Some(dir) = env_path(env, ENV_DATA_DIR)? {
        candidate.data_dir = dir;
    }
    if let Some(path) = env_path(env, ENV_DB_PATH)? {
        candidate.db_path_override = Some(path);
    }
    if let Some(dir) = env_path(env, ENV_MODELS_DIR)? {
        candidate.models_dir_override = Some(dir);
    }
    if let Some(v) = parse_env::<u32>(env, ENV_DIMENSIONS, "a positive integer")? {
        candidate.dimensions = v;
    }
    // Before the provider variable, so that naming a provider wins.
    if let Some(v) = env_utf8(env, ENV_EMBEDDING_URL)? {
        candidate.use_external_embedding(&v);
    }
    if let Some(v) = env_utf8(env, ENV_EMBEDDING_MODEL)? {
        candidate.providers.external_embedding.set_model(&v);
    }
    if let Some(v) = env_utf8(env, ENV_EMBEDDING_PROVIDER)? {
        candidate.embedding_provider = v.trim().to_owned();
    }
    if let Some(v) = env_utf8(env, ENV_ANSWER_URL)? {
        candidate.use_external_answers(&v);
    }
    if let Some(v) = env_utf8(env, ENV_ANSWER_MODEL)? {
        candidate.providers.external_answers.model = Some(v.trim().to_owned());
    }
    if let Some(v) = env_utf8(env, ENV_GENERATION_PROVIDER)? {
        candidate.generation_provider = v.trim().to_owned();
        candidate.use_generation_chain = false;
    }
    if let Some(v) = parse_env_bool(env, ENV_OFFLINE)? {
        candidate.offline = v;
    }
    if let Some(v) = parse_env::<u32>(env, ENV_TOP_K, "a positive integer")? {
        candidate.retrieval.top_k = v;
    }
    if let Some(v) = parse_env::<f32>(env, ENV_MIN_SIMILARITY, "a number")? {
        candidate.retrieval.min_similarity = v;
    }
    if let Some(v) = parse_env::<usize>(env, ENV_CHUNK_TOKENS, "a positive integer")? {
        candidate.chunking.max_tokens_per_chunk = v;
    }
    if let Some(v) = parse_env::<usize>(env, ENV_CHUNK_OVERLAP, "a non-negative integer")? {
        candidate.chunking.chunk_overlap = v;
    }

    if let Err(Error::Config { key, message }) = candidate.validate() {
        let key = env_key_for(&key)
            .filter(|variable| env(variable).is_some())
            .unwrap_or(&key);
        return Err(Error::config(key, message));
    }
    *config = candidate;
    Ok(())
}

fn read_toml(path: &Path) -> Result<toml::Table> {
    let text = std::fs::read_to_string(path)?;
    toml::from_str(&text).map_err(|e| Error::config(path.display().to_string(), e.to_string()))
}

impl Config {
    /// Loads configuration for this process: cwd and `HG_*` from the environment.
    pub fn load() -> Result<Self> {
        Self::load_with_project_file(None)
    }

    /// Loads configuration for this process with an optional explicit `--config <path>`.
    pub fn load_with_project_file(project_file: Option<&Path>) -> Result<Self> {
        let cwd = std::env::current_dir()?;
        Self::load_from_os_env(&cwd, project_file, None, &|key| std::env::var_os(key))
    }

    /// Layers the sources lowest first: user file, then project file (key by key), then
    /// `HG_*`. CLI flags come afterwards with [`super::Overrides::apply`].
    pub fn load_from(sources: &ConfigSources<'_>) -> Result<Self> {
        Self::load_from_os_env(
            sources.cwd,
            sources.project_file,
            sources.user_file,
            &|key| (sources.env)(key).map(OsString::from),
        )
    }

    /// Like [`Config::load_from`] using raw [`OsString`] environment values so non-UTF-8
    /// paths are preserved and non-UTF-8 scalar values fail explicitly.
    pub fn load_from_os_env(
        cwd: &Path,
        project_file: Option<&Path>,
        user_file: Option<&Path>,
        env: &dyn Fn(&str) -> Option<OsString>,
    ) -> Result<Self> {
        let trust_project = parse_env_bool(env, ENV_TRUST_PROJECT_CONFIG)?.unwrap_or(false);
        let mut table = toml::Table::new();
        let mut use_chain = false;

        if let Some(explicit) = project_file
            && !explicit.is_file()
        {
            return Err(Error::config(
                explicit.display().to_string(),
                "config file not found",
            ));
        }

        let user_file = user_file.map(Path::to_path_buf).or_else(user_config_file);
        if let Some(path) = user_file
            && path.is_file()
        {
            let mut parsed = read_toml(&path)?;
            retired::reject(&parsed, &path)?;
            discovery::anchor_relative_paths(&mut parsed, &path, cwd)?;
            use_chain = discovery::select_chain(&parsed, use_chain);
            merge(&mut table, parsed);
        }

        let is_auto_discovered = project_file.is_none();
        let project_file = project_file
            .map(Path::to_path_buf)
            .or_else(|| discovery::find_project_file(cwd));
        if let Some(path) = project_file
            && path.is_file()
        {
            let mut parsed = read_toml(&path)?;
            if is_auto_discovered && !trust_project {
                discovery::reject_sensitive_project_keys(&parsed, &path)?;
            }
            retired::reject(&parsed, &path)?;
            discovery::anchor_relative_paths(&mut parsed, &path, cwd)?;
            use_chain = discovery::select_chain(&parsed, use_chain);
            merge(&mut table, parsed);
        }

        let mut unread = discovery::unread_keys(&table);
        unread.extend(
            env(ENV_DIMENSIONS).map(|_| (ENV_DIMENSIONS, discovery::EMBEDDING_MODEL_DECIDES)),
        );
        for (key, reason) in unread {
            tracing::warn!("`{key}` is set but has no effect: {reason}");
        }

        let mut config: Config = toml::Value::Table(table)
            .try_into()
            .map_err(|e: toml::de::Error| Error::config(CONFIG_FILENAME, e.message().to_owned()))?;

        config.use_generation_chain = use_chain;
        config.validate()?;
        apply_env(&mut config, env)?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn merge_overrides_leaf_values_and_recurses_into_tables() {
        let mut base: toml::Table = toml::from_str("a = 1\n[b]\nc = 2\nd = 3\n").unwrap();
        let over: toml::Table = toml::from_str("a = 9\n[b]\nc = 8\n").unwrap();
        merge(&mut base, over);
        let merged = toml::Value::Table(base);
        assert_eq!(merged["a"].as_integer(), Some(9));
        assert_eq!(merged["b"]["c"].as_integer(), Some(8));
        assert_eq!(merged["b"]["d"].as_integer(), Some(3));
    }

    #[test]
    fn env_parsing_accepts_only_well_formed_values() {
        let env = |key: &str| match key {
            "N" => Some(OsString::from(" 42 ")),
            "BAD" => Some(OsString::from("abc")),
            "OFF" => Some(OsString::from("Off")),
            "NEG" => Some(OsString::from("-1")),
            _ => None,
        };
        assert_eq!(parse_env::<u32>(&env, "N", "x").unwrap(), Some(42));
        assert_eq!(parse_env::<u32>(&env, "MISSING", "x").unwrap(), None);
        assert_eq!(parse_env_bool(&env, "OFF").unwrap(), Some(false));
        assert!(matches!(
            parse_env::<u32>(&env, "BAD", "a positive integer"),
            Err(Error::Config { ref key, .. }) if key == "BAD"
        ));
        assert!(parse_env::<u32>(&env, "NEG", "x").is_err());
        assert!(parse_env_bool(&env, "BAD").is_err());
    }

    #[test]
    fn load_reads_nothing_when_no_source_is_set() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("hiddengems.toml");
        std::fs::write(&empty, "").unwrap();
        let config = Config::load_from(&ConfigSources {
            cwd: dir.path(),
            project_file: None,
            user_file: Some(&empty),
            env: &no_env,
        })
        .unwrap();
        assert_eq!(config, Config::default());
    }
}
