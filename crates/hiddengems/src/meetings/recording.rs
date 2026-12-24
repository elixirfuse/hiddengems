//! Recording a meeting (feature `record`): the microphone, and what the computer plays.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use hiddengems_audio::asr::external::ExternalAsr;
use hiddengems_audio::asr::parakeet::{self, ParakeetAsr};
use hiddengems_audio::asr::{AsrProvider, UntilGone};
use hiddengems_audio::capture::{CaptureSource, mic, open_loopback};
use hiddengems_audio::session::pump::Control;
use hiddengems_audio::session::{
    ChannelInput, Progress, RecordingSession, SessionConfig, SessionSummary, meetings_with_audio,
    recover,
};
use hiddengems_audio::silero::SileroVad;
use hiddengems_audio::{Error, Result};
use hiddengems_core::config::EXTERNAL_PROVIDER;
use hiddengems_core::models::{self, PARAKEET_MODEL_NAME, VAD_MODEL_NAME};
use hiddengems_core::store::Store;

use super::{
    audio_dir, finds_speakers, leave_index, now_ms, transcript_document, work_out_speakers,
};
use crate::{Config, Engine, IndexStatus, servers};

/// How far back [`Engine::finish_meetings`] looks for meetings that are not indexed.
const MAX_MEETINGS: u32 = 10_000;

/// What a meeting is recorded from. A test can play files instead.
pub struct Sources {
    pub microphone: Option<Box<dyn CaptureSource>>,
    /// What the computer plays, which on a call is everyone else.
    pub system: Option<Box<dyn CaptureSource>>,
    /// Why `system` is missing, if it should not be.
    pub no_system: Option<String>,
}

impl Sources {
    /// `audio.device` and, with `system`, what the computer plays. Without that a meeting is
    /// still worth recording, so its absence is not an error.
    pub fn open(config: &Config, system: bool) -> Result<Self> {
        let microphone = mic::open(Some(&config.audio.device))?;
        let mut sources = Self {
            microphone: Some(microphone),
            system: None,
            no_system: None,
        };
        if system {
            match open_loopback(Instant::now()) {
                Ok(system) => sources.system = Some(system),
                Err(error) => sources.no_system = Some(error.to_string()),
            }
        }
        Ok(sources)
    }
}

/// How meetings are recorded with these settings. The id is new.
pub fn session_config(config: &Config, name: &str) -> SessionConfig {
    let mut session = SessionConfig::new(format!("meeting-{}", now_ms()));
    session.event_name = name.to_owned();
    session.vad_config = config.audio.vad.clone();
    session.keep_audio_in = Some(audio_dir(config));
    session.keep_for_speakers = finds_speakers(config);
    // A local model that was opened for a language has it already; a server is told each time.
    session.lang_hint =
        Some(config.audio.asr.language.clone()).filter(|language| !language.is_empty());
    session
}

/// A meeting that is being recorded once [`Recorder::run`] is polled.
pub struct Recorder {
    event_id: String,
    session: RecordingSession,
}

impl Recorder {
    pub fn event_id(&self) -> &str {
        &self.event_id
    }

    /// Stops or pauses it from somewhere else.
    pub fn control(&self) -> Arc<Control> {
        self.session.control()
    }

    /// Whether speech is being written down. Ask while it runs: a failure does not end the
    /// recording, and [`Recorder::run`] only returns when it is over.
    pub fn progress(&self) -> Arc<Progress> {
        self.session.progress()
    }

    /// Records until it is stopped or every source has ended. Each line is in the store, under
    /// [`Recorder::event_id`], a moment after it was said.
    pub async fn run(self) -> Result<SessionSummary> {
        self.session.run().await
    }
}

/// What [`Engine::finish_meetings`] did.
#[derive(Debug, Default)]
pub struct Finished {
    /// Meetings in which it was worked out who spoke.
    pub speakers: Vec<String>,
    /// Meetings that are in the index now.
    pub indexed: Vec<String>,
    /// What went wrong. Speech that is still without text or speakers stays on disk.
    pub problems: Vec<String>,
}

impl Engine {
    /// Loads the speech models and opens the sources. `open` runs on a blocking thread after
    /// the models are loaded, because sources record from the moment they are open.
    pub async fn record(
        &self,
        name: &str,
        open: impl FnOnce(&Config) -> Result<Sources> + Send + 'static,
    ) -> Result<(Recorder, Option<String>)> {
        let asr = self.transcriber().await?;
        let (config, store) = (Arc::clone(&self.config), Arc::clone(&self.store));
        let onnx = self.options.onnx_runtime.clone();
        let name = name.to_owned();
        on_a_thread(move || {
            let models_dir = config.models_dir();
            reserve_vad(&models_dir)?;
            let vad = || SileroVad::open_discovered(&models_dir, onnx.as_deref());
            let vads = [vad()?, vad()?];
            let sources = open(&config)?;
            let inputs = [sources.microphone, sources.system]
                .into_iter()
                .zip(vads)
                .filter_map(|(source, vad)| Some(ChannelInput::new(source?, Box::new(vad))))
                .collect();
            let session = session_config(&config, &name);
            let event_id = session.event_id.clone();
            let session = RecordingSession::start(session, store, asr, inputs)?;
            Ok((Recorder { event_id, session }, sources.no_system))
        })
        .await
    }

    /// Parakeet on this computer, or the server in `[providers.external_speech]`. The desktop
    /// app also has whisper.cpp, which cannot be in one program with llama.cpp without the
    /// app's own build of it.
    pub(super) async fn transcriber(&self) -> Result<Arc<dyn AsrProvider>> {
        let config = Arc::clone(&self.config);
        let asr = &config.audio.asr;
        let refused = |key: &str, message: &str| Err(Error::config(key, message));
        match asr.provider.trim() {
            EXTERNAL_PROVIDER => {
                let server = &config.providers.external_speech;
                let (Some(url), Some(model)) = (&server.base_url, &server.model) else {
                    return refused("providers.external_speech", "needs base_url and model");
                };
                if config.offline {
                    return refused("offline", "the speech server cannot be used offline");
                }
                let key = servers::key_for(url, &self.options.speech_api_key).await;
                Ok(Arc::new(ExternalAsr::new(url, key, model)?))
            }
            "parakeet" if parakeet::speaks(&asr.language) => {
                let onnx = self.options.onnx_runtime.clone();
                on_a_thread(move || {
                    let models_dir = config.models_dir();
                    open_parakeet(&models_dir, onnx.as_deref())
                })
                .await
            }
            "parakeet" => refused(
                "audio.asr.language",
                "Parakeet does not know this language; use a server (audio.asr.provider = \
                 \"external\") or the desktop app",
            ),
            _ => refused(
                "audio.asr.provider",
                "must be `parakeet` or `external` here; whisper is in the desktop app",
            ),
        }
    }

    /// After a recording: transcribes speech that has no text yet, works out who spoke, and
    /// indexes `event_id`, every meeting that changed, and those that are not in the index
    /// because an earlier run was cut short. Leaves meetings alone that another program is
    /// recording. A speech server that does not answer can take four minutes; dropping the
    /// future loses nothing.
    pub async fn finish_meetings(&self, event_id: &str) -> Result<Finished> {
        let mut finished = Finished::default();
        let root = audio_dir(&self.config);
        let mut changed = vec![event_id.to_owned()];
        let listed = root.clone();
        let waiting = on_a_thread(move || meetings_with_audio(&listed)).await?;
        if !waiting.is_empty() {
            let asr = self.transcriber().await?;
            let asr = UntilGone::new(&*asr);
            let language = Some(&*self.config.audio.asr.language).filter(|l| !l.is_empty());
            let keep = finds_speakers(&self.config);
            for event in waiting {
                let done = recover(&self.store, &asr, &root, &event, language, keep, || true);
                let more_words = match done.await {
                    Ok(recovered) => {
                        finished.problems.extend(recovered.errors);
                        recovered.with_words > 0
                    }
                    Err(error) => {
                        finished.problems.push(error.to_string());
                        // Some may have been stored before it failed.
                        true
                    }
                };
                if !more_words {
                    continue;
                }
                // What search knows is out of date. Its audio may be gone, so without this
                // nothing would tell the next run if this one ends before indexing.
                let (store, id) = (Arc::clone(&self.store), event.clone());
                if let Err(error) = on_a_thread(move || Ok(leave_index(&store, &id)?)).await {
                    finished.problems.push(error.to_string());
                }
                changed.push(event);
            }
        }
        // With a server that is gone, each piece of speech says the same.
        finished.problems.dedup();
        let (config, store) = (Arc::clone(&self.config), Arc::clone(&self.store));
        let onnx = self.options.onnx_runtime.clone();
        let (speakers, problem) = on_a_thread(move || {
            Ok(work_out_speakers(&store, &config, onnx.as_deref(), |_| {
                true
            }))
        })
        .await?;
        finished.problems.extend(problem.map(|e| e.to_string()));
        changed.extend(speakers.iter().cloned());
        finished.speakers = speakers;
        changed.sort();
        changed.dedup();
        let must = changed.len();
        let store = Arc::clone(&self.store);
        let left = on_a_thread(move || not_indexed(&store, &root)).await?;
        let left: Vec<_> = left.into_iter().filter(|e| !changed.contains(e)).collect();
        changed.extend(left);
        for (n, event) in changed.into_iter().enumerate() {
            match self.index_meeting(&event).await {
                Ok(Some(IndexStatus::Failed { message })) => finished.problems.push(message),
                Ok(Some(_)) => finished.indexed.push(event),
                Ok(None) => {}
                Err(error) => {
                    // Out of the index, so that it counts as waiting.
                    leave_index(&self.store, &event)?;
                    finished.problems.push(error.to_string());
                    if n >= must && fails_for_all(&error) {
                        break;
                    }
                }
            }
        }
        finished.problems.dedup();
        Ok(finished)
    }
}

/// Meetings without a transcript in the index. Those with audio are left out: another program
/// may be recording them, and the others come back when their speech has its text.
fn not_indexed(store: &Store, root: &Path) -> Result<Vec<String>> {
    let events = store.recent_events(MAX_MEETINGS)?;
    // After the list, because a recording makes its folder before its event.
    let with_audio = meetings_with_audio(root)?;
    let mut left = Vec::new();
    for event in events {
        if !with_audio.contains(&event.event_id)
            && transcript_document(store, &event.event_id)?.is_none()
        {
            left.push(event.event_id);
        }
    }
    Ok(left)
}

/// Whether every other meeting would fail in the same way, perhaps after a long wait.
fn fails_for_all(error: &crate::Error) -> bool {
    match error {
        crate::Error::Config { .. } | crate::Error::DimMismatch { .. } => true,
        crate::Error::Provider(error) => error.unreachable.is_some(),
        _ => false,
    }
}

/// Before loading it, or `hgem models gc` could delete it as a leftover.
pub(super) fn reserve_vad(models_dir: &Path) -> Result<()> {
    if models_dir.join(VAD_MODEL_NAME).is_dir() {
        models::reserve(models_dir, VAD_MODEL_NAME, "record")?;
    }
    Ok(())
}

fn open_parakeet(models_dir: &Path, onnx: Option<&Path>) -> Result<Arc<dyn AsrProvider>> {
    if ParakeetAsr::installed(models_dir) {
        models::reserve(models_dir, PARAKEET_MODEL_NAME, "record")?;
    }
    Ok(Arc::new(ParakeetAsr::open(models_dir, onnx)?))
}

pub(super) async fn on_a_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    crate::blocking(move || Ok(work())).await?
}
