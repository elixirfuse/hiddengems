//! Speech that was recorded but has no text yet: the app or the computer stopped too early,
//! or the speech server did not answer. The recorder keeps it on disk, and the next launch
//! transcribes it.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use hiddengems::meetings::{self, audio_dir};
use hiddengems_audio::asr::{AsrProvider, UntilGone};
use hiddengems_audio::session;

use crate::error::{UiError, UiResult, blocking};
use crate::state::{App, MeetingSlot};
use crate::{setup, transcriber};

/// Shown when a part of a meeting has no text, and its audio is still there.
pub fn waiting() -> UiError {
    UiError::new(
        "audio",
        "Part of a meeting could not be transcribed. Its audio stays on this computer, and the \
         app tries again the next time you open it.",
    )
}

/// Transcribes what is waiting. Returns how many meetings have more words than before.
pub async fn unfinished_meetings(app: &Arc<App>) -> UiResult<usize> {
    let config = app.config()?;
    let dir = audio_dir(&config);
    let meetings = blocking(move || Ok(session::meetings_with_audio(&dir)?)).await?;
    if meetings.is_empty() || !free(app) || !setup::speech_ready(&config) {
        return Ok(0);
    }
    let key = transcriber::key(&config, app.options()).await;
    let onnx = app.options().onnx_runtime.clone();
    let asr = blocking(move || {
        // As in `record::start`: an `hgem models gc` must leave the model alone.
        setup::hold_speech_models(&config);
        transcriber::open(&config, key, onnx.as_deref())
    })
    .await?;
    transcribe(app, meetings, &UntilGone::new(&*asr)).await
}

/// One meeting that cannot be read must not keep the later ones waiting.
async fn transcribe(
    app: &Arc<App>,
    meetings: Vec<String>,
    asr: &dyn AsrProvider,
) -> UiResult<usize> {
    let config = app.config()?;
    let store = {
        let app = Arc::clone(app);
        blocking(move || app.store()).await?
    };
    let language = Some(config.audio.asr.language.as_str()).filter(|language| !language.is_empty());
    let keep = meetings::finds_speakers(&config);
    let (mut added, mut problem) = (0, None);
    for event_id in meetings {
        if !free(app) || app.is_unsaved(&event_id) {
            continue;
        }
        // Until this is dropped, nobody deletes the meeting or indexes half of it.
        let _saving = app.begin_saving(&event_id);
        let go_on = || free(app);
        let dir = audio_dir(&config);
        match session::recover(&store, asr, &dir, &event_id, language, keep, go_on).await {
            Ok(recovered) => {
                if recovered.waiting > 0 {
                    tracing::warn!(event_id, "still no text: {:?}", recovered.errors);
                    problem.get_or_insert_with(waiting);
                }
                if recovered.with_words == 0 {
                    continue;
                }
                added += 1;
            }
            // Some words may have been stored before it failed.
            Err(error) => {
                problem.get_or_insert(error.into());
            }
        }
        let store = Arc::clone(&store);
        // What search knows is out of date. Without it, the meeting counts as not indexed,
        // also if the app ends before that is done.
        let left = blocking(move || Ok(meetings::leave_index(&store, &event_id)?)).await;
        if let Err(error) = left {
            problem.get_or_insert(error);
        }
    }
    match problem {
        Some(problem) if added == 0 => Err(problem),
        _ => Ok(added),
    }
}

/// Transcribing a running meeting comes first, and quitting does not wait for old audio.
pub fn free(app: &App) -> bool {
    !app.quitting.load(Ordering::SeqCst) && matches!(*app.active(), MeetingSlot::Idle)
}

#[cfg(test)]
mod tests;
