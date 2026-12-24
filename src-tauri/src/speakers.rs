//! Who spoke in a meeting, what they are called, and whether their voices are remembered.

use std::sync::Arc;

use hiddengems::meetings::{self, Names, Suggestion};
use hiddengems_audio::speakers::{YOU, sample_path};
use hiddengems_core::config::{self, SPEAKERS, env_override};
use hiddengems_core::store::{Forgotten, Store};
use serde::Serialize;
use tauri::State;

use crate::error::{UiError, UiResult, blocking};
use crate::recover::free;
use crate::state::App;

const SETTING: &str = "audio.speakers";

/// One speaker of an opened meeting.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Speaker {
    /// What names it in the commands below.
    pub label: String,
    pub name: String,
    pub you: bool,
    /// Someone gave the name.
    pub named: bool,
    /// The next meeting recognizes the voice.
    pub remembered: bool,
    pub talk_ms: i64,
    /// Someone with a name who sounds alike.
    pub maybe: Option<String>,
    /// Set when there are a few seconds to listen to.
    pub sample: Option<String>,
}

/// The speakers of a meeting, who talked most first. Empty until they are worked out.
pub fn of_meeting(
    store: &Store,
    config: &config::Config,
    event_id: &str,
) -> UiResult<Vec<Speaker>> {
    let samples = meetings::samples_dir(config);
    let mut speakers = Vec::new();
    for speaker in store.speakers_of(event_id)? {
        let profile = match &speaker.profile_id {
            Some(id) => store.speaker_profile(id)?,
            None => None,
        };
        let name = profile
            .as_ref()
            .map_or_else(|| speaker.speaker.clone(), |profile| profile.name.clone());
        let id = profile.as_ref().map(|profile| profile.id.clone());
        let maybe = match &id {
            Some(id) => meetings::suggestion(store, id)?,
            None => None,
        };
        speakers.push(Speaker {
            you: name == YOU,
            name,
            named: profile.as_ref().is_some_and(|profile| profile.named),
            remembered: profile.is_some_and(|profile| profile.centroid.is_some()),
            label: speaker.speaker,
            talk_ms: speaker.talk_ms,
            maybe: maybe.map(|Suggestion { name, .. }| name),
            sample: id.filter(|id| sample_path(&samples, id).is_file()),
        });
    }
    Ok(speakers)
}

/// Works out who spoke in the meetings that wait for it. Returns how many changed. They are
/// not in the index any more, so indexing comes next.
///
/// Quitting does not wait for this: the speech is still there at the next launch.
pub async fn work_out(app: &Arc<App>) -> UiResult<usize> {
    let config = app.config()?;
    let app = Arc::clone(app);
    blocking(move || {
        if !meetings::finds_speakers(&config) || !free(&app) {
            return Ok(0);
        }
        let store = app.store()?;
        let onnx = app.options().onnx_runtime.clone();
        let (changed, problem) = as_chosen(&app, &store, &config, |go_on| {
            meetings::work_out_speakers(&store, &config, onnx.as_deref(), go_on)
        })?;
        match problem {
            Some(error) if changed.is_empty() => Err(error.into()),
            _ => Ok(changed.len()),
        }
    })
    .await
}

/// Runs a speaker pass with the choice in `config`. It takes minutes, and neither changing the
/// choice nor erasing the voices waits for it. So after another choice no meeting is begun, and
/// fingerprints that were stored since are erased.
fn as_chosen<T>(
    app: &App,
    store: &Store,
    config: &config::Config,
    pass: impl FnOnce(&dyn Fn(&str) -> bool) -> T,
) -> UiResult<T> {
    let fingerprints = || -> UiResult<Vec<(String, Vec<f32>)>> {
        let profiles = store.speaker_profiles()?.into_iter();
        Ok(profiles
            .filter_map(|voice| Some((voice.id, voice.centroid?)))
            .collect())
    };
    let choice = &config.audio.speakers;
    let is_still = || app.config().is_ok_and(|now| now.audio.speakers == *choice);
    let known = fingerprints()?;
    let done = pass(&|event_id| is_still() && free(app) && !app.is_unsaved(event_id));
    if choice != "remember" || is_still() {
        return Ok(done);
    }
    let mut erased = Ok(());
    for (id, print) in fingerprints()? {
        // Not by the id: the user's own voice always has the same one.
        if known.iter().all(|(_, before)| *before != print) {
            erased = erased.and(meetings::forget_voice(store, config, &id).map(|_| ()));
        }
    }
    erased?;
    Ok(done)
}

/// Says who a speaker is. The meetings that changed have to be indexed again.
#[tauri::command]
pub async fn name_speaker(
    app: State<'_, Arc<App>>,
    event_id: String,
    speaker: String,
    name: String,
) -> UiResult<()> {
    let app = Arc::clone(&app);
    blocking(move || {
        let store = app.store()?;
        meetings::name_speaker(&store, &*app.config()?, &event_id, &speaker, &name)?
            .map(|_| ())
            .ok_or_else(gone)
    })
    .await
}

/// The speaker was taken for the wrong person.
#[tauri::command]
pub async fn split_speaker(
    app: State<'_, Arc<App>>,
    event_id: String,
    speaker: String,
) -> UiResult<()> {
    let app = Arc::clone(&app);
    blocking(move || {
        let split = meetings::split_speaker(&*app.store()?, &event_id, &speaker)?;
        split.then_some(()).ok_or_else(gone)
    })
    .await
}

fn gone() -> UiError {
    UiError::new("missing", "This meeting has no such speaker any more.")
}

/// A few seconds of a voice, as WAV. The id only chooses among known voices, so the page
/// cannot read other files.
#[tauri::command]
pub async fn voice_sample(app: State<'_, Arc<App>>, id: String) -> UiResult<tauri::ipc::Response> {
    let app = Arc::clone(&app);
    blocking(move || {
        let known = app.store()?.speaker_profile(&id)?;
        let profile = known.ok_or_else(|| UiError::new("missing", "This voice is forgotten."))?;
        let path = sample_path(&meetings::samples_dir(&*app.config()?), &profile.id);
        let sound = std::fs::read(path).map_err(UiError::other)?;
        Ok(tauri::ipc::Response::new(sound))
    })
    .await
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Remembering {
    /// Empty until the user has decided; see `audio.speakers`.
    pub choice: String,
    /// The models are here.
    pub ready: bool,
    /// Voices with a stored fingerprint.
    pub voices: usize,
    pub fixed_by: Option<&'static str>,
}

#[tauri::command]
pub async fn remembering(app: State<'_, Arc<App>>) -> UiResult<Remembering> {
    let app = Arc::clone(&app);
    blocking(move || read(&app)).await
}

pub fn read(app: &App) -> UiResult<Remembering> {
    let config = app.config()?;
    let voices = meetings::voices(&*app.store()?)?;
    Ok(Remembering {
        choice: config.audio.speakers.clone(),
        ready: crate::setup::speakers_ready(&config),
        voices: voices.iter().filter(|voice| voice.remembered).count(),
        fixed_by: env_override(SETTING),
    })
}

/// Saves what may be remembered. This is allowed while a meeting is recorded: that is when
/// the page asks.
#[tauri::command]
pub async fn choose_remembering(app: State<'_, Arc<App>>, choice: String) -> UiResult<Remembering> {
    let app = Arc::clone(&app);
    blocking(move || {
        choose(&app, &choice)?;
        read(&app)
    })
    .await
}

pub fn choose(app: &App, choice: &str) -> UiResult<()> {
    if !SPEAKERS.contains(&choice) {
        return Err(UiError::other(format!("unknown choice `{choice}`")));
    }
    if let Some(variable) = env_override(SETTING) {
        return Err(UiError::new(
            "config",
            format!("{variable} is set on this computer and decides this."),
        ));
    }
    config::edit_file(app.user_file()?, &[(SETTING, Some(choice.into()))])?;
    app.reload()
}

/// Erases every stored fingerprint. Names stay in their meetings.
#[tauri::command]
pub async fn forget_voices(app: State<'_, Arc<App>>) -> UiResult<Remembering> {
    let app = Arc::clone(&app);
    blocking(move || {
        let (_, later) = meetings::forget_all(&*app.store()?, &*app.config()?)?;
        if later {
            return Err(UiError::new(
                "busy",
                "The voices are not used any more, but another program has the library open. \
                 Close it, and this app once, to erase the last copy.",
            ));
        }
        read(&app)
    })
    .await
}

/// Erases the fingerprint of one speaker of a meeting.
#[tauri::command]
pub async fn forget_speaker(
    app: State<'_, Arc<App>>,
    event_id: String,
    speaker: String,
) -> UiResult<()> {
    let app = Arc::clone(&app);
    blocking(move || {
        let store = app.store()?;
        let speakers = store.speakers_of(&event_id)?;
        let found = speakers.into_iter().find(|s| s.speaker == speaker);
        let id = found.and_then(|s| s.profile_id).ok_or_else(gone)?;
        match meetings::forget_voice(&store, &*app.config()?, &id)? {
            Forgotten::Unknown => Err(gone()),
            Forgotten::Erased => Ok(()),
            Forgotten::ErasedLater => Err(UiError::new(
                "busy",
                "The voice is not used any more, but another program has the library open. \
                 Close it, and this app once, to erase the last copy.",
            )),
        }
    })
    .await
}

/// The names for the lines of one meeting.
pub fn names(store: &Store, event_id: &str) -> UiResult<Names> {
    Ok(Names::load(store, event_id)?)
}

#[cfg(test)]
mod tests;
