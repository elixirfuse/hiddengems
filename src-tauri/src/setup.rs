//! What this computer can do right now, and the downloads that extend it.
//!
//! The models come from the core catalog, so `hgem models download` fetches the same ones.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hiddengems::EngineOptions;
use hiddengems::setup::{answer_model, has_answer_model, installed, search_models};
use hiddengems_audio::speakers::onnx::SpeakerModels;
use hiddengems_core::config::{Config, EXTERNAL_PROVIDER, is_loopback};
use hiddengems_core::models::{
    self, HfClient, LOCAL_MODEL_NAME, ModelEntry, PARAKEET_MODEL_NAME, SPEAKERS_MODEL_NAME,
    VAD_MODEL_NAME, WHISPER_MODEL_NAME,
};
use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;

use crate::error::{UiError, UiResult, blocking};
use crate::state::App;
use crate::transcriber::{self, Local};
use scans::{scan_models, scans};

mod scans;

/// The search model on this computer, as hiddengems.toml calls it.
const LOCAL_PROVIDER: &str = "local-onnx";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    ready: bool,
    /// Bytes a download would fetch; 0 when nothing is needed.
    bytes: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupStatus {
    search: Part,
    answers: Part,
    speech: Part,
    /// Who spoke. Recording works without.
    speakers: Part,
    scans: Option<Part>,
    /// Services that receive text when used. Empty means everything stays here.
    services: Vec<String>,
    /// The server outside this computer that receives recordings.
    speech_service: Option<String>,
    /// Search on every pause in typing. Off when each search is a paid request that
    /// sends the half-typed question to someone else.
    live_search: bool,
    data_dir: String,
}

/// The voice detector and the transcriber: recording needs both, so they are one choice.
/// With a transcriber on a server, only the detector is needed here.
fn speech_models(config: &Config) -> Vec<ModelEntry> {
    let transcriber =
        (!transcriber::is_external(config)).then(|| match transcriber::local(config) {
            Local::Parakeet => PARAKEET_MODEL_NAME,
            Local::Whisper => WHISPER_MODEL_NAME,
        });
    std::iter::once(VAD_MODEL_NAME)
        .chain(transcriber)
        .filter_map(models::catalog_entry)
        .collect()
}

/// Marks the speech models as in use, or `hgem models gc` deletes them as leftovers. Returns
/// the model IDs for which THIS call newly added a reference (so a failed load releases only
/// those).
pub fn hold_speech_models_tracked(config: &Config) -> Vec<String> {
    let models_dir = config.models_dir();
    let mut newly = Vec::new();
    for entry in speech_models(config) {
        // Absent when `HG_SILERO_VAD` or `HG_WHISPER_MODEL` points somewhere else.
        if models_dir.join(&entry.id).is_dir() {
            match models::reserve(&models_dir, &entry.id, "record") {
                Ok(true) => newly.push(entry.id),
                Ok(false) => {}
                Err(error) => tracing::warn!("could not register the model reference: {error}"),
            }
        }
    }
    newly
}

/// Releases speech model reservations previously added by [`hold_speech_models_tracked`].
pub fn release_speech_models(config: &Config, ids: &[String]) {
    let models_dir = config.models_dir();
    for id in ids {
        if let Err(error) = models::release(&models_dir, id, "record") {
            tracing::warn!("could not release the model reference: {error}");
        }
    }
}

/// Marks the speech models as in use, best effort.
pub fn hold_speech_models(config: &Config) {
    let _ = hold_speech_models_tracked(config);
}

pub fn search_ready(config: &Config, options: &EngineOptions) -> bool {
    if options.fake_search_model || options.search_model_dir.is_some() {
        return true;
    }
    match config.embedding_provider.trim() {
        LOCAL_PROVIDER => models::catalog_entry(LOCAL_MODEL_NAME)
            .is_some_and(|entry| installed(&config.models_dir(), &entry)),
        EXTERNAL_PROVIDER => {
            let server = &config.providers.external_embedding;
            !config.offline && server.base_url.is_some() && server.model.is_some()
        }
        _ => !config.offline,
    }
}

pub fn answers_ready(config: &Config, options: &EngineOptions) -> bool {
    if options.fake_answer_model || options.answer_model_file.is_some() {
        return true;
    }
    config
        .generation_order()
        .iter()
        .any(|name| match name.trim() {
            "local-llama" => cfg!(feature = "local-llama") && has_answer_model(config),
            "mock" => true,
            EXTERNAL_PROVIDER => {
                let server = &config.providers.external_answers;
                !config.offline && server.base_url.is_some() && server.model.is_some()
            }
            _ => !config.offline,
        })
}

pub fn speech_ready(config: &Config) -> bool {
    use hiddengems_audio::silero::SileroVad;
    SileroVad::discover(&config.models_dir()).is_ok() && transcriber::available(config)
}

fn speaker_models() -> Vec<ModelEntry> {
    models::catalog_entry(SPEAKERS_MODEL_NAME)
        .into_iter()
        .collect()
}

pub fn speakers_ready(config: &Config) -> bool {
    SpeakerModels::installed(&config.models_dir())
}

/// Services outside this computer that the current configuration sends text to.
fn services(config: &Config, options: &EngineOptions) -> Vec<String> {
    let embeds = (!options.fake_search_model).then(|| config.embedding_provider.trim());
    let answers = (!options.fake_answer_model).then(|| config.generation_order());
    let mut found = Vec::new();
    for (name, label) in [("openai", "OpenAI"), ("gemini", "Gemini")] {
        if !config.offline
            && (embeds == Some(name)
                || answers.is_some_and(|order| order.iter().any(|entry| entry == name)))
        {
            found.push(label.to_owned());
        }
    }
    let providers = &config.providers;
    if embeds == Some(EXTERNAL_PROVIDER) {
        found.extend(outside(config, &providers.external_embedding.base_url));
    }
    if answers.is_some_and(|order| order.iter().any(|entry| entry == EXTERNAL_PROVIDER)) {
        found.extend(outside(config, &providers.external_answers.base_url));
    }
    // One server can do both.
    found.dedup();
    found
}

fn speech_service(config: &Config) -> Option<String> {
    let url = &config.providers.external_speech.base_url;
    outside(config, url).filter(|_| transcriber::is_external(config))
}

/// The host of a server that is used and is not this computer.
fn outside(config: &Config, base_url: &Option<String>) -> Option<String> {
    let url = base_url.as_deref().filter(|_| !config.offline)?;
    let host = tauri::Url::parse(url).ok()?.host_str()?.to_owned();
    (!is_loopback(url)).then_some(host)
}

fn part(ready: bool, entries: &[ModelEntry]) -> Part {
    let total = entries
        .iter()
        .flat_map(|entry| &entry.files)
        .map(|file| file.size)
        .sum();
    Part {
        ready,
        bytes: if ready { 0 } else { total },
    }
}

#[tauri::command]
pub async fn setup_status(app: State<'_, Arc<App>>) -> UiResult<SetupStatus> {
    let app = Arc::clone(&app);
    blocking(move || {
        let (config, options) = (&*app.config()?, app.options());
        Ok(SetupStatus {
            search: part(search_ready(config, options), &search_models()),
            answers: part(
                answers_ready(config, options),
                answer_model(config).as_slice(),
            ),
            speech: part(speech_ready(config), &speech_models(config)),
            speakers: part(speakers_ready(config), &speaker_models()),
            scans: scans(config),
            services: services(config, options),
            speech_service: speech_service(config),
            live_search: options.fake_search_model
                || config.embedding_provider.trim() == LOCAL_PROVIDER,
            data_dir: config.data_dir.display().to_string(),
        })
    })
    .await
}

#[derive(Clone, Serialize)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
}

/// Downloads one part. A stopped or failed download resumes where it left off.
#[tauri::command]
pub async fn download_part(
    app: State<'_, Arc<App>>,
    part: String,
    on_progress: Channel<Progress>,
) -> UiResult<()> {
    let work = app.work.downloading(&part);
    download(&app, &part, move |progress| {
        work.saw(&progress);
        // A closed page does not stop the download.
        let _ = on_progress.send(progress);
    })
    .await
}

pub async fn download(
    app: &App,
    part: &str,
    on_progress: impl Fn(Progress) + Send + Sync,
) -> UiResult<()> {
    let _one_download = app
        .downloading
        .try_lock()
        .map_err(|_| UiError::new("busy", "Another download is already running."))?;
    let config = app.config()?;
    if config.offline {
        return Err(UiError::new(
            "offline",
            "Offline mode is on in hiddengems.toml, so nothing can be downloaded.",
        ));
    }
    let entries: Vec<ModelEntry> = match part {
        "search" => search_models(),
        "answers" => answer_model(&config).into_iter().collect(),
        "speech" => speech_models(&config),
        "speakers" => speaker_models(),
        "scans" => scan_models(),
        _ => return Err(UiError::other(format!("unknown download `{part}`"))),
    };
    let total: u64 = entries
        .iter()
        .flat_map(|entry| &entry.files)
        .map(|file| file.size)
        .sum();
    let client = HfClient::new()?;
    let finished = AtomicU64::new(0);
    let prev_file_done = AtomicU64::new(0);
    let last_sent = AtomicU64::new(0);

    let fetch = async {
        for entry in &entries {
            prev_file_done.store(0, Ordering::Relaxed);
            let entry_base = finished.load(Ordering::Relaxed);
            models::ensure_model(&client, &config.models_dir(), entry, &|event| {
                // `event.bytes_done` resets to 0 when `ensure_model` moves to the next file.
                let prev = prev_file_done.swap(event.bytes_done, Ordering::Relaxed);
                let base = if event.bytes_done < prev {
                    finished.fetch_add(prev, Ordering::Relaxed) + prev
                } else {
                    finished.load(Ordering::Relaxed).max(entry_base)
                };
                let done = (base + event.bytes_done).min(total);
                let step = (total / 200).max(1);
                if done.saturating_sub(last_sent.load(Ordering::Relaxed)) >= step {
                    last_sent.store(done, Ordering::Relaxed);
                    on_progress(Progress { done, total });
                }
            })
            .await?;
            let entry_total: u64 = entry.files.iter().map(|f| f.size).sum();
            finished.store(entry_base + entry_total, Ordering::Relaxed);
        }
        Ok::<(), UiError>(())
    };
    tokio::select! {
        result = fetch => result?,
        () = app.stop_download.notified() => {
            return Err(UiError::new("stopped", "Download paused. It continues where it left off."));
        }
    }
    if part == "speech" {
        let cfg = Arc::clone(&config);
        blocking(move || {
            hold_speech_models(&cfg);
            Ok(())
        })
        .await?;
    }
    on_progress(Progress { done: total, total });
    app.unload_models().await;
    Ok(())
}

#[tauri::command]
pub fn stop_download(app: State<'_, Arc<App>>) {
    app.stop_download.notify_waiters();
}

#[cfg(test)]
mod tests;
