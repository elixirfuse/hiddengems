//! `hgem ingest` (IDX-8): prints what [`hiddengems::Engine::ingest`] reports, one line per
//! file. Scripts may read these lines, so keep their form.

use std::collections::HashSet;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Context;

use hiddengems::{
    Engine, FileOutcome, FileReport, IngestEvent, IngestOptions, IngestReport, Language,
    TranslateOutcome,
};
use hiddengems_core::config::Config;

/// Exit code returned when `hgem ingest` is interrupted with Ctrl-C (POSIX 128 + SIGINT).
const EXIT_INTERRUPTED: i32 = 130;

/// Aborts a spawned task when dropped so signal listeners never leak on the static runtime.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs `hgem ingest <paths>...`; returns the process exit code. A failing `out` or Ctrl-C
/// ends the run after the current file. `prune` then drops files that are gone from the
/// folders, and `language` adds a translation to each document that is in another one.
pub fn run(
    config: &Config,
    paths: &[PathBuf],
    recursive: bool,
    prune: bool,
    language: Option<&str>,
    offline: bool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    if paths.is_empty() {
        anyhow::bail!("ingest needs at least one file or folder");
    }
    let language = language.map(super::language).transpose()?;
    let engine = super::open_engine(config, offline)?;
    let stop = Arc::new(AtomicBool::new(false));
    let _signal_guard = super::block_on(async {
        let signal_stop = Arc::clone(&stop);
        AbortOnDrop(tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                signal_stop.store(true, Ordering::Relaxed);
                eprintln!("hgem: stopping after this file; press Ctrl-C again to stop now");
            }
            // Listening took the default away for good, and one file can take minutes. The
            // index keeps the earlier version of it.
            if tokio::signal::ctrl_c().await.is_ok() {
                std::process::exit(EXIT_INTERRUPTED);
            }
        }))
    });
    let mut written = Ok(());
    let report =
        super::block_on(
            engine.ingest_with_options(paths, IngestOptions { recursive }, |event| {
                if let IngestEvent::Finished(file) = event {
                    written = writeln!(out, "{}", line(file));
                }
                if written.is_err() || stop.load(Ordering::Relaxed) {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            }),
        )?;
    written.context("writing progress")?;
    if stop.load(Ordering::Relaxed) {
        eprintln!("hgem: interrupted; finished files are saved in the index");
        return Ok(EXIT_INTERRUPTED);
    }
    if report.files.is_empty() {
        writeln!(out, "(no files found)").context("writing progress")?;
    }
    if prune {
        // After the run: a moved file is indexed at its new place before the old entry goes.
        let pruned = super::block_on(engine.prune(paths)).context("removing deleted files")?;
        for file in &pruned.removed {
            writeln!(
                out,
                "removed {} (no longer at {})",
                file.document_id,
                file.path.display()
            )
            .context("writing progress")?;
        }
        for folder in &pruned.empty_folders {
            eprintln!(
                "hgem: {} is empty, so nothing from it was removed. If it is a drive, connect \
                 it. Otherwise use `hgem remove`.",
                folder.display()
            );
        }
    }
    // Last, because it is slow: search has every file by now.
    let translated = match language {
        Some(language) => translate(&engine, &report, &language, &stop, out)?,
        None => true,
    };
    if stop.load(Ordering::Relaxed) {
        eprintln!("hgem: interrupted; finished files are saved in the index");
        return Ok(EXIT_INTERRUPTED);
    }
    Ok(i32::from(!translated || report.failures().next().is_some()))
}

/// Translates what the run indexed or found unchanged. Returns whether all of it worked.
fn translate(
    engine: &Engine,
    report: &IngestReport,
    language: &Language,
    stop: &AtomicBool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<bool> {
    let mut seen = HashSet::new();
    let mut complete = true;
    for file in &report.files {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let (FileOutcome::Indexed { document_id, .. } | FileOutcome::Skipped { document_id, .. }) =
            &file.outcome
        else {
            continue;
        };
        if !seen.insert(document_id) {
            continue;
        }
        match super::block_on(engine.add_translation(document_id, language)) {
            Ok(TranslateOutcome::Made(_)) => {
                writeln!(out, "translated {document_id} ({})", language.code())
            }
            Ok(TranslateOutcome::UnknownLanguage) => {
                writeln!(
                    out,
                    "not translated {document_id} (language not recognized)"
                )
            }
            Ok(_) => Ok(()),
            Err(error) => {
                // Without a model every document would fail with the same words.
                super::block_on(engine.answer_model())
                    .context("the files are indexed, but not translated")?;
                complete = false;
                writeln!(out, "not translated {document_id}: {error}")
            }
        }
        .context("writing progress")?;
    }
    Ok(complete)
}

fn line(file: &FileReport) -> String {
    match &file.outcome {
        FileOutcome::Indexed {
            document_id,
            chunks,
            embed_calls,
            ..
        } => format!("indexed {document_id} ({chunks} chunks, {embed_calls} embed calls)"),
        FileOutcome::Skipped {
            document_id,
            reason,
        } => format!("skipped {document_id} ({reason})"),
        FileOutcome::Failed(failure) => match &failure.document_id {
            Some(document_id) => format!("failed {document_id}: {failure}"),
            None => format!("failed {}: {failure}", file.path.display()),
        },
        // `FileOutcome` can grow; the form of a new outcome is not known here.
        other => format!("done {}: {other:?}", file.path.display()),
    }
}
