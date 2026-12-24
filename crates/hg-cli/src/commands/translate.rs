//! `hgem translate`: a document in another language, saved beside the original.

use std::path::Path;

use anyhow::{Context, bail};

use hiddengems::TranslateOutcome;
use hiddengems_core::config::Config;

/// Runs `hgem translate <id|path> --to <language>`; returns the process exit code. As in
/// `hgem remove`, an id wins over a file of the same name.
pub fn run(
    config: &Config,
    target: &str,
    to: &str,
    again: bool,
    offline: bool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    let language = super::language(to)?;
    let engine = super::open_engine(config, offline)?;
    let mut line_open = false;
    let mut write = |text: &str| {
        line_open = !text.ends_with('\n');
        out.write_all(text.as_bytes())?;
        Ok(out.flush()?)
    };
    let outcome = super::block_on(async {
        let found = engine
            .translate(target, &language, again, &mut write)
            .await?;
        if found != TranslateOutcome::NotFound {
            return Ok(found);
        }
        match engine.document_at(Path::new(target)).await? {
            Some(id) => engine.translate(&id, &language, again, &mut write).await,
            None => Ok(TranslateOutcome::NotFound),
        }
    })
    .with_context(|| format!("translating {target}"))?;
    if outcome == TranslateOutcome::NotFound {
        bail!("not in the index: {target}");
    }
    if line_open {
        writeln!(out).context("writing the translation")?;
    }
    if outcome == TranslateOutcome::SameLanguage {
        eprintln!(
            "hgem: this is the original. It is in {} already, so no copy was saved. If that is \
             wrong, use --again.",
            language.name()
        );
    }
    Ok(0)
}
