//! Recording a meeting, and making it searchable when it ends.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hiddengems::meetings::{self, Names, Progress};
use hiddengems_audio::capture::CaptureSource;
use hiddengems_audio::session::pump::Control;
use hiddengems_audio::session::{ChannelInput, RecordingSession, SessionSummary};
use hiddengems_audio::silero::SileroVad;
use hiddengems_core::config::Config;
use serde::Serialize;
use tauri::State;
use tauri::async_runtime::JoinHandle;

use crate::error::{UiError, UiResult, blocking};
use crate::library::{self, Line};
use crate::recover;
use crate::state::App;
use crate::transcriber;

mod meter;
mod sources;
mod unwritten;

use meter::{Meter, Metered};
pub use sources::Sources;
use sources::SystemSound;

/// macOS hands an app without microphone access perfect silence instead of an error.
/// Real microphones always carry some noise, so this long without any means no access.
const SILENCE_MEANS_BLOCKED: Duration = Duration::from_secs(4);

pub struct ActiveMeeting {
    pub event_id: String,
    name: String,
    control: Arc<Control>,
    progress: Arc<Progress>,
    microphone: Arc<Meter>,
    /// `None` when only the microphone is recorded.
    system: Option<Arc<Meter>>,
    clock: MeetingClock,
    session: JoinHandle<Result<SessionSummary, hiddengems_audio::Error>>,
    /// Set when the session ended the way it should. Losing every source is such an end.
    completed: Arc<AtomicBool>,
}

/// Time into the meeting, as the transcript counts it: a pause is part of the timeline, so
/// the clock stands still during one and then catches up.
struct MeetingClock {
    started: Instant,
    paused_at: Option<Duration>,
    active_before_pause: Duration,
    resumed_at: Option<Instant>,
}

impl MeetingClock {
    fn started() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            paused_at: None,
            active_before_pause: Duration::ZERO,
            resumed_at: Some(now),
        }
    }

    fn elapsed(&self) -> Duration {
        self.paused_at.unwrap_or_else(|| self.started.elapsed())
    }

    fn unpaused_elapsed(&self) -> Duration {
        self.active_before_pause
            + self
                .resumed_at
                .map_or(Duration::ZERO, |since| since.elapsed())
    }

    fn pause(&mut self) {
        if let Some(since) = self.resumed_at.take() {
            self.active_before_pause += since.elapsed();
        }
        self.paused_at = Some(self.elapsed());
    }

    fn resume(&mut self) {
        if self.resumed_at.is_none() {
            self.resumed_at = Some(Instant::now());
        }
        self.paused_at = None;
    }
}

#[tauri::command]
pub async fn start_meeting(app: State<'_, Arc<App>>, name: String) -> UiResult<()> {
    start(&app, name, Sources::open).await
}

/// Clears `MeetingSlot::Starting` on any early error or panic.
struct StartingGuard {
    app: Arc<App>,
    committed: bool,
}

impl Drop for StartingGuard {
    fn drop(&mut self) {
        if !self.committed {
            self.app.cancel_starting();
        }
    }
}

/// Records from whatever `open` returns; the tests play files instead.
pub async fn start(
    app: &Arc<App>,
    name: String,
    open: impl FnOnce(&Config) -> UiResult<Sources> + Send + 'static,
) -> UiResult<()> {
    if !app.try_begin_starting() {
        return Err(UiError::new("busy", "A meeting is already being recorded."));
    }
    let mut guard = StartingGuard {
        app: Arc::clone(app),
        committed: false,
    };
    let config = app.config()?;
    transcriber::check_server(&config)?;
    if !crate::setup::speech_ready(&config) {
        return Err(UiError::new(
            "needs_speech",
            "The speech model is not on this computer yet.",
        ));
    }
    let key = transcriber::key(&config, app.options()).await;
    let app_clone = Arc::clone(app);
    let runtime = tauri::async_runtime::handle();
    let meeting = blocking(move || {
        let config = &*config;
        let store = app_clone.store()?;
        // Reserve before opening so an interleaved `hgem models gc` leaves them alone,
        // and release only the newly added reservations if opening fails.
        let held = crate::setup::hold_speech_models_tracked(config);
        let opened = (|| -> UiResult<_> {
            let onnx = app_clone.options().onnx_runtime.as_deref();
            let asr = transcriber::open(config, key, onnx)?;
            let vad = || SileroVad::open_discovered(&config.models_dir(), onnx);
            // Before the sources, which record from the moment they are open.
            let (first, second) = (vad()?, vad()?);
            let Sources { microphone, system } = open(config)?;
            let (microphone, input) = metered(microphone, first);
            let mut inputs = vec![input];
            let system = system.map(|system| {
                let (system, input) = metered(system, second);
                inputs.push(input);
                system
            });
            Ok((asr, inputs, microphone, system))
        })();
        let (asr, inputs, microphone, system) = match opened {
            Ok(parts) => parts,
            Err(error) => {
                crate::setup::release_speech_models(config, &held);
                return Err(error);
            }
        };

        let session_config = meetings::session_config(config, &name);
        let event_id = session_config.event_id.clone();
        let session = RecordingSession::start(session_config, store, asr, inputs)?;
        let completed = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&completed);
        Ok(ActiveMeeting {
            event_id,
            name,
            control: session.control(),
            progress: session.progress(),
            microphone,
            system,
            clock: MeetingClock::started(),
            session: runtime.spawn(async move {
                let summary = session.run().await?;
                done.store(true, Ordering::Relaxed);
                Ok(summary)
            }),
            completed,
        })
    })
    .await?;
    *app.active() = crate::state::MeetingSlot::Active(meeting);
    guard.committed = true;
    Ok(())
}

fn metered(source: Box<dyn CaptureSource>, vad: SileroVad) -> (Arc<Meter>, ChannelInput) {
    let meter = Arc::new(Meter::default());
    let source = Metered {
        source,
        meter: Arc::clone(&meter),
    };
    let input = ChannelInput::new(Box::new(source), Box::new(vad));
    (meter, input)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recording {
    event_id: String,
    name: String,
    elapsed_ms: u64,
    paused: bool,
    level: f32,
    /// The system is withholding the microphone.
    blocked: bool,
    /// The microphone went away. What the computer plays may still be recorded.
    microphone_lost: bool,
    system: SystemSound,
    /// Nothing is recorded any more; what was said until then is kept.
    ended: bool,
    /// It ended because the transcript could not be written, not because a source was lost.
    failed: bool,
    /// Why what is said has no text right now. It is still recorded.
    unwritten: Option<UiError>,
    lines: Vec<Line>,
}

/// The meeting in progress, polled by the page. `None` when nothing is recording.
#[tauri::command]
pub async fn recording(app: State<'_, Arc<App>>) -> UiResult<Option<Recording>> {
    let app = Arc::clone(&app);
    blocking(move || {
        let snapshot = {
            let slot = app.active();
            let Some(active) = slot.as_ref() else {
                return Ok(None);
            };
            let elapsed = active.clock.elapsed();
            let paused = active.clock.paused_at.is_some();
            let ended = active.session.inner().is_finished();
            let recorded = active.clock.unpaused_elapsed();
            Recording {
                event_id: active.event_id.clone(),
                name: active.name.clone(),
                elapsed_ms: elapsed.as_millis() as u64,
                paused,
                level: if paused {
                    0.0
                } else {
                    f32::from_bits(active.microphone.level.load(Ordering::Relaxed))
                },
                blocked: !ended
                    && !paused
                    && !active.microphone.heard_anything()
                    && recorded > SILENCE_MEANS_BLOCKED,
                microphone_lost: active.microphone.is_lost(),
                system: SystemSound::of(active.system.as_ref(), recorded),
                ended,
                failed: ended && !active.completed.load(Ordering::Relaxed),
                unwritten: active.progress.trouble().map(unwritten::notice),
                lines: Vec::new(),
            }
        };
        let segments = app.store()?.segments_of(&snapshot.event_id)?;
        Ok(Some(Recording {
            lines: library::lines(&segments, &Names::default(), None, &[]),
            ..snapshot
        }))
    })
    .await
}

#[tauri::command]
pub fn pause_meeting(app: State<'_, Arc<App>>, paused: bool) {
    if let Some(active) = app.active().as_mut() {
        if paused {
            active.control.pause();
            active.clock.pause();
        } else {
            active.control.resume();
            active.clock.resume();
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finished {
    pub event_id: String,
    /// Why some or all of the meeting could not be saved or searched.
    pub problem: Option<UiError>,
}

#[tauri::command]
pub async fn stop_meeting(app: State<'_, Arc<App>>) -> UiResult<Option<Finished>> {
    finish(&app).await
}

/// Ends the recording and indexes its transcript.
pub async fn finish(app: &Arc<App>) -> UiResult<Option<Finished>> {
    finish_inner(app, true).await
}

/// Ends the recording without loading search models (used during app quit; next launch indexes).
pub async fn finish_without_indexing(app: &Arc<App>) -> UiResult<Option<Finished>> {
    finish_inner(app, false).await
}

async fn finish_inner(app: &Arc<App>, index: bool) -> UiResult<Option<Finished>> {
    let (active, _saving) = {
        let mut slot = app.active();
        let Some(active) = slot.take_active() else {
            return Ok(None);
        };
        // Before the slot is free again, or quitting in between would see nothing to wait for.
        let saving = app.begin_saving(&active.event_id);
        (active, saving)
    };
    active.control.stop();
    let broken = match active.session.await.map_err(UiError::other) {
        Ok(Ok(summary)) if summary.segments_waiting > 0 => Some(recover::waiting()),
        Ok(Ok(summary)) => (!summary.errors.is_empty())
            .then(|| UiError::new("audio", "Part of the meeting could not be transcribed.")),
        // What was written until then is stored, so it is indexed like any other meeting.
        Ok(Err(error)) => Some(UiError::from(error)),
        Err(error) => Some(error),
    };
    let indexed_err = if index {
        crate::transcript::index_meeting(app, &active.event_id)
            .await
            .err()
    } else {
        None
    };
    Ok(Some(Finished {
        event_id: active.event_id,
        problem: broken.or(indexed_err),
    }))
}

#[tauri::command]
pub async fn rename_meeting(
    app: State<'_, Arc<App>>,
    event_id: String,
    name: String,
) -> UiResult<()> {
    rename(&app, event_id, name).await
}

pub async fn rename(app: &Arc<App>, event_id: String, name: String) -> UiResult<()> {
    let name = name.trim().to_owned();
    if name.is_empty() {
        return Err(UiError::new("invalid", "A meeting needs a name."));
    }
    let app = Arc::clone(app);
    blocking(move || {
        let store = app.store()?;
        if !store.rename_event(&event_id, &name)? {
            return Err(UiError::new("missing", "This meeting no longer exists."));
        }
        // The search index has a name of its own, which answers cite.
        if let Some(document) = meetings::transcript_document(&store, &event_id)? {
            store.rename_source(&document, &name)?;
        }
        if let Some(active) = app.active().as_mut()
            && active.event_id == event_id
        {
            active.name = name;
        }
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests;
