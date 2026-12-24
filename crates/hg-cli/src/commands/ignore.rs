//! `hgem ignore` (IDX-22): what stays out of the index. Never touches a file.

use std::path::PathBuf;

use anyhow::Context;

use hiddengems::{IgnoreRule, Ignoring};
use hiddengems_core::config::Config;

#[derive(clap::Args, Debug)]
pub struct Rules {
    /// Files or folders to keep out; without any and without --pattern, prints the list
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,
    /// Keep out files and folders with such a name, as in a gitignore file: '*.csv', 'drafts/'
    // Not told from a path by its look: a shell turns an unquoted *.csv into file names.
    #[arg(long = "pattern", value_name = "PATTERN")]
    patterns: Vec<String>,
    /// Stop ignoring them
    #[arg(long)]
    remove: bool,
}

/// Returns the process exit code: 1 when something was refused or not on the list.
pub fn run(
    config: &Config,
    rules: &Rules,
    offline: bool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    let paths = rules.paths.iter().cloned().map(IgnoreRule::Path);
    let patterns = rules.patterns.iter().cloned().map(IgnoreRule::Pattern);
    let chosen: Vec<_> = paths.chain(patterns).collect();
    if chosen.is_empty() && rules.remove {
        anyhow::bail!("--remove needs a path or a --pattern; `hgem ignore` prints the list");
    }
    let engine = super::open_engine(config, offline)?;
    if chosen.is_empty() {
        for rule in super::block_on(engine.ignored())? {
            match rule {
                IgnoreRule::Path(path) => writeln!(out, "path     {}", path.display()),
                IgnoreRule::Pattern(pattern) => writeln!(out, "pattern  {pattern}"),
            }
            .context("writing the list")?;
        }
        return Ok(0);
    }
    let mut code = 0;
    for rule in &chosen {
        let name = match rule {
            IgnoreRule::Path(path) => path.display().to_string(),
            IgnoreRule::Pattern(pattern) => pattern.clone(),
        };
        let (done, line) = if rules.remove {
            let removed = super::block_on(engine.stop_ignoring(rule))
                .with_context(|| format!("no longer ignoring {name}"))?;
            match removed {
                true => (true, format!("no longer ignoring {name}")),
                false => (false, format!("not on the list: {name}")),
            }
        } else {
            let answer =
                super::block_on(engine.ignore(rule)).with_context(|| format!("ignoring {name}"))?;
            match answer {
                Ignoring::Ignored { documents } => (
                    true,
                    format!("ignoring {name} (left the index: {documents})"),
                ),
                Ignoring::Watched { folder } => (
                    false,
                    format!(
                        "not ignored: the desktop app follows {}; stop that there first",
                        folder.display()
                    ),
                ),
                Ignoring::BadPattern => (
                    false,
                    format!(
                        "not ignored: `{name}` is not one name such as '*.csv' or 'drafts/'; \
                         for one place, give its path"
                    ),
                ),
                // `Ignoring` can grow. Not knowing what happened is not success.
                other => (false, format!("not ignored: {name}: {other:?}")),
            }
        };
        if !done {
            code = 1;
        }
        writeln!(out, "{line}").context("writing the result")?;
    }
    Ok(code)
}
