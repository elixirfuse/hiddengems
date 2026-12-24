//! `hgem transcribe`: sound files as meetings.

use std::path::PathBuf;

use anyhow::Context;

use hiddengems::meetings;
use hiddengems_core::config::Config;

use crate::plain::Plain;

/// Runs `hgem transcribe <WAV>...`; returns the process exit code. The transcripts go to stdout,
/// everything else to stderr.
pub fn run(
    config: &Config,
    files: &[PathBuf],
    name: Option<&str>,
    offline: bool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    if name.is_some() && files.len() > 1 {
        anyhow::bail!("`--name` is for a single file");
    }
    let engine = super::open_engine(config, offline)?;
    let mut notes = Plain(std::io::stderr());
    let notes: &mut dyn std::io::Write = &mut notes;
    let mut added: Vec<String> = Vec::new();
    for file in files {
        writeln!(notes, "looking for speech in {}", file.display())?;
        let recording = super::block_on(engine.add_recording(file, name)).with_context(|| {
            let help = "`hgem models download` gets silero-vad, parakeet, speakers";
            format!("transcribing {} ({help})", file.display())
        })?;
        if !recording.is_new {
            writeln!(notes, "this is {} already", recording.event_id)?;
        }
        if !added.contains(&recording.event_id) {
            added.push(recording.event_id);
        }
    }
    writeln!(
        notes,
        "writing it down; if you stop this, the next `hgem transcribe` or `hgem record` goes on"
    )?;
    let last = added.last().context("no files")?;
    let finished = super::block_on(engine.finish_meetings(last))?;
    for problem in &finished.problems {
        writeln!(notes, "warning: {problem}")?;
    }
    for id in &added {
        let text = meetings::transcript(engine.store(), id)?;
        if text.is_empty() {
            writeln!(notes, "{id}: there is no speech with text in it")?;
            continue;
        }
        writeln!(notes, "{id}:")?;
        writeln!(out, "{text}")?;
    }
    Ok(match finished.problems.is_empty() {
        true => crate::EXIT_OK,
        false => crate::EXIT_ERROR,
    })
}
