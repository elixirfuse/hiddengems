//! The notes someone writes in a meeting, and the version that the answer model completes from
//! the transcript.

use std::sync::Arc;

use hiddengems::meetings::{self, NoteStyle};
use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;

use crate::error::{UiError, UiResult, blocking};
use crate::state::App;

#[derive(Debug, PartialEq, Serialize)]
pub struct Notes {
    /// As they were typed.
    pub text: String,
    pub completed: Option<Completed>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Completed {
    pub text: String,
    /// False when the notes were edited afterwards.
    pub current: bool,
}

impl From<meetings::Notes> for Notes {
    fn from(notes: meetings::Notes) -> Self {
        Self {
            text: notes.text,
            completed: notes.enhanced.map(|enhanced| Completed {
                text: enhanced.text,
                current: enhanced.current,
            }),
        }
    }
}

#[tauri::command]
pub async fn meeting_notes(app: State<'_, Arc<App>>, event_id: String) -> UiResult<Option<Notes>> {
    let app = Arc::clone(&app);
    blocking(move || Ok(meetings::notes(&*app.store()?, &event_id)?.map(Notes::from))).await
}

/// Works while the meeting is recorded. Blank text deletes the notes.
#[tauri::command]
pub async fn save_notes(app: State<'_, Arc<App>>, event_id: String, text: String) -> UiResult<()> {
    save(&app, event_id, text).await
}

pub async fn save(app: &Arc<App>, event_id: String, text: String) -> UiResult<()> {
    let app = Arc::clone(app);
    blocking(move || Ok(meetings::save_notes(&*app.store()?, &event_id, &text)?)).await
}

/// The text arrives through `on_text` as it is written.
#[tauri::command]
pub async fn complete_notes(
    app: State<'_, Arc<App>>,
    event_id: String,
    on_text: Channel<String>,
) -> UiResult<Notes> {
    complete(&app, &event_id, move |text| {
        // A closed page does not stop the work: the result is kept.
        let _ = on_text.send(text.to_owned());
    })
    .await
}

pub async fn complete(
    app: &Arc<App>,
    event_id: &str,
    on_text: impl Fn(&str) + Send + Sync,
) -> UiResult<Notes> {
    let stopped = app.stop_writing.notified();
    tokio::pin!(stopped);
    stopped.as_mut().enable();
    let writing = async {
        if app.is_unsaved(event_id) {
            return Err(UiError::new(
                "busy",
                "This meeting is still being saved. Try again in a moment.",
            ));
        }
        let engine = app.answer_engine().await?;
        let mut on_delta = |text: &str| {
            on_text(text);
            Ok(())
        };
        let style = NoteStyle::default();
        let notes = engine.enhance_notes(event_id, style, &mut on_delta).await?;
        notes
            .map(Notes::from)
            .ok_or_else(|| UiError::new("missing", "This meeting has no notes."))
    };
    tokio::select! {
        notes = writing => notes,
        () = &mut stopped => Err(UiError::new("stopped", "Stopped.")),
    }
}
