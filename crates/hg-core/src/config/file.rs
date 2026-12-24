//! Changing a settings file from a program: `hgem config set` and the app's settings page.
//!
//! People edit the same file by hand, so a change keeps their comments and order, and a
//! change that would make the file unreadable is refused before anything is written.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use toml_edit::{DocumentMut, Item, Table, TableLike};

use super::settings::Config;
use super::{CONFIG_FILENAME, ENV_ANSWER_URL, ENV_EMBEDDING_URL, discovery, layers, retired};
use crate::error::{Error, Result};

/// A value for [`edit_file`].
pub type ConfigValue = toml::Value;

impl Config {
    /// The settings file of this user, whether it exists or not. `None` without a home folder.
    pub fn user_file() -> Option<PathBuf> {
        layers::user_config_file()
    }

    /// These settings as the text of a settings file.
    pub fn to_toml(&self) -> Result<String> {
        if self.use_generation_chain {
            let mut table = toml::Table::try_from(self)
                .map_err(|error| Error::config("settings", error.to_string()))?;
            table.remove("generation_provider");
            return toml::to_string_pretty(&table)
                .map_err(|error| Error::config("settings", error.to_string()));
        }
        toml::to_string_pretty(self).map_err(|error| Error::config("settings", error.to_string()))
    }
}

/// The `HG_*` variable that is set and wins over `key` in every file.
pub fn env_override(key: &str) -> Option<&'static str> {
    let key = key.trim();
    let also = match key {
        "embedding_provider" => Some(ENV_EMBEDDING_URL),
        "generation_provider" => Some(ENV_ANSWER_URL),
        _ => None,
    };
    [layers::env_key_for(key), also]
        .into_iter()
        .flatten()
        .find(|variable| std::env::var_os(variable).is_some())
}

/// The project file that applies in the current folder and wins over `key` in the user file.
pub fn project_override(key: &str) -> Option<PathBuf> {
    let key = key.trim();
    let path = discovery::find_project_file(&std::env::current_dir().ok()?)?;
    let project: toml::Table = toml::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
    find(&project, key).map(|_| path)
}

/// Sets each key (`retrieval.top_k`), or removes it with `None`. All or nothing. Creates the
/// file, and its folder, if there is none.
pub fn edit_file(path: &Path, changes: &[(&str, Option<ConfigValue>)]) -> Result<()> {
    edit_file_and_undo(path, changes).map(drop)
}

/// [`edit_file`]. Returns what each of the keys was before, for another [`edit_file`] that takes
/// only this change back.
pub fn edit_file_and_undo<'a>(
    path: &Path,
    changes: &[(&'a str, Option<ConfigValue>)],
) -> Result<Vec<(&'a str, Option<ConfigValue>)>> {
    // Two parts of the app can save at the same moment, and the later one would write over what
    // the other just saved. Another program, such as `hgem config set`, can still do that.
    static EDITING: Mutex<()> = Mutex::new(());
    let _editing = EDITING.lock().unwrap_or_else(PoisonError::into_inner);
    let before = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let in_file = |message: String| Error::config(path.display().to_string(), message);
    let old: toml::Table = toml::from_str(&before).map_err(|error| in_file(error.to_string()))?;
    let undo = changes
        .iter()
        .map(|(key, _)| (*key, find(&old, key.trim()).cloned()))
        .collect();
    let mut document: DocumentMut = before
        .parse()
        .map_err(|error: toml_edit::TomlError| in_file(error.to_string()))?;
    for (key, value) in changes {
        match value {
            Some(value) => set(document.as_table_mut(), key, value)?,
            None => remove(document.as_table_mut(), key)?,
        }
    }
    let after = document.to_string();
    // Retired settings that were there before may stay for now: this change may be the first
    // of several that take them out.
    for key in retired::found(&old) {
        if !changes.iter().any(|(changed, _)| changed.trim() == key) {
            remove(document.as_table_mut(), key)?;
        }
    }
    let config: Config =
        toml::from_str(&document.to_string()).map_err(|error| in_file(error.to_string()))?;
    config.validate()?;
    if after != before {
        replace(path, &after)?;
    }
    Ok(undo)
}

fn find<'a>(table: &'a toml::Table, key: &str) -> Option<&'a ConfigValue> {
    let mut parts = key.split('.');
    let first = table.get(parts.next()?)?;
    parts.try_fold(first, |value, part| value.get(part))
}

/// [`edit_file`] for one value typed by a person: `8`, `true` and `["a"]` are read as TOML,
/// anything else as text.
pub fn set_in_file(path: &Path, key: &str, typed: &str) -> Result<()> {
    let save = |value| {
        let mut changes = vec![(key, Some(value))];
        if key == "providers.external_embedding.model" {
            // The length of the previous model's vectors.
            changes.push(("providers.external_embedding.dimensions", None));
        }
        edit_file(path, &changes)
    };
    let text = ConfigValue::String(typed.to_owned());
    let Some(value) = parse(typed) else {
        return save(text);
    };
    // A model can be called `7`, so what looks like a number may have to be text.
    save(value).or_else(|error| save(text).map_err(|_| error))
}

fn parse(typed: &str) -> Option<ConfigValue> {
    let mut table: toml::Table = toml::from_str(&format!("value = {typed}")).ok()?;
    // A line break in `typed` could bring more keys.
    (table.len() == 1).then(|| table.remove("value")).flatten()
}

fn split(key: &str) -> Result<(Vec<&str>, &str)> {
    let mut parts: Vec<&str> = key.trim().split('.').collect();
    if parts.iter().any(|part| part.is_empty()) {
        return Err(Error::config(key, "is not the name of a setting"));
    }
    let name = parts.pop().unwrap_or_default();
    Ok((parts, name))
}

fn set(root: &mut Table, key: &str, value: &ConfigValue) -> Result<()> {
    let (sections, name) = split(key)?;
    let mut table: &mut dyn TableLike = root;
    for section in sections {
        table = table
            .entry(section)
            .or_insert_with(|| {
                // Only sections with a setting of their own get a header.
                let mut section = Table::new();
                section.set_implicit(true);
                Item::Table(section)
            })
            .as_table_like_mut()
            .ok_or_else(|| Error::config(key, format!("`{section}` is not a section")))?;
    }
    let mut new: toml_edit::Value = value
        .to_string()
        .parse()
        .map_err(|error: toml_edit::TomlError| Error::config(key, error.to_string()))?;
    match table.get_mut(name) {
        Some(Item::Value(old)) => {
            // Holds the comment at the end of the line.
            *new.decor_mut() = old.decor().clone();
            *old = new;
        }
        Some(_) => return Err(Error::config(key, "is a section, not a setting")),
        None => {
            table.insert(name, Item::Value(new));
        }
    }
    Ok(())
}

fn remove(root: &mut Table, key: &str) -> Result<()> {
    let (sections, name) = split(key)?;
    let mut table: &mut dyn TableLike = root;
    for section in sections {
        let Some(next) = table.get_mut(section).and_then(Item::as_table_like_mut) else {
            return Ok(());
        };
        table = next;
    }
    table.remove(name);
    Ok(())
}

/// Writes beside the file and renames, so that a crash cannot leave half of it.
fn replace(path: &Path, text: &str) -> Result<()> {
    // Settings kept in a dotfiles folder are a link. Renaming over it would cut the link.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(folder) = target.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(folder)?;
    }
    let seq = {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    };
    let temporary =
        target.with_file_name(format!(".{CONFIG_FILENAME}.{}.{seq}", std::process::id()));
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if let Ok(old) = std::fs::metadata(&target) {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            options.mode(old.permissions().mode() & 0o777);
        }
        let mut file = options.open(&temporary)?;
        #[cfg(not(unix))]
        if let Ok(old) = std::fs::metadata(&target) {
            file.set_permissions(old.permissions())?;
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, &target)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    Ok(written?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edited(before: &str, changes: &[(&str, Option<ConfigValue>)]) -> Result<String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hiddengems.toml");
        std::fs::write(&path, before).unwrap();
        let result = edit_file(&path, changes);
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        match result {
            Ok(()) => Ok(after),
            Err(error) => {
                assert_eq!(after, before, "a refused change writes nothing");
                Err(error)
            }
        }
    }

    #[test]
    fn a_change_keeps_comments_and_order() {
        let before = "# mine\noffline = false # for now\n\n[retrieval]\n# more\ntop_k = 5\n";
        let after = edited(
            before,
            &[
                ("offline", Some(true.into())),
                ("providers.external_answers.model", Some("m".into())),
                ("retrieval.top_k", None),
            ],
        )
        .unwrap();
        assert!(
            after.starts_with("# mine\noffline = true # for now\n"),
            "{after}"
        );
        assert!(
            after.ends_with("\n[providers.external_answers]\nmodel = \"m\"\n"),
            "{after}"
        );
        assert!(!after.contains("top_k"), "{after}");
    }

    #[test]
    fn a_change_the_program_could_not_read_is_refused() {
        for (key, value) in [
            ("retreival.top_k", ConfigValue::from(3)),
            ("retrieval.top_k", 0.into()),
            ("retrieval", 1.into()),
            ("offline.x", 1.into()),
            ("retrieval..top_k", 1.into()),
            (
                "providers.external_answers.base_url",
                "https://user:secret@host".into(),
            ),
        ] {
            let before = "offline = true\n[retrieval]\ntop_k = 5\n";
            assert!(edited(before, &[(key, Some(value))]).is_err(), "{key}");
        }
        // A mistake made by hand can be taken out again.
        assert_eq!(edited("oops = 1\n", &[("oops", None)]).unwrap(), "");
    }

    #[test]
    fn typed_values_get_the_type_the_setting_has() {
        let dir = tempfile::tempdir().unwrap();
        // The folder does not exist yet either.
        let path = dir.path().join("new/hiddengems.toml");
        for (key, typed) in [
            ("retrieval.top_k", "8"),
            ("offline", "true"),
            ("providers.external_answers.model", "7"),
            ("providers.external_embedding.dimensions", "768"),
            ("providers.external_embedding.model", "nomic-embed-text"),
            ("providers.chain.generation", "[\"openai\", \"gemini\"]"),
        ] {
            set_in_file(&path, key, typed).unwrap();
        }
        let config: Config = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(config.retrieval.top_k, 8);
        assert!(config.offline);
        let providers = &config.providers;
        assert_eq!(providers.external_answers.model.as_deref(), Some("7"));
        assert_eq!(
            providers.external_embedding.model.as_deref(),
            Some("nomic-embed-text")
        );
        assert_eq!(providers.external_embedding.dimensions, None);
        assert_eq!(providers.chain.generation, ["openai", "gemini"]);
        // What is shown can be used as a file.
        assert_eq!(
            toml::from_str::<Config>(&config.to_toml().unwrap()).unwrap(),
            config
        );

        let error = set_in_file(&path, "retrieval.top_k", "0").unwrap_err();
        assert!(error.to_string().contains("greater than 0"), "{error}");
        assert!(set_in_file(&path, "retrieval.top_k", "1\noffline = false").is_err());
    }

    #[test]
    fn a_change_can_be_taken_back_without_what_came_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hiddengems.toml");
        let read = || toml::from_str::<toml::Table>(&std::fs::read_to_string(&path).unwrap());
        std::fs::write(&path, "offline = true # mine\n[retrieval]\ntop_k = 5\n").unwrap();
        let undo = edit_file_and_undo(
            &path,
            &[
                ("retrieval.top_k", Some(8.into())),
                ("providers.external_answers.model", Some("m".into())),
            ],
        )
        .unwrap();
        edit_file(&path, &[("audio.speakers", Some("off".into()))]).unwrap();
        edit_file(&path, &undo).unwrap();
        let after = read().unwrap();
        assert_eq!(after["retrieval"]["top_k"], 5.into());
        assert_eq!(after["audio"]["speakers"], "off".into());
        let config: Config = after.try_into().unwrap();
        assert_eq!(config.providers, Config::default().providers);
    }

    #[test]
    fn changes_at_the_same_time_are_all_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hiddengems.toml");
        let sections = ["external_embedding", "external_answers", "external_speech"];
        let mut keys = vec!["embedding_provider".to_owned(), "audio.device".to_owned()];
        for section in sections {
            keys.push(format!("providers.{section}.model"));
            keys.push(format!("providers.{section}.base_url"));
        }
        let start = std::sync::Barrier::new(keys.len());
        std::thread::scope(|scope| {
            for key in &keys {
                scope.spawn(|| {
                    start.wait();
                    let value = "http://localhost:1/v1".into();
                    edit_file(&path, &[(key, Some(value))]).unwrap();
                });
            }
        });
        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(saved.matches("localhost").count(), keys.len(), "{saved}");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_file_stays_a_link_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles.toml");
        std::fs::write(&real, "").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("hiddengems.toml");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        edit_file(&link, &[("offline", Some(true.into()))]).unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "offline = true\n");
        assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
}
