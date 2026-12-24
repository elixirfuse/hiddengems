//! `hgem config`: reads and changes the settings file, and tries the configured servers.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Context;

use hiddengems::EngineOptions;
use hiddengems::servers::{self, Purpose};
use hiddengems_core::config::{self, Config};

use crate::ConfigCommand;

/// The commands that must also work when the settings cannot be loaded, so that a mistake
/// can be corrected. `None`: the command needs the loaded settings, see [`run`].
pub fn edit(
    command: &ConfigCommand,
    given: Option<&Path>,
    out: &mut dyn Write,
) -> anyhow::Result<Option<i32>> {
    let (key, value) = match command {
        ConfigCommand::Path => {
            writeln!(out, "{}", file(given)?.display())?;
            return Ok(Some(crate::EXIT_OK));
        }
        ConfigCommand::Set { key, value } => (key, Some(value)),
        ConfigCommand::Unset { key } => (key, None),
        ConfigCommand::Show | ConfigCommand::Check => return Ok(None),
    };
    let path = file(given)?;
    match value {
        Some(value) => config::set_in_file(&path, key, value)?,
        None => config::edit_file(&path, &[(key, None)])?,
    }
    writeln!(out, "saved {}", path.display())?;
    // Otherwise the next command would seem to ignore what was just saved.
    if let Some(variable) = config::env_override(key) {
        eprintln!("hgem: {variable} is set and wins over this file");
    } else if given.is_none()
        && let Some(project) = config::project_override(key)
    {
        eprintln!("hgem: {} wins over this file here", project.display());
    }
    Ok(Some(crate::EXIT_OK))
}

fn file(given: Option<&Path>) -> anyhow::Result<PathBuf> {
    match given {
        Some(path) => Ok(path.to_path_buf()),
        None => Config::user_file().context("there is no home folder to keep the settings in"),
    }
}

/// `show` and `check`.
pub fn run(config: &Config, command: &ConfigCommand, out: &mut dyn Write) -> anyhow::Result<i32> {
    if matches!(command, ConfigCommand::Check) {
        return check(config, out);
    }
    write!(out, "{}", config.to_toml()?)?;
    Ok(crate::EXIT_OK)
}

fn check(config: &Config, out: &mut dyn Write) -> anyhow::Result<i32> {
    let checks = super::block_on(servers::check(config, &EngineOptions::from_env()));
    if checks.is_empty() {
        writeln!(out, "no server of your own is set up")?;
    }
    let mut code = crate::EXIT_OK;
    for (purpose, result) in checks {
        let name = match purpose {
            Purpose::Search => "search",
            Purpose::Answers => "answers",
            Purpose::Speech => "recordings",
        };
        match result {
            Ok(server) => writeln!(out, "{name}: ok, {} at {}", server.model, server.base_url)?,
            Err(error) => {
                writeln!(out, "{name}: failed, {error}")?;
                code = crate::EXIT_ERROR;
            }
        }
    }
    Ok(code)
}
