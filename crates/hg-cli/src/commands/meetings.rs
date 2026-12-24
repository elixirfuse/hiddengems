//! `hgem meetings`: what was recorded, and the notes beside it.

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use hiddengems::Engine;
use hiddengems::meetings::{self, NoteStyle};
use hiddengems_core::config::Config;
use hiddengems_core::contract::OnDelta;
use hiddengems_core::store::{AnswerRow, EventRow, Store};

/// The `hgem meetings` subcommands.
#[derive(clap::Subcommand, Debug)]
pub enum MeetingsCommand {
    /// Recorded meetings, the most recent first
    List {
        /// Only those of this time, such as `yesterday`, `last week` or `since 2026-12-01`
        #[arg(value_name = "WHEN", default_value = "all")]
        when: String,
    },
    /// Print the notes, the answers and the transcript of a meeting
    Show {
        /// Its id, `last`, or a time in which there was only one
        meeting: String,
    },
    /// Give a meeting another name, also in the index
    Rename {
        /// Its id, `last`, or a time in which there was only one
        meeting: String,
        name: String,
    },
    /// Delete a meeting with everything that belongs to it
    Delete {
        /// Its id, `last`, or a time in which there was only one
        meeting: String,
        /// Do not ask
        #[arg(long, short)]
        yes: bool,
    },
    /// Print the notes of a meeting, save new ones, or have the answer model complete them
    Notes {
        /// Its id, `last`, or a time in which there was only one
        meeting: String,
        /// Save the text of this file as the notes; `-` reads standard input
        #[arg(value_name = "FILE")]
        file: Option<PathBuf>,
        /// Complete the notes from the transcript
        #[arg(long)]
        enhance: bool,
        /// How to write them: short, normal or detailed
        #[arg(long, default_value = "normal", requires = "enhance")]
        style: NoteStyle,
    },
}

/// Runs `hgem meetings`; returns the process exit code.
pub fn run(
    config: &Config,
    command: MeetingsCommand,
    offline: bool,
    out: &mut dyn Write,
) -> anyhow::Result<i32> {
    let engine = super::open_engine(config, offline)?;
    let store = engine.store();
    match command {
        MeetingsCommand::List { when } => list(store, &when, out)?,
        MeetingsCommand::Show { meeting } => show(store, &one(store, &meeting)?, out)?,
        MeetingsCommand::Rename { meeting, name } => {
            let (event, name) = (one(store, &meeting)?, name.trim());
            if name.is_empty() {
                bail!("the name is empty");
            }
            store.rename_event(&event.event_id, name)?;
            writeln!(out, "renamed {} to {name}", event.event_id)?;
        }
        MeetingsCommand::Delete { meeting, yes } => {
            let event = one(store, &meeting)?;
            writeln!(out, "{}", line(store, &event)?)?;
            if !yes {
                if !std::io::stdin().is_terminal() {
                    bail!("nothing was deleted, because nobody can be asked here; add --yes");
                }
                let question = "Delete its transcript, notes and answers for good?";
                if !super::confirmed(question, out)? {
                    writeln!(out, "Nothing was deleted.")?;
                    return Ok(crate::EXIT_OK);
                }
            }
            meetings::delete_meeting(store, engine.config(), &event.event_id)?;
            writeln!(out, "deleted {}", event.event_id)?;
        }
        MeetingsCommand::Notes {
            meeting,
            file,
            enhance,
            style,
        } => {
            let id = one(store, &meeting)?.event_id;
            if let Some(file) = &file {
                meetings::save_notes(store, &id, &read(file)?)?;
            }
            if enhance {
                let done = super::block_on(enhanced(&engine, &id, style, out));
                if done.is_err() {
                    super::block_on(super::stream::free_model(engine));
                }
                done?;
            } else if file.is_none() {
                match meetings::notes(store, &id)? {
                    Some(notes) => writeln!(out, "{}", notes.text.trim_end())?,
                    None => bail!("{id} has no notes"),
                }
            }
        }
    }
    Ok(crate::EXIT_OK)
}

/// The text of a file, or of standard input.
pub(super) fn read(file: &Path) -> anyhow::Result<String> {
    let mut text = String::new();
    let read = match file.as_os_str() == "-" {
        true => std::io::stdin().read_to_string(&mut text),
        false => std::fs::File::open(file).and_then(|mut file| file.read_to_string(&mut text)),
    };
    read.with_context(|| format!("reading the notes in {}", file.display()))?;
    Ok(text)
}

/// Has the notes completed, and writes them to `out` meanwhile.
pub(super) async fn enhanced(
    engine: &Engine,
    event_id: &str,
    style: NoteStyle,
    out: &mut dyn Write,
) -> anyhow::Result<()> {
    let work =
        async |on_delta: &mut OnDelta<'_>| engine.enhance_notes(event_id, style, on_delta).await;
    let notes = super::stream::stream(out, work).await;
    if notes.context("completing the notes")?.is_none() {
        bail!("{event_id} has no notes; add them with `hgem meetings notes {event_id} FILE`");
    }
    Ok(writeln!(out)?)
}

/// The meetings that `which` means, at least one.
pub(super) fn some(store: &Store, which: &str) -> anyhow::Result<Vec<EventRow>> {
    let Some(events) = meetings::find(store, which)? else {
        bail!("no meeting {which}; `hgem meetings list` prints the ids");
    };
    if events.is_empty() {
        bail!("nothing was recorded: {which}");
    }
    Ok(events)
}

/// The one meeting that `which` means.
fn one(store: &Store, which: &str) -> anyhow::Result<EventRow> {
    let mut events = some(store, which)?;
    if events.len() > 1 {
        let lines: Vec<String> = events
            .iter()
            .map(|event| line(store, event))
            .collect::<Result<_, _>>()?;
        bail!("{which} is more than one meeting:\n{}", lines.join("\n"));
    }
    Ok(events.remove(0))
}

fn list(store: &Store, when: &str, out: &mut dyn Write) -> anyhow::Result<()> {
    let Some(events) = meetings::find(store, when)? else {
        bail!("not a time: {when}; use for example yesterday, last week or 2026-12-01");
    };
    if events.is_empty() {
        writeln!(out, "no meetings")?;
    }
    for event in events {
        writeln!(out, "{}", line(store, &event)?)?;
    }
    Ok(())
}

/// Id, begin, length and name.
fn line(store: &Store, event: &EventRow) -> hiddengems::Result<String> {
    let began = store.local_minute(event.started_at)?;
    // Without an end it runs now, or was cut short.
    let length = event.ended_at.map_or("?".into(), |ended| {
        let minutes = (ended - event.started_at).max(0) as f64 / 60_000.0;
        format!("{} min", minutes.ceil())
    });
    Ok(format!(
        "{:<24}  {began}  {length:>7}  {}",
        event.event_id, event.name
    ))
}

fn show(store: &Store, event: &EventRow, out: &mut dyn Write) -> anyhow::Result<()> {
    let id = &event.event_id;
    writeln!(out, "{}", line(store, event)?)?;
    if let Some(notes) = meetings::notes(store, id)? {
        let enhanced = notes.enhanced.filter(|enhanced| enhanced.current);
        let text = enhanced.map_or(notes.text, |enhanced| enhanced.text);
        writeln!(out, "\n## Notes\n\n{}", text.trim_end())?;
    }
    for answer in latest(store.answers_of(id)?) {
        writeln!(out, "\n## {}\n\n{}", answer.question, answer.answer)?;
    }
    let text = meetings::transcript(store, id)?;
    if !text.is_empty() {
        writeln!(out, "\n## Transcript\n\n{text}")?;
    }
    Ok(())
}

/// The last answer to each question, in the order in which they were given.
fn latest(mut answers: Vec<AnswerRow>) -> Vec<AnswerRow> {
    let mut seen = std::collections::HashSet::new();
    answers.reverse();
    answers.retain(|answer| seen.insert(answer.question.clone()));
    answers.reverse();
    answers
}
