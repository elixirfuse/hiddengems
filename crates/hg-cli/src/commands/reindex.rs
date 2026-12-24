//! `hgem reindex`: moves the index to the configured search model.

use std::io::Write;
use std::ops::ControlFlow;

use anyhow::Context;
use hiddengems_core::config::Config;

pub fn run(config: &Config, offline: bool, out: &mut dyn Write) -> anyhow::Result<i32> {
    let engine = super::open_engine(config, offline)?;
    let mut written = Ok(());
    let done = super::block_on(engine.reindex(|done, total| {
        written = writeln!(out, "{done} of {total} passages");
        match written {
            Ok(()) => ControlFlow::Continue(()),
            Err(_) => ControlFlow::Break(()),
        }
    }))?;
    written.context("writing progress")?;
    if done.passages == 0 {
        writeln!(
            out,
            "nothing to do: the index already uses this search model"
        )?;
    } else {
        writeln!(out, "reindexed {} passages", done.passages)?;
    }
    Ok(crate::EXIT_OK)
}
