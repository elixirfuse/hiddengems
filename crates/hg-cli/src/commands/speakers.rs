//! `hgem speakers` (AUD-10): the voices of recorded meetings and what they are called.

use anyhow::{Context, bail};

use hiddengems::Engine;
use hiddengems::meetings::{self, Voice};
use hiddengems_core::config::Config;
use hiddengems_core::store::{Forgotten, Store};

/// The `hgem speakers` subcommands.
#[derive(clap::Subcommand, Debug)]
pub enum SpeakersCommand {
    /// The voices that were heard, or who spoke in one meeting
    List {
        /// The id of a meeting, as `hgem record` prints it
        #[arg(long, value_name = "ID")]
        meeting: Option<String>,
    },
    /// Give a voice a name, in every meeting it was heard in
    Rename {
        /// The voice: its name, or its id or the beginning of it. With --meeting, the speaker
        /// as the transcript names them
        who: String,
        /// The name. `You` is the user of this computer
        name: String,
        /// Look for the speaker in this meeting
        #[arg(long, value_name = "ID")]
        meeting: Option<String>,
    },
    /// Two voices are one person: the first becomes the second
    Merge {
        /// The voice that goes
        from: String,
        /// The voice that stays
        into: String,
    },
    /// Erase stored fingerprints, so that later meetings do not recognize the voice. The names
    /// in transcripts stay
    Forget {
        /// The voices
        #[arg(required_unless_present = "all")]
        who: Vec<String>,
        /// Every voice
        #[arg(long, conflicts_with = "who")]
        all: bool,
    },
}

/// Runs `hgem speakers`; returns the process exit code.
pub fn run(
    config: &Config,
    command: SpeakersCommand,
    offline: bool,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<i32> {
    let engine = super::open_engine(config, offline)?;
    let (store, config) = (engine.store(), engine.config());
    match command {
        SpeakersCommand::List { meeting: None } => list(store, out)?,
        SpeakersCommand::List {
            meeting: Some(meeting),
        } => list_meeting(store, &meeting, out)?,
        SpeakersCommand::Rename {
            who,
            name,
            meeting: None,
        } => {
            let voice = find(store, &who)?;
            let taken = |other: &Voice| other.named && other.id != voice.id && other.name == name;
            if meetings::voices(store)?.iter().any(taken) {
                bail!("there is a voice called {name} already; `hgem speakers merge` joins them");
            }
            let changed = meetings::rename_voice(store, config, &voice.id, &name)?;
            index(&engine, changed.unwrap_or_default(), out)?;
        }
        SpeakersCommand::Rename {
            who,
            name,
            meeting: Some(meeting),
        } => {
            let label = label(store, &meeting, &who)?;
            let changed = meetings::name_speaker(store, config, &meeting, &label, &name)?;
            index(&engine, changed.unwrap_or_default(), out)?;
        }
        SpeakersCommand::Merge { from, into } => {
            let (from, into) = (find(store, &from)?, find(store, &into)?);
            if from.id == into.id {
                bail!("this is one voice already");
            }
            let changed = meetings::merge_voices(store, config, &from.id, &into.id)?;
            index(&engine, changed.unwrap_or_default(), out)?;
        }
        SpeakersCommand::Forget { who, all } => {
            let later = if all {
                let (count, later) = meetings::forget_all(store, config)?;
                writeln!(out, "forgot {count} voices")?;
                later
            } else {
                // All of them first, so that a typing error in the last changes nothing.
                let voices: Vec<Voice> = who
                    .iter()
                    .map(|who| find(store, who))
                    .collect::<Result<_, _>>()?;
                let mut later = false;
                for voice in voices {
                    let forgotten = meetings::forget_voice(store, config, &voice.id)?;
                    later = forgotten == Forgotten::ErasedLater;
                    writeln!(out, "forgot the voice of {}", voice.name)?;
                }
                later
            };
            if later {
                writeln!(
                    out,
                    "another program has the index open; the last copy is erased when all are closed"
                )?;
                return Ok(crate::EXIT_ERROR);
            }
        }
    }
    Ok(crate::EXIT_OK)
}

fn list(store: &Store, out: &mut dyn std::io::Write) -> anyhow::Result<()> {
    let voices = meetings::voices(store)?;
    if voices.is_empty() {
        writeln!(
            out,
            "no voices (`audio.speakers` is \"remember\" to recognize them)"
        )?;
    }
    for voice in voices {
        let id = &voice.id[..voice.id.len().min(8)];
        let count = voice.meetings.len();
        let plural = if count == 1 { "" } else { "s" };
        write!(out, "{id:<8}  {}  ({count} meeting{plural}", voice.name)?;
        if !voice.named {
            write!(out, ", nickname")?;
        }
        if voice.remembered {
            write!(out, ", remembered")?;
        }
        writeln!(out, ")")?;
        if let Some(other) = meetings::suggestion(store, &voice.id)? {
            writeln!(out, "          may be {}", other.name)?;
        }
    }
    Ok(())
}

fn list_meeting(store: &Store, meeting: &str, out: &mut dyn std::io::Write) -> anyhow::Result<()> {
    if store.event(meeting)?.is_none() {
        bail!("no meeting {meeting}");
    }
    let names = store.speaker_names(meeting)?;
    let speakers = store.speakers_of(meeting)?;
    if speakers.is_empty() {
        writeln!(out, "nobody worked out who spoke in {meeting}")?;
    }
    for speaker in speakers {
        let seconds = speaker.talk_ms / 1000;
        let name = names.get(&speaker.speaker).unwrap_or(&speaker.speaker);
        writeln!(out, "{name}  ({}:{:02})", seconds / 60, seconds % 60)?;
    }
    Ok(())
}

/// The one voice with this name, id or beginning of an id.
fn find(store: &Store, who: &str) -> anyhow::Result<Voice> {
    let voices = meetings::voices(store)?;
    let same_name = |voice: &&Voice| voice.name.to_lowercase() == who.to_lowercase();
    let mut found: Vec<&Voice> = voices.iter().filter(same_name).collect();
    if found.is_empty() && !who.is_empty() {
        found = voices.iter().filter(|v| v.id.starts_with(who)).collect();
    }
    match found[..] {
        [voice] => Ok(voice.clone()),
        [] => bail!("no voice {who}; see `hgem speakers list`"),
        _ => bail!("{who} could be several voices; use an id from `hgem speakers list`"),
    }
}

/// The label in a meeting of a speaker, given that or the name that is shown.
fn label(store: &Store, meeting: &str, who: &str) -> anyhow::Result<String> {
    let names = store.speaker_names(meeting)?;
    let speakers = store.speakers_of(meeting)?;
    let shown = |label: &str| {
        names
            .get(label)
            .map_or(label, String::as_str)
            .to_lowercase()
    };
    speakers
        .iter()
        .find(|speaker| shown(&speaker.speaker) == who.to_lowercase())
        .map(|speaker| speaker.speaker.clone())
        .with_context(|| {
            format!("no speaker {who} in {meeting}; see `hgem speakers list --meeting {meeting}`")
        })
}

/// The transcripts have another name in them now.
fn index(
    engine: &Engine,
    changed: Vec<String>,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<()> {
    for meeting in changed {
        super::block_on(engine.index_meeting(&meeting))
            .with_context(|| format!("the name is saved, but {meeting} could not be indexed"))?;
        writeln!(out, "updated {meeting}")?;
    }
    Ok(())
}
