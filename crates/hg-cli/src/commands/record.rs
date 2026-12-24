//! `hgem record` (AUD-10): records a meeting, writes it down and works out who spoke. The live
//! lines go to stderr, the finished transcript to stdout.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::Context;

use hiddengems::Engine;
use hiddengems::meetings::{self, Names, NoteStyle, Sources, Trouble};
use hiddengems_audio::capture::mic;
use hiddengems_core::config::Config;

use crate::plain::Plain;

#[derive(clap::Args, Debug)]
pub struct RecordOptions {
    /// What to call the meeting
    #[arg(long, value_name = "NAME", default_value = "Meeting")]
    name: String,
    /// Use the microphone whose name contains this (default: audio.device, then the system's)
    #[arg(long, value_name = "DEVICE")]
    mic: Option<String>,
    /// Fail if what the computer plays cannot be recorded. Without this, only a warning
    #[arg(long, conflicts_with = "no_loopback")]
    loopback: bool,
    /// Record the microphone only
    #[arg(long)]
    no_loopback: bool,
    /// A text file in which you write notes meanwhile. After the recording they are saved with the
    /// meeting and completed from what was said. The file itself does not change
    #[arg(long, value_name = "FILE")]
    notes: Option<std::path::PathBuf>,
    /// List the microphones and exit
    #[arg(long)]
    list_devices: bool,
}

/// Runs `hgem record`; returns the process exit code.
pub fn run(
    config: &Config,
    options: RecordOptions,
    offline: bool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    if options.list_devices {
        for device in mic::list_input_devices()? {
            let note = if device.is_default { "  (default)" } else { "" };
            writeln!(out, "{}{note}", device.name)?;
        }
        return Ok(crate::EXIT_OK);
    }
    if let Some(file) = &options.notes {
        // A typing error should not come out after an hour of talk.
        super::meetings::read(file)?;
    }
    let mut config = config.clone();
    if let Some(device) = &options.mic {
        config.audio.device.clone_from(device);
    }
    let engine = super::open_engine(&config, offline)?;
    let code = super::block_on(record(&engine, options, out));
    // The notes may have been given up while the model wrote.
    super::block_on(super::stream::free_model(engine));
    code
}

async fn record(
    engine: &Engine,
    options: RecordOptions,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    let mut notes = Plain(std::io::stderr());
    let notes: &mut dyn std::io::Write = &mut notes;
    let system = !options.no_loopback;
    let open = move |config: &Config| {
        let sources = Sources::open(config, system)?;
        if options.loopback {
            return require_system(sources);
        }
        Ok(sources)
    };
    let (recorder, no_system) = engine.record(&options.name, open).await.context(
        "starting to record (`hgem models download` gets silero-vad, parakeet, speakers)",
    )?;
    if let Some(reason) = no_system {
        writeln!(notes, "warning: only the microphone is recorded: {reason}")?;
    }
    let (event_id, control) = (recorder.event_id().to_owned(), recorder.control());
    let progress = recorder.progress();
    let mut told = None;
    writeln!(notes, "recording {event_id}; press Ctrl-C to stop")?;
    let mut session = tokio::spawn(recorder.run());
    let mut shown = HashSet::new();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let mut stopping = false;
    let summary = loop {
        tokio::select! {
            ended = &mut session => break ended.context("recording")??,
            pressed = tokio::signal::ctrl_c() => {
                pressed.context("waiting for Ctrl-C")?;
                if stopping {
                    // The speech is on disk, and the next recording picks it up.
                    writeln!(notes, "stopped; the last words are written down next time")?;
                    return Ok(crate::EXIT_ERROR);
                }
                stopping = true;
                control.stop();
                writeln!(notes, "stopping")?;
            }
            _ = tick.tick() => {
                show_new_lines(engine, &event_id, &mut shown, notes)?;
                if let Some(news) = news(&mut told, progress.trouble()) {
                    writeln!(notes, "{news}")?;
                }
            }
        }
    };
    show_new_lines(engine, &event_id, &mut shown, notes)?;
    for error in &summary.errors {
        writeln!(notes, "warning: {error}")?;
    }

    // First, because the rest can take minutes and be stopped.
    let mut noted = Ok(false);
    if let Some(file) = &options.notes {
        noted = save_notes(engine, &event_id, file);
        if let Err(error) = &noted {
            writeln!(notes, "warning: the notes were not saved: {error:#}")?;
        }
    }
    if summary.segments_waiting > 0 {
        writeln!(
            notes,
            "writing down what is missing; Ctrl-C leaves it for next time"
        )?;
    }
    if meetings::finds_speakers(engine.config()) {
        writeln!(notes, "working out who spoke")?;
    }
    // Ctrl-C no longer ends a program that has listened for it once.
    let finished = tokio::select! {
        finished = engine.finish_meetings(&event_id) => finished?,
        pressed = tokio::signal::ctrl_c() => {
            pressed.context("waiting for Ctrl-C")?;
            writeln!(notes, "stopped; the next recording finishes this one")?;
            return Ok(crate::EXIT_ERROR);
        }
    };
    for problem in &finished.problems {
        writeln!(notes, "warning: {problem}")?;
    }
    let text = meetings::transcript(engine.store(), &event_id)?;
    if text.is_empty() {
        writeln!(notes, "nobody said anything that could be written down")?;
        return Ok(crate::EXIT_OK);
    }
    writeln!(out, "{text}")?;
    if finished.speakers.contains(&event_id) {
        writeln!(
            notes,
            "name the speakers with: hgem speakers rename --meeting {event_id} \"Speaker 1\" NAME"
        )?;
    }
    let mut failed = !finished.problems.is_empty() || !finished.indexed.contains(&event_id);
    failed |= noted.is_err();
    if noted.is_ok_and(|noted| noted) {
        writeln!(
            notes,
            "completing the notes; Ctrl-C leaves them as they are"
        )?;
        writeln!(out)?;
        let enhanced = tokio::select! {
            enhanced = super::meetings::enhanced(engine, &event_id, NoteStyle::default(), out) => enhanced,
            pressed = tokio::signal::ctrl_c() => {
                pressed.context("waiting for Ctrl-C")?;
                Err(anyhow::anyhow!("stopped"))
            }
        };
        if let Err(error) = enhanced {
            failed = true;
            writeln!(
                notes,
                "warning: the notes are saved, but not completed: {error:#}\n\
                 try again with: hgem meetings notes {event_id} --enhance"
            )?;
        }
    }
    Ok(if failed {
        crate::EXIT_ERROR
    } else {
        crate::EXIT_OK
    })
}

/// False when the file is empty.
fn save_notes(engine: &Engine, event_id: &str, file: &std::path::Path) -> anyhow::Result<bool> {
    let text = super::meetings::read(file)?;
    meetings::save_notes(engine.store(), event_id, &text)?;
    Ok(!text.trim().is_empty())
}

/// Fails without the sound of the computer. For before the recording starts: from then on the
/// meeting is in the library.
fn require_system(sources: Sources) -> hiddengems_audio::Result<Sources> {
    match sources.no_system {
        Some(reason) => Err(hiddengems_audio::Error::config("--loopback", reason)),
        None => Ok(sources),
    }
}

/// What to say about `now`, once each time it changes. The next failure of the same kind is
/// no news: with a server that is gone, every sentence is one.
fn news(told: &mut Option<Trouble>, now: Option<Trouble>) -> Option<String> {
    use Trouble::{Failing, Late};
    let same = match (&*told, &now) {
        (None, None) | (Some(Late), Some(Late)) => true,
        (
            Some(Failing {
                audio_kept: was, ..
            }),
            Some(Failing { audio_kept, .. }),
        ) => was == audio_kept,
        _ => false,
    };
    if same {
        return None;
    }
    let text = match &now {
        None => "speech is being written down again".to_owned(),
        Some(Late) => "warning: the text is running late; the recording goes on".to_owned(),
        Some(Failing {
            error,
            audio_kept: true,
        }) => format!("warning: not written down, but the audio is kept: {error}"),
        Some(Failing { error, .. }) => {
            format!("warning: what is said now is lost, text and audio: {error}")
        }
    };
    *told = now;
    Some(text)
}

/// A session is short enough to be read again each time, and a line can come late: the two
/// channels are transcribed in turn.
fn show_new_lines(
    engine: &Engine,
    event_id: &str,
    shown: &mut HashSet<Option<i64>>,
    notes: &mut dyn std::io::Write,
) -> anyhow::Result<()> {
    let names = Names::default();
    for line in engine.store().segments_of(event_id)? {
        if !shown.insert(line.id) || line.text.trim().is_empty() {
            continue;
        }
        let seconds = line.start_ms / 1000;
        let name = names.of(&line).unwrap_or_default();
        let (minutes, seconds) = (seconds / 60, seconds % 60);
        writeln!(notes, "{minutes}:{seconds:02} {name}: {}", line.text.trim())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn loopback_is_refused_before_a_meeting_exists() {
        let sources = |no_system: Option<&str>| Sources {
            microphone: None,
            system: None,
            no_system: no_system.map(str::to_owned),
        };
        assert!(require_system(sources(None)).is_ok());
        let error = require_system(sources(Some("not permitted")))
            .err()
            .unwrap();
        assert!(error.to_string().contains("not permitted"), "{error}");
    }

    #[test]
    fn trouble_is_told_once_and_so_is_its_end() {
        let failing = |message: &str, audio_kept| {
            let error = Arc::new(hiddengems_audio::Error::config("server", message));
            Some(Trouble::Failing { error, audio_kept })
        };
        let mut told = None;
        assert_eq!(news(&mut told, None), None);
        assert!(
            news(&mut told, Some(Trouble::Late))
                .unwrap()
                .contains("late")
        );
        assert_eq!(news(&mut told, Some(Trouble::Late)), None);
        let first = news(&mut told, failing("gone", true)).unwrap();
        assert!(
            first.contains("audio is kept") && first.contains("gone"),
            "{first}"
        );
        assert_eq!(news(&mut told, failing("still gone", true)), None);
        assert!(
            news(&mut told, failing("disk full", false))
                .unwrap()
                .contains("lost")
        );
        assert!(news(&mut told, None).unwrap().contains("again"));
        assert_eq!(news(&mut told, None), None);
    }
}
