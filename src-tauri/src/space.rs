//! Room on the disk: what the models and the library take, and how to get it back.

use std::sync::Arc;

use hiddengems::setup::{answer_models, search_models};
use hiddengems_core::models::{
    self, ModelEntry, PARAKEET_MODEL_NAME, SPEAKERS_MODEL_NAME, VISION_MODEL_NAME,
    WHISPER_MODEL_NAME,
};
use serde::Serialize;
use tauri::State;

use crate::error::{UiError, UiResult, blocking};
use crate::state::App;

/// Less than this is not worth the time that giving it back takes.
const WORTH_IT: u64 = 50_000_000;

/// Bytes.
#[derive(Debug, Serialize)]
pub struct Space {
    /// Only the parts that have a model here.
    pub models: Vec<Stored>,
    /// The database.
    pub library: u64,
    /// Left behind in it by what was removed. Zero when that is little.
    pub unused: u64,
}

#[derive(Debug, Serialize)]
pub struct Stored {
    pub part: &'static str,
    pub bytes: u64,
}

const PARTS: [&str; 5] = ["search", "answers", "speech", "speakers", "scans"];

/// Every model that can do the work of `part`, not only the one in use.
fn entries(part: &str) -> Vec<ModelEntry> {
    let named = |ids: &[&str]| {
        ids.iter()
            .filter_map(|id| models::catalog_entry(id))
            .collect()
    };
    match part {
        "search" => search_models(),
        "answers" => answer_models(),
        // The voice detector stays. It is small, and recording needs it with a server too.
        "speech" => named(&[PARAKEET_MODEL_NAME, WHISPER_MODEL_NAME]),
        "speakers" => named(&[SPEAKERS_MODEL_NAME]),
        "scans" => named(&[VISION_MODEL_NAME]),
        _ => Vec::new(),
    }
}

#[tauri::command]
pub async fn space(app: State<'_, Arc<App>>) -> UiResult<Space> {
    read(&app).await
}

pub async fn read(app: &Arc<App>) -> UiResult<Space> {
    let app = Arc::clone(app);
    blocking(move || {
        let models_dir = app.config()?.models_dir();
        let mut stored = Vec::new();
        for part in PARTS {
            let entries = entries(part);
            let bytes: u64 = models::survey(&models_dir, &entries)?
                .iter()
                // It also lists models that are not in `entries`.
                .filter(|model| entries.iter().any(|entry| entry.id == model.id))
                .map(|model| model.size_on_disk)
                .sum();
            if bytes > 0 {
                stored.push(Stored { part, bytes });
            }
        }
        let size = app.store()?.db_size()?;
        Ok(Space {
            models: stored,
            library: size.total_bytes,
            unused: Some(size.free_bytes)
                .filter(|free| *free >= WORTH_IT)
                .unwrap_or(0),
        })
    })
    .await
}

/// Deletes the models of a part from this computer. They can be downloaded again.
#[tauri::command]
pub async fn delete_part(app: State<'_, Arc<App>>, part: String) -> UiResult<Space> {
    delete(&app, &part).await?;
    read(&app).await
}

pub async fn delete(app: &Arc<App>, part: &str) -> UiResult<()> {
    let _no_download = app
        .downloading
        .try_lock()
        .map_err(|_| UiError::new("busy", "Wait until the download has ended."))?;
    let _turn = app.user_turn().await?;
    if app.has_unsaved_meeting() {
        return Err(UiError::new("busy", "Stop the recording first."));
    }
    app.stop_answer.notify_waiters();
    app.stop_writing.notify_waiters();
    // On Windows, a file that is open cannot be deleted.
    app.unload_models().await;
    let (models_dir, entries) = (app.config()?.models_dir(), entries(part));
    blocking(move || {
        for entry in entries {
            if models_dir.join(&entry.id).is_dir() {
                // The person decides, not the references of programs that used it once.
                models::remove(&models_dir, &entry.id, true)?;
            }
        }
        Ok(())
    })
    .await
}

/// Gives the unused part of the database back to the system. Nothing can be written meanwhile.
#[tauri::command]
pub async fn free_space(app: State<'_, Arc<App>>) -> UiResult<Space> {
    free(&app).await?;
    read(&app).await
}

pub async fn free(app: &Arc<App>) -> UiResult<()> {
    let _turn = app.user_turn().await?;
    if app.has_unsaved_meeting() {
        return Err(UiError::new("busy", "Stop the recording first."));
    }
    let app = Arc::clone(app);
    blocking(move || Ok(app.store()?.vacuum()?)).await
}
