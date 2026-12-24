//! `hgem setup`: downloads what search and answers still need, after asking, and prepares search on
//! the Neural Engine of a Mac.

use std::io::IsTerminal;

use anyhow::Context;

use hiddengems::{Config, EngineOptions, setup};
use hiddengems_core::models::HfClient;

use crate::commands::models::fetch;
use crate::commands::query::human_bytes;
use crate::commands::{block_on, confirmed, engine_options};

pub fn run(config: &Config, yes: bool, out: &mut dyn std::io::Write) -> anyhow::Result<i32> {
    let options = engine_options();
    let missing = setup::missing(config, &options);
    if missing.is_empty() {
        writeln!(out, "Every model that your settings use is here.")?;
        prepare(config, &options, out)?;
        return Ok(0);
    }
    if config.offline {
        anyhow::bail!("`hgem setup` downloads models; turn offline mode off to run it");
    }
    let mut total = 0;
    writeln!(out, "To download into {}:", config.models_dir().display())?;
    for file in missing.iter().flat_map(|entry| &entry.files) {
        total += file.size;
        let (size, name) = (human_bytes(file.size), file.path);
        writeln!(
            out,
            "  {size:>9}  https://huggingface.co/{}: {name}",
            file.repo
        )?;
    }
    let total = human_bytes(total);
    if !yes {
        if !std::io::stdin().is_terminal() {
            anyhow::bail!("nothing was downloaded, because nobody can be asked here; add --yes");
        }
        if !confirmed(&format!("Download {total}?"), out)? {
            writeln!(out, "Nothing was downloaded.")?;
            return Ok(0);
        }
    }
    let client = HfClient::new().context("building the download client")?;
    for entry in &missing {
        fetch(&config.models_dir(), entry, &client, out)
            .context("run `hgem setup` again to continue where it stopped")?;
    }
    prepare(config, &options, out)?;
    writeln!(out, "Ready. Add files with `hgem ingest <folder>`.")?;
    Ok(0)
}

/// Not a failure of the setup if it does not work: search then stays on the processor.
fn prepare(
    config: &Config,
    options: &EngineOptions,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<()> {
    if setup::core_ml_prepared(config, options) != Some(false) {
        return Ok(());
    }
    writeln!(
        out,
        "Preparing search for the Neural Engine. That takes about half a minute, once."
    )?;
    match block_on(setup::prepare_core_ml(config, options)) {
        Ok(()) => writeln!(out, "Search runs on the Neural Engine now.")?,
        Err(error) => writeln!(out, "Search stays on the processor: {error}")?,
    }
    Ok(())
}
