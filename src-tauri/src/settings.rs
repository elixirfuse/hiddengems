//! The settings page: whether search, answers and speech run on this computer or on the
//! user's own server. Saves to the same file `hgem config` changes.

use std::future::Future;
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use hiddengems::{EngineOptions, servers};
use hiddengems_core::config::{
    self, Config, ConfigValue, DEFAULT_ASR_PROVIDER, EXTERNAL_PROVIDER, api_root, env_override,
};
use serde::{Deserialize, Serialize};
use tauri::State;
use tauri::ipc::Channel;

use crate::error::{UiError, UiResult, blocking};
use crate::setup::Progress;
use crate::state::App;
use crate::transcriber;

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Part {
    Search,
    Answers,
    Speech,
}

impl Part {
    /// The key that names the provider, and its value for this computer.
    fn provider_key(self) -> (&'static str, &'static str) {
        match self {
            Part::Search => ("embedding_provider", "local-onnx"),
            Part::Answers => ("generation_provider", "local-llama"),
            Part::Speech => ("audio.asr.provider", DEFAULT_ASR_PROVIDER),
        }
    }

    fn section(self) -> &'static str {
        match self {
            Part::Search => "providers.external_embedding",
            Part::Answers => "providers.external_answers",
            Part::Speech => "providers.external_speech",
        }
    }

    fn server(self, config: &Config) -> (&Option<String>, &Option<String>) {
        let providers = &config.providers;
        match self {
            Part::Search => {
                let server = &providers.external_embedding;
                (&server.base_url, &server.model)
            }
            Part::Answers => {
                let server = &providers.external_answers;
                (&server.base_url, &server.model)
            }
            Part::Speech => {
                let server = &providers.external_speech;
                (&server.base_url, &server.model)
            }
        }
    }

    fn place(self, config: &Config) -> Place {
        let provider = match self {
            Part::Search => &config.embedding_provider,
            // Several in turn. Only the file can say which.
            Part::Answers if config.use_generation_chain => return Place::Other,
            Part::Answers => &config.generation_provider,
            Part::Speech => &config.audio.asr.provider,
        };
        match provider.trim() {
            EXTERNAL_PROVIDER => Place::Server,
            name if name == self.provider_key().1 => Place::Here,
            "whisper" if self == Part::Speech => Place::Here,
            _ => Place::Other,
        }
    }

    fn env_key(self, options: &EngineOptions) -> &Option<String> {
        match self {
            Part::Search => &options.embedding_api_key,
            Part::Answers => &options.answer_api_key,
            Part::Speech => &options.speech_api_key,
        }
    }

    /// The variable that would win over anything saved here.
    fn fixed_by(self) -> Option<&'static str> {
        env_override(self.provider_key().0)
            .or_else(|| env_override(&format!("{}.base_url", self.section())))
            .or_else(|| env_override(&format!("{}.model", self.section())))
    }
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Place {
    Here,
    Server,
    /// Something only the file can choose, such as OpenAI.
    Other,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartSettings {
    pub place: Place,
    /// The server, also when it is not the one in use.
    pub base_url: String,
    pub model: String,
    /// A key for this address is in the system keychain. The page never gets the key.
    pub has_key: bool,
    pub fixed_by: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct Settings {
    pub search: PartSettings,
    pub answers: PartSettings,
    pub speech: PartSettings,
    pub offline: bool,
    pub file: String,
}

#[tauri::command]
pub async fn settings(app: State<'_, Arc<App>>) -> UiResult<Settings> {
    read(&app).await
}

pub async fn read(app: &App) -> UiResult<Settings> {
    let config = app.config()?;
    let mut key_cache: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    let mut part = async |part: Part| {
        let (base_url, model) = part.server(&config);
        let has_key = match base_url {
            // Only a hint on the page, so a locked keychain is no reason to fail.
            Some(url) => {
                let cache_key = api_root(url).unwrap_or_else(|_| url.clone());
                if let Some(&cached) = key_cache.get(&cache_key) {
                    cached
                } else {
                    let found = matches!(servers::saved_key(url).await, Ok(Some(_)));
                    key_cache.insert(cache_key, found);
                    found
                }
            }
            None => false,
        };
        PartSettings {
            place: part.place(&config),
            base_url: base_url.clone().unwrap_or_default(),
            model: model.clone().unwrap_or_default(),
            has_key,
            fixed_by: part.fixed_by(),
        }
    };
    Ok(Settings {
        search: part(Part::Search).await,
        answers: part(Part::Answers).await,
        speech: part(Part::Speech).await,
        offline: config.offline,
        file: app.user_file()?.display().to_string(),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    pub base_url: String,
    pub model: String,
    /// `None` keeps the saved key. Empty deletes it.
    pub key: Option<String>,
}

impl Server {
    async fn usable_key(&self, part: Part, options: &EngineOptions) -> Option<String> {
        match self.key.as_deref().map(str::trim) {
            Some("") => part.env_key(options).clone(),
            Some(key) => Some(key.to_owned()),
            None => servers::key_for(&self.base_url, part.env_key(options)).await,
        }
    }
}

/// What the server offers, to choose from. Empty when it has no such list.
#[tauri::command]
pub async fn server_models(
    app: State<'_, Arc<App>>,
    part: Part,
    server: Server,
) -> UiResult<Vec<String>> {
    let config = app.config()?;
    online(&app)?;
    // Only send an environment-variable key to the already-saved address for this part.
    let same_saved = part
        .server(&config)
        .0
        .as_deref()
        .and_then(|url| api_root(url).ok())
        .zip(api_root(&server.base_url).ok())
        .is_some_and(|(saved, typed)| saved == typed);
    let key = match server.key.as_deref().map(str::trim) {
        Some("") => same_saved
            .then(|| part.env_key(app.options()).clone())
            .flatten(),
        Some(key) => Some(key.to_owned()),
        None => {
            let fallback = if same_saved {
                part.env_key(app.options()).clone()
            } else {
                None
            };
            servers::key_for(&server.base_url, &fallback).await
        }
    };
    Ok(servers::list_models(&server.base_url, key.as_deref())
        .await
        .unwrap_or_default())
}

fn online(app: &App) -> UiResult<()> {
    if app.config()?.offline {
        return Err(UiError::new(
            "offline",
            "Offline mode is on in hiddengems.toml, so no server can be used.",
        ));
    }
    Ok(())
}

/// Uses `server` for this part, or this computer with `None`. A server has to answer a test
/// request first.
#[tauri::command]
pub async fn save_settings(
    app: State<'_, Arc<App>>,
    part: Part,
    server: Option<Server>,
) -> UiResult<Settings> {
    save(&app, part, server).await?;
    read(&app).await
}

pub async fn save(app: &Arc<App>, part: Part, server: Option<Server>) -> UiResult<()> {
    save_with(app, part, server, async |url, key| {
        servers::save_key(&url, key).await
    })
    .await
}

/// [`save`] with another place for the key, for tests.
pub async fn save_with<F: Future<Output = hiddengems::Result<()>>>(
    app: &Arc<App>,
    part: Part,
    server: Option<Server>,
    save_key: impl FnOnce(String, Option<String>) -> F,
) -> UiResult<()> {
    if app.has_unsaved_meeting() {
        return Err(UiError::new("busy", "Stop the recording first."));
    }
    if let Some(variable) = part.fixed_by() {
        return Err(UiError::new(
            "config",
            format!("{variable} is set on this computer and decides this."),
        ));
    }
    let path = app.user_file()?.to_owned();
    let (provider, here) = part.provider_key();
    let mut changes = Changes::new();
    let mut key_to_save: Option<(String, Option<String>)> = None;
    match server {
        None => changes.push((provider.into(), Some(here.into()))),
        Some(server) => {
            online(app)?;
            api_root(&server.base_url)
                .map_err(|message| UiError::new("config", format!("The address {message}.")))?;
            let (url, model) = (server.base_url.trim(), server.model.trim());
            if model.is_empty() {
                return Err(UiError::new("config", "Choose a model."));
            }
            let key = server.usable_key(part, app.options()).await;
            let set = |name: &str, value: Option<ConfigValue>| {
                (format!("{}.{name}", part.section()), value)
            };
            // Probe BEFORE taking `app.importing`, so a slow server never stalls imports.
            match part {
                Part::Search => {
                    let length = servers::check_search(url, key, model).await?;
                    let length = ConfigValue::from(i64::from(length));
                    changes.push(set("dimensions", Some(length)));
                }
                Part::Answers => servers::check_answers(url, key, model).await?,
                Part::Speech => transcriber::check(url, key, model).await?,
            }
            changes.push((provider.into(), Some(EXTERNAL_PROVIDER.into())));
            changes.push(set("base_url", Some(url.into())));
            changes.push(set("model", Some(model.into())));
            if let Some(key) = &server.key {
                let key = Some(key.trim().to_owned()).filter(|key| !key.is_empty());
                key_to_save = Some((url.to_owned(), key));
            }
        }
    }
    // Acquire the import lock and re-check recording state only around committing.
    let _turn = app.user_turn().await?;
    if app.has_unsaved_meeting() {
        return Err(UiError::new("busy", "Stop the recording first."));
    }
    let file = path.clone();
    let undo = blocking(move || edit(&file, &changes)).await?;
    // Write the config file first so a rejected config edit never corrupts the keychain.
    let kept = match key_to_save {
        Some((url, key)) => save_key(url, key).await.map_err(UiError::from),
        None => Ok(()),
    };
    let app = Arc::clone(app);
    blocking(move || {
        let Err(mut error) = kept else {
            return app.reload();
        };
        // The keychain can wait for a password. What else was saved meanwhile stays, and may
        // have made the app read this change too, so it reads the file once more.
        if let Err(also) = edit(&path, &undo).and_then(|_| app.reload()) {
            let file = path.display();
            error.message = format!(
                "{} The new server could not be taken out of {file} again: {}",
                error.message, also.message
            );
        }
        Err(error)
    })
    .await
}

type Changes = Vec<(String, Option<ConfigValue>)>;

/// Returns the changes that take these back.
fn edit(file: &Path, changes: &Changes) -> UiResult<Changes> {
    let changes: Vec<_> = changes
        .iter()
        .map(|(key, value)| (key.as_str(), value.clone()))
        .collect();
    let undo = config::edit_file_and_undo(file, &changes)?;
    Ok(undo
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect())
}

/// Moves the index to the search model now in use. False when it was stopped: then
/// everything is as before. `stop_import` stops it.
#[tauri::command]
pub async fn rebuild_search(
    app: State<'_, Arc<App>>,
    on_progress: Channel<Progress>,
) -> UiResult<bool> {
    let work = app.work.rebuilding();
    rebuild(&app, move |progress| {
        work.saw(&progress);
        // A closed page does not stop the work.
        let _ = on_progress.send(progress);
    })
    .await
}

pub async fn rebuild(app: &Arc<App>, on_progress: impl Fn(Progress)) -> UiResult<bool> {
    let _turn = app.user_turn().await?;
    // First, so that a Stop while the model loads counts.
    app.stop_import.store(false, Ordering::Relaxed);
    let engine = app.search_engine().await?;
    let done = engine
        .reindex(|done, total| {
            on_progress(Progress {
                done: done as u64,
                total: total as u64,
            });
            if app.stop_import.load(Ordering::Relaxed) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .await?;
    app.following.start_again();
    Ok(!done.stopped)
}
