//! `hgem` command-line front end (IDX-8, milestone M1 gate).
//!
//! Thin `main.rs` delegates here; `run` is the testable entry point. Subcommands:
//! `ingest` (walk -> parse -> pipeline), `search` (prefix-embedded query -> ranked hits),
//! `ask` / `ask-stream` (IDX-14: streamed cited answers), `translate`, `stats`, `gc` (IDX-15:
//! TTL sweep + vacuum), `config`, `reindex`, `models` (IDX-17: list/download/remove/gc the models dir),
//! `map` (IDX-16, feature `docmap`), `serve` (IDX-19, feature `serve`: the index
//! over gRPC, `serve/`), `status`, `record`, `transcribe`, `meetings`, `insights`
//! and `speakers` (AUD-10, feature `audio`).

pub mod args;
pub mod commands;
pub mod embedder;
mod plain;
#[cfg(feature = "serve")]
pub mod serve;

use std::io::Write;

use clap::Parser;
use hiddengems_core::config::{Config, Overrides};

pub use args::{Cli, Command, ConfigCommand, ModelsCommand};

/// The exit code the process should end with.
pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR: i32 = 1;

/// Parses the process arguments and runs the requested command.
pub fn run() -> i32 {
    let cli = Cli::parse();
    init_tracing(cli.verbose);
    match dispatch(cli) {
        Ok(code) => code,
        Err(error) => {
            // Can quote a file name or a server's reply.
            let _ = writeln!(plain::Plain(std::io::stderr()), "hgem: {error:#}");
            EXIT_ERROR
        }
    }
}

fn dispatch(cli: Cli) -> anyhow::Result<i32> {
    if let Some(Command::Config { command }) = &cli.command
        && let Some(code) =
            commands::config::edit(command, cli.config.as_deref(), &mut std::io::stdout())?
    {
        return Ok(code);
    }
    let ingest_output = match &cli.command {
        Some(Command::Ingest { output, .. }) => output.clone(),
        _ => None,
    };
    let mut config = Config::load_with_project_file(cli.config.as_deref())?;
    Overrides {
        offline: cli.offline.then_some(true),
        data_dir: cli.data_dir,
        db_path: ingest_output.or(cli.db),
        embedding_url: cli.embedding_url,
        embedding_model: cli.embedding_model,
        answer_url: cli.answer_url,
        answer_model: cli.answer_model,
        ..Overrides::default()
    }
    .apply(&mut config)?;
    if config.db_path().is_dir() {
        anyhow::bail!(
            "`{}` is a directory; `--db` expects a database file path (use `--data-dir` for a folder)",
            config.db_path().display()
        );
    }
    if config.db_path_override.is_some()
        && !config.db_path().exists()
        && matches!(
            &cli.command,
            Some(
                Command::Search { .. }
                    | Command::Ask { .. }
                    | Command::AskStream { .. }
                    | Command::Translate { .. }
                    | Command::Remove { .. }
                    | Command::Reindex
            )
        )
    {
        anyhow::bail!(
            "database file not found: {} (run `hgem ingest <PATH> --db {}` first)",
            config.db_path().display(),
            config.db_path().display()
        );
    }
    tracing::debug!(
        data_dir = %config.data_dir.display(),
        embedding_provider = %config.embedding_provider,
        offline = config.offline,
        "configuration loaded"
    );

    // The command layer is handed the line-buffered `Stdout` handle, not a held
    // `StdoutLock`: each write locks briefly, so a log line or progress print from
    // another thread can never deadlock against a command that is mid-run.
    let offline = config.offline;
    let mut stdout = plain::Plain(std::io::stdout());
    let out: &mut dyn std::io::Write = &mut stdout;
    let code = match cli.command {
        None => {
            locations(&config, out)?;
            EXIT_OK
        }
        Some(Command::Ingest {
            paths,
            no_recursive,
            prune,
            language,
            ..
        }) => commands::ingest::run(
            &config,
            &paths,
            !no_recursive,
            prune,
            language.as_deref(),
            offline,
            out,
        )?,
        Some(Command::Remove { targets }) => {
            commands::remove::run(&config, &targets, offline, out)?
        }
        Some(Command::Ignore { rules }) => commands::ignore::run(&config, &rules, offline, out)?,
        Some(Command::Search {
            query,
            k,
            doc,
            min_sim,
            json,
            everything: true,
        }) => commands::query::everything(&config, &query, k, &doc, min_sim, json, out)?,
        Some(Command::Search {
            query,
            k,
            doc,
            min_sim,
            json,
            everything: false,
        }) => commands::query::search(&config, &query, k, &doc, min_sim, json, offline, out)?,
        Some(Command::Ask {
            question,
            json,
            options,
        }) => commands::ask::run(&config, &question, json, options, offline, out)?,
        Some(Command::AskStream { question, options }) => {
            commands::ask::run(&config, &question, false, options, offline, out)?
        }
        Some(Command::Translate { target, to, again }) => {
            commands::translate::run(&config, &target, &to, again, offline, out)?
        }
        Some(Command::Stats) => commands::query::stats(&config, out)?,
        Some(Command::Gc { dry_run }) => commands::gc::run(&config, dry_run, out)?,
        Some(Command::Reindex) => commands::reindex::run(&config, offline, out)?,
        Some(Command::Config { command }) => commands::config::run(&config, &command, out)?,
        Some(Command::Setup { yes }) => commands::setup::run(&config, yes, out)?,
        Some(Command::Models { command }) => commands::models::run(&config, command, out)?,
        #[cfg(feature = "audio")]
        Some(Command::Record { options }) => commands::record::run(&config, options, offline, out)?,
        #[cfg(feature = "audio")]
        Some(Command::Transcribe { files, name }) => {
            commands::transcribe::run(&config, &files, name.as_deref(), offline, out)?
        }
        #[cfg(feature = "audio")]
        Some(Command::Meetings { command }) => {
            commands::meetings::run(&config, command, offline, out)?
        }
        #[cfg(feature = "audio")]
        Some(Command::Insights { meeting, questions }) => {
            commands::insights::run(&config, &meeting, &questions, offline, out)?
        }
        #[cfg(feature = "audio")]
        Some(Command::Speakers { command }) => {
            commands::speakers::run(&config, command, offline, out)?
        }
        #[cfg(feature = "docmap")]
        Some(Command::Map { json }) => commands::map::run(&config, json, out)?,
        #[cfg(feature = "serve")]
        Some(Command::Serve) => serve::run(&config, offline, out)?,
        Some(Command::Status) => commands::query::status(&config, out)?,
    };
    out.flush()?;
    Ok(code)
}

/// The no-subcommand report: where hiddengems keeps its state on this machine.
fn locations(config: &Config, out: &mut dyn std::io::Write) -> anyhow::Result<()> {
    writeln!(
        out,
        "hgem {} (ingest -> search; try `hgem --help`)",
        env!("CARGO_PKG_VERSION")
    )?;
    writeln!(out, "data dir:   {}", config.data_dir.display())?;
    writeln!(out, "index:      {}", config.db_path().display())?;
    writeln!(out, "models dir: {}", config.models_dir().display())?;
    writeln!(out, "embedder:   {}", config.embedding_provider)?;
    writeln!(out, "generator:  {}", config.generation_provider)?;
    Ok(())
}

fn log_filter(verbose: u8) -> &'static str {
    match verbose {
        // The PDF library warns about single letters of a font, a thousand lines for one manual,
        // and llama.cpp about the inside of models that work.
        0 => "warn,pdf_extract=error,llama-cpp-2=error",
        1 => "info",
        2 => "debug",
        _ => "trace",
    }
}

/// Logs to stderr (never stdout: `--json` and piped output must stay parseable);
/// warnings and above unless `-v` is passed. `RUST_LOG` overrides both.
fn init_tracing(verbose: u8) {
    use tracing_subscriber::EnvFilter;

    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(log_filter(verbose)));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .try_init()
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing::Level;
    use tracing_subscriber::{EnvFilter, fmt};

    #[test]
    fn warnings_of_llama_cpp_need_verbose() {
        // The target is the one that `llama-cpp-2` gives its messages.
        let shown = |verbose| {
            let filter = EnvFilter::new(log_filter(verbose));
            let log = fmt().with_env_filter(filter).finish();
            tracing::subscriber::with_default(log, || {
                [
                    tracing::enabled!(target: "llama-cpp-2", Level::WARN),
                    tracing::enabled!(target: "llama-cpp-2", Level::ERROR),
                    tracing::enabled!(Level::WARN),
                ]
            })
        };
        assert_eq!(shown(0), [false, true, true]);
        assert_eq!(shown(1), [true, true, true]);
    }
}
