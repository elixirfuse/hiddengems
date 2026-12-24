//! A document in another language, written by the answer model and kept beside the original.

use std::sync::Arc;

use hiddengems::{Language, TranslateOutcome};
use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;

use crate::error::{UiError, UiResult, blocking};
use crate::state::App;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Translated {
    /// Now, or earlier from the same text.
    Yes,
    /// The document is in this language already.
    SameLanguage,
}

/// The text arrives through `on_text`, a page or so at a time.
#[tauri::command]
pub async fn translate_item(
    app: State<'_, Arc<App>>,
    id: String,
    language: String,
    on_text: Channel<String>,
) -> UiResult<Translated> {
    translate(&app, &id, &language, move |text| {
        // A closed page does not stop the work: the translation is kept.
        let _ = on_text.send(text.to_owned());
    })
    .await
}

/// Does not take `user_turn`: it is written for minutes and saved at once, so adding files does
/// not have to wait for it.
pub async fn translate(
    app: &Arc<App>,
    id: &str,
    language: &str,
    on_text: impl Fn(&str) + Send + Sync,
) -> UiResult<Translated> {
    let language = Language::new(language)
        .ok_or_else(|| UiError::other(format!("unknown language `{language}`")))?;
    let stopped = app.stop_writing.notified();
    tokio::pin!(stopped);
    stopped.as_mut().enable();
    let engine = app.engine().await?;
    if !crate::setup::answers_ready(engine.config(), app.options()) {
        // One from before needs no model.
        let (store, id) = (Arc::clone(engine.store()), id.to_owned());
        let code = language.code().to_owned();
        let saved = blocking(move || Ok(store.translation(&id, &code)?)).await?;
        if !saved.is_some_and(|saved| saved.current) {
            return Err(UiError::new(
                "needs_answers",
                "The answer model is not on this computer yet.",
            ));
        }
    }
    let writing = engine.translate(id, &language, false, |text| {
        on_text(text);
        Ok(())
    });
    let outcome = tokio::select! {
        outcome = writing => outcome?,
        () = &mut stopped => return Err(UiError::new("stopped", "Stopped.")),
    };
    match outcome {
        TranslateOutcome::SameLanguage => Ok(Translated::SameLanguage),
        TranslateOutcome::NotFound => Err(UiError::new(
            "missing",
            "This file is no longer in the library.",
        )),
        _ => Ok(Translated::Yes),
    }
}

/// Also stops notes that are being completed.
#[tauri::command]
pub fn stop_writing(app: State<'_, Arc<App>>) {
    app.stop_writing.notify_waiters();
}
