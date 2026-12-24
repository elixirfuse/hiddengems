//! `hgem remove` (RV-21): takes documents out of the index. Never touches a file.

use std::path::Path;

use anyhow::Context;

use hiddengems_core::config::Config;

/// Runs `hgem remove <id|path>...`; returns the process exit code. An id wins over a file of
/// the same name: it is what every other command prints.
pub fn run(
    config: &Config,
    targets: &[String],
    offline: bool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    let engine = super::open_engine(config, offline)?;
    let mut code = 0;
    for target in targets {
        let removed = super::block_on(async {
            if engine.remove(target).await? {
                return Ok(Some(target.clone()));
            }
            let Some(id) = engine.document_at(Path::new(target)).await? else {
                return Ok(None);
            };
            Ok::<_, hiddengems::Error>(engine.remove(&id).await?.then_some(id))
        })
        .with_context(|| format!("removing {target}"))?;
        match removed {
            Some(id) => writeln!(out, "removed {id}"),
            None => {
                code = 1;
                writeln!(out, "not in the index: {target}")
            }
        }
        .context("writing the result")?;
    }
    Ok(code)
}
