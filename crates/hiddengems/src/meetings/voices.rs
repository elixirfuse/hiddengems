//! Names for voices. A nickname belongs to a voice, not to a meeting: naming it once names it
//! in every meeting it was heard in.

use hiddengems_audio::Result;
use hiddengems_audio::speakers::{YOU, YOU_ID, new_voice_id, sample_path};
use hiddengems_core::store::{Forgotten, SpeakerProfile, Store};

use super::{leave_index, samples_dir};
use crate::Config;

/// From here on two voices may be one person; [`suggestion`] asks. Well above that they are
/// taken for the same without asking.
const MAYBE: f32 = 0.5;

/// A voice that was heard in a meeting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Voice {
    pub id: String,
    pub name: String,
    /// Someone chose the name. Otherwise it is a nickname.
    pub named: bool,
    /// Its fingerprint is stored, so the next meeting recognizes it.
    pub remembered: bool,
    /// The ids of its meetings.
    pub meetings: Vec<String>,
}

/// Every voice, those with a name first.
pub fn voices(store: &Store) -> Result<Vec<Voice>> {
    let mut voices = Vec::new();
    for profile in store.speaker_profiles()? {
        voices.push(Voice {
            meetings: store.events_of_speaker(&profile.id)?,
            remembered: profile.centroid.is_some(),
            id: profile.id,
            name: profile.name,
            named: profile.named,
        });
    }
    voices.sort_by(|a, b| (!a.named, &a.name, &a.id).cmp(&(!b.named, &b.name, &b.id)));
    Ok(voices)
}

/// Gives a voice another name in all its meetings, which leave the index. Returns them, or
/// `None` if there is no such voice.
pub fn rename_voice(
    store: &Store,
    config: &Config,
    id: &str,
    name: &str,
) -> Result<Option<Vec<String>>> {
    let name = checked(name)?;
    if !store.rename_speaker(id, name)? {
        return Ok(None);
    }
    // The old name leaves the index first: tidying can fail, and the same name given again
    // changes nothing.
    let meetings = changed(store, store.events_of_speaker(id)?)?;
    tidy_samples(store, config)?;
    Ok(Some(meetings))
}

/// `from` and `into` are one person, called as `into` is, or as `from` if only that has a
/// name. Returns the meetings of both, or `None` if one does not exist.
pub fn merge_voices(
    store: &Store,
    config: &Config,
    from: &str,
    into: &str,
) -> Result<Option<Vec<String>>> {
    if !store.merge_speakers(from, into)? {
        return Ok(None);
    }
    // First, as in `rename_voice`.
    let meetings = changed(store, store.events_of_speaker(into)?)?;
    tidy_samples(store, config)?;
    Ok(Some(meetings))
}

/// Says who a speaker of one meeting is. The voice gets the name in all its meetings. If
/// another voice has that name already, a nickname becomes that person everywhere, while a
/// named voice was only taken for the wrong person in this meeting. "You" is the user.
///
/// Returns the meetings that changed, or `None` if the meeting has no such speaker.
pub fn name_speaker(
    store: &Store,
    config: &Config,
    event_id: &str,
    speaker: &str,
    name: &str,
) -> Result<Option<Vec<String>>> {
    let name = checked(name)?;
    let speakers = store.speakers_of(event_id)?;
    let Some(speaker) = speakers.into_iter().find(|s| s.speaker == speaker) else {
        return Ok(None);
    };
    let is_you = name.eq_ignore_ascii_case(YOU);
    let profiles = store.speaker_profiles()?;
    let known = profiles.iter().find(|profile| {
        if is_you {
            profile.id == YOU_ID
        } else {
            profile.named && profile.name.to_lowercase() == name.to_lowercase()
        }
    });
    let current = profiles
        .iter()
        .find(|profile| Some(&profile.id) == speaker.profile_id.as_ref());
    match (current, known) {
        (Some(current), Some(known)) if current.id == known.id && known.name == name => {
            Ok(Some(Vec::new()))
        }
        (Some(current), Some(known)) if current.id != known.id && !current.named => {
            merge_voices(store, config, &current.id, &known.id)
        }
        // Also another spelling of the same name.
        (Some(current), known) if !is_you && known.is_none_or(|known| known.id == current.id) => {
            rename_voice(store, config, &current.id, name)
        }
        (_, known) => {
            let profile = known.cloned().unwrap_or_else(|| SpeakerProfile {
                id: if is_you {
                    YOU_ID.to_owned()
                } else {
                    new_voice_id()
                },
                name: if is_you { YOU } else { name }.to_owned(),
                named: true,
                consent: false,
                embedding_model_id: "none/none@256".to_owned(),
                centroid: None,
            });
            store.assign_speaker(event_id, &speaker.speaker, &profile)?;
            match current.filter(|current| !current.named) {
                // The first time the user says which voice is theirs: its fingerprint too.
                Some(current) => merge_voices(store, config, &current.id, &profile.id),
                _ => changed(store, vec![event_id.to_owned()]).map(Some),
            }
        }
    }
}

/// In this meeting, the speaker is someone else than was recognized. They get a label again,
/// and the voice keeps its other meetings. Returns whether the meeting has such a speaker.
pub fn split_speaker(store: &Store, event_id: &str, speaker: &str) -> Result<bool> {
    let split = store.unassign_speaker(event_id, speaker)?;
    if split {
        leave_index(store, event_id)?;
    }
    Ok(split)
}

/// Erases the fingerprint of a voice. Its name stays in the meetings it was heard in.
pub fn forget_voice(store: &Store, config: &Config, id: &str) -> Result<Forgotten> {
    let forgotten = store.forget_speaker(id)?;
    tidy_samples(store, config)?;
    Ok(forgotten)
}

/// Erases every fingerprint. Returns how many there were, and whether a copy is left in the
/// log of the database for now, as [`Forgotten::ErasedLater`] says.
pub fn forget_all(store: &Store, config: &Config) -> Result<(usize, bool)> {
    let (mut count, mut later) = (0, false);
    for voice in voices(store)?.iter().filter(|voice| voice.remembered) {
        // The last one empties the log of the others too.
        later = store.forget_speaker(&voice.id)? == Forgotten::ErasedLater;
        count += 1;
    }
    tidy_samples(store, config)?;
    Ok((count, later))
}

/// A named voice that sounds like another one, but not enough to be sure.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub id: String,
    pub name: String,
}

/// Who an unnamed voice could be.
pub fn suggestion(store: &Store, id: &str) -> Result<Option<Suggestion>> {
    let profiles = store.speaker_profiles()?;
    let Some(voice) = profiles.iter().find(|profile| profile.id == id) else {
        return Ok(None);
    };
    let Some(print) = voice.centroid.as_ref().filter(|_| !voice.named) else {
        return Ok(None);
    };
    let here = store.events_of_speaker(id)?;
    let mut best: Option<(f32, &SpeakerProfile)> = None;
    for other in profiles.iter().filter(|other| other.named) {
        let same_model = other.embedding_model_id == voice.embedding_model_id;
        let Some(known) = other.centroid.as_ref().filter(|_| same_model) else {
            continue;
        };
        let alike: f32 = print.iter().zip(known).map(|(a, b)| a * b).sum();
        if alike < MAYBE || best.is_some_and(|(best, _)| best >= alike) {
            continue;
        }
        // Two voices in one meeting are two people.
        let theirs = store.events_of_speaker(&other.id)?;
        if !theirs.iter().any(|event| here.contains(event)) {
            best = Some((alike, other));
        }
    }
    Ok(best.map(|(_, other)| Suggestion {
        id: other.id.clone(),
        name: other.name.clone(),
    }))
}

fn checked(name: &str) -> Result<&str> {
    let name = name.trim();
    // It is written in front of every line, so it has to fit into one.
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(hiddengems_audio::Error::config(
            "name",
            "a name has 1 to 80 characters in one line",
        ));
    }
    Ok(name)
}

fn changed(store: &Store, meetings: Vec<String>) -> Result<Vec<String>> {
    for event_id in &meetings {
        leave_index(store, event_id)?;
    }
    Ok(meetings)
}

/// Deletes the recorded seconds of voices that have a name, or that are forgotten. One that
/// cannot be deleted does not keep the others.
pub(super) fn tidy_samples(store: &Store, config: &Config) -> Result<()> {
    let dir = samples_dir(config);
    let entries = match std::fs::read_dir(&dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    let needed: Vec<_> = store
        .speaker_profiles()?
        .into_iter()
        .filter(|profile| !profile.named && profile.consent)
        .map(|profile| sample_path(&dir, &profile.id))
        .collect();
    let mut result = Ok(());
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "wav") || needed.contains(&path) {
            continue;
        }
        match std::fs::remove_file(path) {
            // Someone else tidies at the same time.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            deleted => result = result.and(deleted),
        }
    }
    Ok(result?)
}
