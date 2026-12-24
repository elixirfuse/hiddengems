//! `hgem models` (IDX-17): inspect, download, remove and garbage-collect the models
//! directory. Listing is a read-only survey ([`hiddengems_core::models::survey`]) and
//! verify a read-only rehash; download/remove/gc mutate through the core operations under the advisory
//! `.manifest.lock`. Progress renders as a hand-rolled stderr line — no progress-bar
//! dependency.

use std::path::Path;

use anyhow::Context;

use hiddengems_core::config::Config;
use hiddengems_core::models::{self, FileState, ModelState};

use crate::ModelsCommand;
use crate::commands::query::human_bytes;

/// Runs `hgem models <subcommand>`; returns the process exit code.
pub fn run(
    config: &Config,
    command: ModelsCommand,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    match command {
        ModelsCommand::List => list(config, out),
        ModelsCommand::Download {
            id,
            from,
            #[cfg(feature = "pirateface")]
            pirateface,
        } => {
            let entry = downloadable(config, &id)?;
            #[cfg(feature = "pirateface")]
            if pirateface {
                return super::pirateface::download(config, &entry, out);
            }
            let client = match from {
                Some(url) => models::HfClient::mirror(&url),
                None => models::HfClient::new(),
            }
            .context("building the download client")?;
            fetch(&config.models_dir(), &entry, &client, out)
        }
        ModelsCommand::Verify { id } => verify(config, id.as_deref(), out),
        ModelsCommand::Remove { id, force } => remove(config, &id, force, out),
        ModelsCommand::Gc => gc(config, out),
    }
}

/// `hgem models list`: installed models, then known-but-not-installed catalog entries.
fn list(config: &Config, out: &mut dyn std::io::Write) -> anyhow::Result<i32> {
    let models_dir = config.models_dir();
    let rows =
        models::survey(&models_dir, &models::catalog()).context("surveying the models dir")?;

    writeln!(out, "models dir: {}", models_dir.display()).context("writing models list")?;
    if rows.is_empty() {
        writeln!(out, "(no models known)").context("writing models list")?;
        return Ok(0);
    }
    for row in rows {
        writeln!(out, "{}", render_row(&row)).context("writing models list")?;
    }
    Ok(0)
}

/// One `list` row: `<id>  <state>  <size>  refs <n> (<holders>)  <revision>  <role>`.
fn render_row(row: &models::ModelInfo) -> String {
    let state = match row.state {
        ModelState::Installed => "installed".to_owned(),
        ModelState::Partial => "partial".to_owned(),
        ModelState::Missing => "missing".to_owned(),
        ModelState::Untracked => "untracked".to_owned(),
    };
    let size = match row.state {
        ModelState::Installed | ModelState::Partial | ModelState::Untracked => {
            human_bytes(row.size_on_disk)
        }
        ModelState::Missing => match row.expected_bytes {
            Some(expected) => format!("~{}", human_bytes(expected)),
            None => "-".to_owned(),
        },
    };
    let refs = if row.refs.is_empty() {
        "refs 0".to_owned()
    } else {
        format!("refs {} ({})", row.refs.len(), row.refs.join(","))
    };
    // A commit is shortened for display; the manifest keeps all 40 digits.
    let revision = match row.revision.get(..12) {
        Some(short) if row.revision.len() == 40 => short,
        _ => &row.revision,
    };
    format!(
        "{:<24} {:<10} {:>10}  {:<18} {:<12} {}",
        row.id, state, size, refs, revision, row.role
    )
}

/// The catalog entry `id`, which must have pinned files to download or verify.
fn pinned_entry(id: &str) -> anyhow::Result<models::ModelEntry> {
    let entry = models::catalog_entry(id).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown model `{id}`; known: {}",
            models::catalog()
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    if !entry.downloadable() {
        anyhow::bail!(
            "`{}` has no pinned download ({}); {}",
            id,
            entry.role,
            entry.description
        );
    }
    Ok(entry)
}

/// `hgem models verify [<id>]`: offline and read-only. An explicit id must be installed;
/// without one, pinned models that are not installed are skipped.
fn verify(config: &Config, id: Option<&str>, out: &mut dyn std::io::Write) -> anyhow::Result<i32> {
    let models_dir = config.models_dir();
    let entries = match id {
        Some(id) => vec![pinned_entry(id)?],
        None => models::catalog()
            .into_iter()
            .filter(|entry| entry.downloadable() && models_dir.join(&entry.id).is_dir())
            .collect(),
    };
    if entries.is_empty() {
        writeln!(out, "no pinned models installed").context("writing verify report")?;
    }
    let mut code = 0;
    for entry in entries {
        let checks = models::verify(&models_dir, &entry)
            .with_context(|| format!("verifying `{}`", entry.id))?;
        for check in &checks {
            let state = match check.state {
                FileState::Verified => "ok",
                FileState::Missing => "MISSING",
                FileState::Mismatch => "MISMATCH",
            };
            writeln!(out, "{}  {:<8}  {}", entry.id, state, check.path)
                .context("writing verify report")?;
        }
        if checks.iter().any(|c| c.state != FileState::Verified) {
            code = 1;
            writeln!(
                out,
                "run `hgem models download {}` to replace them",
                entry.id
            )
            .context("writing verify report")?;
        }
    }
    Ok(code)
}

/// The catalog entry to download, refused under `--offline`.
fn downloadable(config: &Config, id: &str) -> anyhow::Result<models::ModelEntry> {
    if config.offline {
        anyhow::bail!("`hgem models download` fetches from the network; drop --offline to run it");
    }
    pinned_entry(id)
}

/// `hgem models download`: resumable fetch of the pinned files from `source` into the models
/// dir, with a report.
pub(super) fn fetch(
    models_dir: &Path,
    entry: &models::ModelEntry,
    source: &dyn models::ModelSource,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    let sink = progress_sink(&entry.id, &|fragment: &str| eprint!("{fragment}"));
    let report = crate::commands::block_on(models::ensure_model(source, models_dir, entry, &sink))
        .context("downloading the model")?;

    writeln!(out, "model dir:    {}", report.model_dir.display()).context("writing download")?;
    writeln!(out, "downloaded:   {}", joined(&report.downloaded)).context("writing download")?;
    if !report.resumed.is_empty() {
        writeln!(out, "resumed:      {}", joined(&report.resumed)).context("writing download")?;
    }
    if !report.replaced.is_empty() {
        writeln!(
            out,
            "replaced:     {} (did not match the pin)",
            joined(&report.replaced)
        )
        .context("writing download")?;
    }
    if !report.already.is_empty() {
        writeln!(out, "already verified: {}", joined(&report.already))
            .context("writing download")?;
    }
    Ok(0)
}

/// The stderr progress sink: one `\r`-rewritten line per file, redrawn when the integer
/// percentage changes (at most ~100 redraws for any file size). `emit` receives the raw
/// fragments, so tests collect instead of touching the real stderr.
fn progress_sink<'a>(
    id: &'a str,
    emit: &'a (dyn Fn(&str) + Send + Sync),
) -> impl Fn(&models::DownloadProgress<'_>) + Send + Sync + 'a {
    use std::sync::atomic::{AtomicU8, Ordering};

    // 255 = "nothing drawn yet" (percentages are 0..=100); atomics keep the closure
    // Send + Sync for the core callback bound.
    let last = AtomicU8::new(255);
    move |event: &models::DownloadProgress<'_>| {
        if event.total == 0 {
            return;
        }
        let percent = ((event.bytes_done.min(event.total) * 100) / event.total) as u8;
        let done = event.bytes_done >= event.total;
        if percent != last.load(Ordering::Relaxed) || done {
            last.store(percent, Ordering::Relaxed);
            emit(&format!(
                "\r{}: {} {} / {} ({percent}%)",
                id,
                event.path,
                human_bytes(event.bytes_done),
                human_bytes(event.total)
            ));
            if done {
                emit("\n");
            }
        }
    }
}

fn joined(names: &[String]) -> String {
    if names.is_empty() {
        "-".to_owned()
    } else {
        names.join(", ")
    }
}

/// `hgem models remove <id> [--force]`: refuses referenced models with the refcount.
fn remove(
    config: &Config,
    id: &str,
    force: bool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    match models::remove(&config.models_dir(), id, force).context("removing the model")? {
        models::RemoveVerdict::Removed { id, bytes } => {
            writeln!(out, "removed {id} ({})", human_bytes(bytes)).context("writing remove")?;
            Ok(0)
        }
        models::RemoveVerdict::Refused { id, refs } => {
            anyhow::bail!(
                "refusing to remove `{id}`: refcount {} (references: {}); pass --force to \
                 remove it anyway",
                refs.len(),
                refs.join(", ")
            );
        }
    }
}

/// `hgem models gc`: unreferenced models and stale `.part` partial downloads.
fn gc(config: &Config, out: &mut dyn std::io::Write) -> anyhow::Result<i32> {
    let outcome = models::gc(&config.models_dir()).context("collecting unreferenced models")?;
    let ids = if outcome.models.is_empty() {
        "-".to_owned()
    } else {
        outcome.models.join(", ")
    };
    writeln!(out, "models removed:      {} ({ids})", outcome.models.len())
        .context("writing gc report")?;
    writeln!(out, "partial downloads:   {}", outcome.part_files.len())
        .context("writing gc report")?;
    writeln!(
        out,
        "bytes reclaimed:     {}",
        human_bytes(outcome.bytes_reclaimed)
    )
    .context("writing gc report")?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_render_state_size_refs_and_roles() {
        let row = models::ModelInfo {
            id: "embeddinggemma-2-onnx".to_owned(),
            revision: "main".to_owned(),
            role: "embedding".to_owned(),
            description: "d".to_owned(),
            state: ModelState::Installed,
            refs: vec!["index".to_owned()],
            size_on_disk: 1_089_280_674,
            expected_bytes: Some(1_089_280_674),
            downloadable: true,
        };
        let line = render_row(&row);
        assert!(line.contains("embeddinggemma-2-onnx"), "{line}");
        assert!(line.contains("installed"), "{line}");
        assert!(line.contains("refs 1 (index)"), "{line}");
        assert!(line.contains("main"), "{line}");

        let commit = "daa72c51243991dfcaf9f9137d2c573d8f7790c0".to_owned();
        let pinned = models::ModelInfo {
            revision: commit.clone(),
            ..row.clone()
        };
        let line = render_row(&pinned);
        assert!(line.contains("daa72c512439 "), "{line}");
        assert!(!line.contains(&commit), "{line}");

        let missing = models::ModelInfo {
            state: ModelState::Missing,
            refs: Vec::new(),
            expected_bytes: Some(2_500_000_000),
            ..row.clone()
        };
        let line = render_row(&missing);
        assert!(line.contains("missing"), "{line}");
        assert!(line.contains("refs 0"), "{line}");
        assert!(line.contains("~2.3 GiB"), "{line}");

        let untracked = models::ModelInfo {
            state: ModelState::Untracked,
            refs: Vec::new(),
            expected_bytes: None,
            size_on_disk: 5,
            ..missing
        };
        let line = render_row(&untracked);
        assert!(line.contains("untracked"), "{line}");
    }

    #[test]
    fn progress_redraws_on_percent_changes_and_finishes_with_a_newline() {
        let emitted = std::sync::Mutex::new(Vec::new());
        let collect = |fragment: &str| emitted.lock().unwrap().push(fragment.to_owned());
        let sink = progress_sink("m", &collect);
        // 0 -> 50 -> 100: one line per redraw plus the final newline.
        for done in [0u64, 5, 10] {
            sink(&models::DownloadProgress {
                repo: "r",
                path: "model.bin",
                bytes_done: done,
                total: 10,
                resumed: false,
            });
        }
        let lines = emitted.lock().unwrap().join("");
        assert!(lines.contains("\rm: model.bin 0 B / 10 B (0%)"), "{lines}");
        assert!(lines.contains("(50%)"), "{lines}");
        assert!(lines.contains("(100%)\n"), "{lines}");
        assert_eq!(emitted.lock().unwrap().len(), 4, "0%, 50%, 100%, newline");
    }
}
