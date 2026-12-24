//! `hgem gc` (IDX-15): one TTL sweep + orphan-source GC, then `VACUUM` through
//! [`Store::vacuum`] — the only sanctioned way to vacuum the index, because `VACUUM`
//! can renumber the implicit `documents` rowids the external-content `fts` table is
//! keyed by and fires no triggers, so the full-text index is rebuilt afterwards.

use anyhow::Context;

use hiddengems_core::config::Config;
use hiddengems_core::store::Store;

use crate::commands::query::human_bytes;

/// Runs `hgem gc`; returns the process exit code.
pub fn run(config: &Config, dry_run: bool, out: &mut dyn std::io::Write) -> anyhow::Result<i32> {
    let store = Store::open(config.db_path()).context("opening the index")?;
    let report = if dry_run {
        store.gc_dry_run().context("running the dry-run sweep")?
    } else {
        let report = store.gc().context("running the TTL sweep")?;
        store.vacuum().context("vacuuming the index")?;
        report
    };

    writeln!(out, "chunks deleted:      {}", report.chunks_deleted)
        .context("writing the gc report")?;
    writeln!(out, "documents deleted:   {}", report.sources_deleted)
        .context("writing the gc report")?;
    writeln!(
        out,
        "bytes reclaimed:     {} (payload estimate)",
        human_bytes(report.bytes_reclaimed)
    )
    .context("writing the gc report")?;
    if dry_run {
        writeln!(
            out,
            "(dry run: nothing was deleted; run `hgem gc` to apply)"
        )
        .context("writing the gc report")?;
    }
    Ok(0)
}
