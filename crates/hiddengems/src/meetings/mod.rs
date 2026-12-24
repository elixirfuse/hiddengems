//! Recorded meetings (feature `meetings`): who spoke, what those voices are called, and
//! transcripts in the index. The desktop app and `hgem` share this.
//!
//! These functions read files and SQLite and [`work_out_speakers`] runs models, so an async
//! caller has to put them on a blocking thread. [`Engine::index_meeting`] does that itself.

mod find;
#[cfg(feature = "record")]
mod import;
mod insights;
mod notes;
#[cfg(feature = "record")]
mod recording;
mod voices;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use hiddengems_audio::Result;
use hiddengems_audio::capture::Channel;
use hiddengems_audio::session::{discard_audio, meetings_with_audio};
use hiddengems_audio::speakers::onnx::SpeakerModels;
use hiddengems_audio::speakers::{Memory, SAMPLES_DIR, YOU, identify};
use hiddengems_core::error::StoreError;
use hiddengems_core::models::{self, SPEAKERS_MODEL_NAME};
use hiddengems_core::store::{SegmentRow, Store};

pub use find::find;
pub use insights::QUESTIONS;
pub use notes::{EnhancedNotes, NoteStyle, Notes, notes, save_notes};

#[cfg(feature = "record")]
pub use hiddengems_audio::session::{Progress, Trouble};
#[cfg(feature = "record")]
pub use import::AddedRecording;
#[cfg(feature = "record")]
pub use recording::{Finished, Recorder, Sources, session_config};
pub use voices::{
    Suggestion, Voice, forget_all, forget_voice, merge_voices, name_speaker, rename_voice,
    split_speaker, suggestion, voices,
};

use crate::{Config, Engine, IndexStatus, SourceRecord, SourceType, blocking};

/// How often [`Engine::index_meeting`] reads a transcript that changes meanwhile.
const TRIES: usize = 3;

/// Where recorded speech waits for its text and its speakers.
pub fn audio_dir(config: &Config) -> PathBuf {
    config.data_dir.join("audio")
}

/// A few seconds of each voice that has no name yet.
pub fn samples_dir(config: &Config) -> PathBuf {
    config.data_dir.join(SAMPLES_DIR)
}

/// Whether a recording should keep its speech for [`work_out_speakers`]: that is wanted, and
/// the models are there.
pub fn finds_speakers(config: &Config) -> bool {
    config.audio.speakers != "off" && SpeakerModels::installed(&config.models_dir())
}

/// Works out who spoke in every meeting whose speech has its text, and deletes that speech.
/// Returns the meetings that changed. They have left the index, so
/// [`Engine::index_meeting`] is next.
///
/// Asks `go_on` before each meeting; the rest stays for the next time. A meeting that fails
/// does not keep the others waiting, and the first error comes back beside the result.
pub fn work_out_speakers(
    store: &Store,
    config: &Config,
    onnx: Option<&Path>,
    go_on: impl Fn(&str) -> bool,
) -> (Vec<String>, Option<hiddengems_audio::Error>) {
    let (mut changed, mut problem) = (Vec::new(), None);
    let root = audio_dir(config);
    let meetings = match meetings_with_audio(&root) {
        Ok(meetings) if finds_speakers(config) => meetings,
        Ok(_) => return (changed, None),
        Err(error) => return (changed, Some(error)),
    };
    let samples = samples_dir(config);
    let memory = match &*config.audio.speakers {
        "remember" => Memory::Voices { samples: &samples },
        _ => Memory::ThisMeeting,
    };
    let mut loaded = None;
    for event_id in meetings {
        if !go_on(&event_id) {
            continue;
        }
        let mut work = || -> Result<bool> {
            let models = match &mut loaded {
                Some(models) => models,
                None => {
                    let models_dir = config.models_dir();
                    // Before loading, or `hgem models gc` could delete them as leftovers.
                    models::reserve(&models_dir, SPEAKERS_MODEL_NAME, "record")?;
                    loaded.insert(SpeakerModels::open(&models_dir, onnx)?)
                }
            };
            if identify(store, models, &root, &event_id, memory)?.is_none() {
                return Ok(false);
            }
            leave_index(store, &event_id)?;
            Ok(true)
        };
        match work() {
            Ok(true) => changed.push(event_id),
            Ok(false) => {}
            // It was deleted while this ran.
            Err(_) if store.event(&event_id).is_ok_and(|event| event.is_none()) => {}
            Err(error) => {
                tracing::warn!(event_id, "could not work out who spoke: {error}");
                problem.get_or_insert(error);
            }
        }
    }
    // Of voices that were recorded, but not stored after all.
    if let Err(error) = voices::tidy_samples(store, config) {
        problem.get_or_insert(error);
    }
    (changed, problem)
}

/// What to call the speakers of one meeting.
#[derive(Clone, Debug, Default)]
pub struct Names {
    names: HashMap<String, String>,
    worked_out: bool,
}

impl Names {
    pub fn load(store: &Store, event_id: &str) -> hiddengems_core::Result<Self> {
        Ok(Self {
            names: store.speaker_names(event_id)?,
            worked_out: !store.speakers_of(event_id)?.is_empty(),
        })
    }

    /// The name for a line. Until the speakers are worked out, whoever is at the microphone
    /// counts as the user. After that, a line that still has a channel belongs to nobody known.
    pub fn of<'a>(&'a self, line: &'a SegmentRow) -> Option<&'a str> {
        if let Some(name) = self.names.get(&line.speaker) {
            return Some(name);
        }
        let channel = |channel: Channel| line.speaker == channel.label();
        match (self.worked_out, channel(Channel::Microphone)) {
            (false, true) => Some(YOU),
            (true, true) => None,
            (true, false) if channel(Channel::Remote) => None,
            _ => Some(&line.speaker),
        }
    }
}

/// The lines of a meeting as text, with names when more than one person speaks.
pub fn transcript(store: &Store, event_id: &str) -> hiddengems_core::Result<String> {
    let lines = store.segments_of(event_id)?;
    let names = Names::load(store, event_id)?;
    let several = has_several_speakers(&lines);
    let said: Vec<String> = lines
        .iter()
        .filter(|line| !line.text.trim().is_empty())
        .map(|line| match names.of(line).filter(|_| several) {
            Some(name) => format!("{name}: {}", line.text.trim()),
            None => line.text.trim().to_owned(),
        })
        .collect();
    Ok(said.join("\n"))
}

pub fn has_several_speakers(lines: &[SegmentRow]) -> bool {
    lines.iter().any(|line| line.speaker != lines[0].speaker)
}

/// The indexed transcript of a meeting. Other documents can be linked to an event too.
pub fn transcript_document(
    store: &Store,
    event_id: &str,
) -> hiddengems_core::Result<Option<String>> {
    for id in store.documents_of_event(event_id)? {
        let source = store.source(&id)?;
        if source.is_some_and(|source| source.record.source_type == SourceType::Transcript) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// Takes the transcript out of the index, because it says something else now. Without one the
/// meeting counts as not indexed, also if the program ends before it is indexed again.
pub fn leave_index(store: &Store, event_id: &str) -> hiddengems_core::Result<bool> {
    match transcript_document(store, event_id)? {
        Some(document) => store.delete_source(&document),
        None => Ok(false),
    }
}

/// Deletes a meeting, its transcript, notes and audio, and the voices that only it had, unless
/// someone named them.
pub fn delete_meeting(store: &Store, config: &Config, event_id: &str) -> Result<bool> {
    // First, so that a failure leaves a meeting that can be deleted again.
    discard_audio(&audio_dir(config), event_id)?;
    // The database keeps them, as notes without a meeting that no list shows. Before the
    // meeting, because deleting that also clears the bytes from the files.
    for note in store.notes_of_event(event_id)? {
        store.delete_note(&note.id)?;
    }
    let document = transcript_document(store, event_id)?;
    let deleted = store.delete_meeting(event_id, document.as_deref())?;
    voices::tidy_samples(store, config)?;
    Ok(deleted)
}

/// ms epoch.
fn now_ms() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |since| since.as_millis() as i64)
}

/// The transcript as a document. `None` when nobody said anything, or there is no such meeting.
fn record(store: &Store, event_id: &str) -> crate::Result<Option<SourceRecord>> {
    let Some(event) = store.event(event_id)? else {
        return Ok(None);
    };
    let content = transcript(store, event_id)?;
    Ok((!content.is_empty()).then(|| SourceRecord {
        source_link: format!("note:{event_id}"),
        document_id: event_id.to_owned(),
        content,
        source_type: SourceType::Transcript,
        timestamp: event.started_at,
        document_name: Some(event.name),
        image: None,
        mime_type: Some("text/plain".to_owned()),
        user_id: String::new(),
        embedding_model_id: String::new(),
    }))
}

/// Links an indexed transcript to its meeting. False if the meeting says something else by
/// now; the transcript has then left the index again.
fn link(store: &Store, indexed: &SourceRecord) -> crate::Result<bool> {
    let id = &indexed.document_id;
    if let Err(error) = store.link_event_document(id, id) {
        // The meeting was deleted meanwhile, so its transcript must go too.
        let _ = store.delete_source(id);
        return Err(error);
    }
    // Only after linking: whoever changes the meeting from here on finds this document and
    // takes it out. Before, there was none to find.
    let current = record(store, id).is_ok_and(|now| now.as_ref() == Some(indexed));
    if !current {
        leave_index(store, id)?;
    }
    Ok(current)
}

impl Engine {
    /// Puts the transcript of a meeting in the index, or replaces it. `None` when nobody said
    /// anything, or there is no such meeting.
    ///
    /// A name that is given meanwhile is in it. If the meeting does not stop changing, this
    /// is an error, and it stays out of the index for now.
    pub async fn index_meeting(&self, event_id: &str) -> crate::Result<Option<IndexStatus>> {
        for _ in 0..TRIES {
            let (store, id) = (Arc::clone(self.store()), event_id.to_owned());
            let Some(record) = blocking(move || record(&store, &id)).await? else {
                return Ok(None);
            };
            let status = self.index(&record).await?;
            if matches!(status, IndexStatus::Failed { .. }) {
                return Ok(Some(status));
            }
            let store = Arc::clone(self.store());
            if blocking(move || link(&store, &record)).await? {
                return Ok(Some(status));
            }
        }
        let message = "the meeting changed each time it was read; it is not in the index yet";
        Err(StoreError::InvalidWrite(message.to_owned()).into())
    }
}
