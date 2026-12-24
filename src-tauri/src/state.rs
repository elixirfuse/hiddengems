//! Process state: the configuration, one open store, and the engine over it. Models load
//! on first use and stay loaded, because a gigabyte read per keystroke is not search.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use hiddengems::{Engine, EngineOptions};
use hiddengems_core::config::{Config, IndexingConfig};
use hiddengems_core::store::Store;
use tokio::sync::{Notify, watch};

use crate::error::{UiError, UiResult, blocking};
use crate::follow::Following;
use crate::record::ActiveMeeting;
use crate::work::Running;

pub enum MeetingSlot {
    Idle,
    Starting,
    Active(ActiveMeeting),
}

impl MeetingSlot {
    pub fn as_ref(&self) -> Option<&ActiveMeeting> {
        match self {
            MeetingSlot::Active(active) => Some(active),
            MeetingSlot::Idle | MeetingSlot::Starting => None,
        }
    }

    pub fn as_mut(&mut self) -> Option<&mut ActiveMeeting> {
        match self {
            MeetingSlot::Active(active) => Some(active),
            MeetingSlot::Idle | MeetingSlot::Starting => None,
        }
    }

    pub fn take_active(&mut self) -> Option<ActiveMeeting> {
        if matches!(self, MeetingSlot::Active(_)) {
            match std::mem::replace(self, MeetingSlot::Idle) {
                MeetingSlot::Active(active) => Some(active),
                _ => None,
            }
        } else {
            None
        }
    }
}

pub struct App {
    /// A broken config file must be reported in the window, not crash the launch.
    config: Mutex<Result<Arc<Config>, String>>,
    /// Where the settings page saves. `None` when the settings did not come from a file.
    user_file: Option<PathBuf>,
    options: EngineOptions,
    store: OnceLock<Arc<Store>>,
    /// Made for the current settings. `None` until used, and again after they change.
    engine: Mutex<Option<Arc<Engine>>>,
    /// Held for the length of an import: two at once would fight over the write lock. Take
    /// it with [`Self::user_turn`].
    pub importing: tokio::sync::Mutex<()>,
    /// Held by whoever writes documents, the background included.
    writing: tokio::sync::Mutex<()>,
    /// Someone holds `importing`, so the background has to make room.
    needed: AtomicBool,
    /// Held by the one that waits to index meetings, see [`crate::transcript`].
    pub index_next: tokio::sync::Mutex<()>,
    pub following: Following,
    /// Held for the length of a model download.
    pub downloading: tokio::sync::Mutex<()>,
    pub stop_import: AtomicBool,
    pub stop_answer: Notify,
    /// Stops a translation, and notes that are being completed.
    pub stop_writing: Notify,
    pub stop_download: Notify,
    /// How far long work is, for a page that was loaded again meanwhile.
    pub work: Running,
    pub quitting: AtomicBool,
    /// Quitting has waited for the meetings for as long as it will. See `quit`.
    pub waited: AtomicBool,
    meeting: Mutex<MeetingSlot>,
    /// Stopped meetings whose last words are still being written down and indexed.
    saving: watch::Sender<Vec<String>>,
}

impl App {
    pub fn load(options: EngineOptions) -> Self {
        match Config::user_file() {
            Some(path) => Self::with_user_file(path, options),
            None => Self::new(Config::load().map_err(|error| error.to_string()), options),
        }
    }

    /// Reads the settings in `path`, and lets the settings page change them.
    pub fn with_user_file(path: PathBuf, options: EngineOptions) -> Self {
        let config = read(&path).map_err(|error| error.to_string());
        Self {
            user_file: Some(path),
            ..Self::new(config, options)
        }
    }

    pub fn with_config(config: Result<Config, String>) -> Self {
        Self::new(config, EngineOptions::from_env())
    }

    pub fn new(config: Result<Config, String>, options: EngineOptions) -> Self {
        Self {
            config: Mutex::new(config.map(Arc::new)),
            user_file: None,
            options,
            store: OnceLock::new(),
            engine: Mutex::default(),
            importing: Default::default(),
            writing: Default::default(),
            needed: AtomicBool::new(false),
            index_next: Default::default(),
            following: Following::default(),
            downloading: Default::default(),
            stop_import: AtomicBool::new(false),
            stop_answer: Notify::new(),
            stop_writing: Notify::new(),
            work: Default::default(),
            stop_download: Notify::new(),
            quitting: AtomicBool::new(false),
            waited: AtomicBool::new(false),
            meeting: Mutex::new(MeetingSlot::Idle),
            saving: watch::Sender::default(),
        }
    }

    /// The event being recorded right now.
    pub fn recording_event(&self) -> Option<String> {
        self.active().as_ref().map(|active| active.event_id.clone())
    }

    /// Whether `event_id` is being recorded or saved, so nothing else may touch it.
    pub fn is_unsaved(&self, event_id: &str) -> bool {
        self.recording_event().as_deref() == Some(event_id)
            || self.saving.borrow().iter().any(|id| id == event_id)
    }

    /// Whether quitting now would lose part of a meeting.
    pub fn has_unsaved_meeting(&self) -> bool {
        // Check meeting slot before saving list: `finish` lists a meeting as saving
        // before it stops being active.
        !matches!(*self.active(), MeetingSlot::Idle) || !self.saving.borrow().is_empty()
    }

    pub fn try_begin_starting(&self) -> bool {
        let mut slot = self.active();
        if matches!(*slot, MeetingSlot::Idle) {
            *slot = MeetingSlot::Starting;
            true
        } else {
            false
        }
    }

    pub fn cancel_starting(&self) {
        let mut slot = self.active();
        if matches!(*slot, MeetingSlot::Starting) {
            *slot = MeetingSlot::Idle;
        }
    }

    /// Lists the meeting as being saved until the guard is dropped.
    pub fn begin_saving(self: &Arc<Self>, event_id: &str) -> Saving {
        self.saving
            .send_modify(|saving| saving.push(event_id.to_owned()));
        Saving {
            app: Arc::clone(self),
            event_id: event_id.to_owned(),
        }
    }

    /// Waits until no meeting is being saved.
    pub async fn all_saved(&self) {
        // Fails only when the sender is gone, and `self` holds it.
        let _ = self
            .saving
            .subscribe()
            .wait_for(|saving| saving.is_empty())
            .await;
    }

    /// For changing the library because someone asked for it. Fails when something else they
    /// started is still running. Background work makes room after the file it is at.
    pub async fn user_turn(&self) -> UiResult<UserTurn<'_>> {
        let busy = |_| UiError::new("busy", "Wait until your files have been read.");
        let user = self.importing.try_lock().map_err(busy)?;
        self.needed.store(true, Ordering::SeqCst);
        let mut turn = UserTurn {
            needed: &self.needed,
            _writing: None,
            _user: user,
        };
        turn._writing = Some(self.writing.lock().await);
        Ok(turn)
    }

    /// For background work, in short pieces and after [`Self::until_idle`].
    pub async fn background_turn(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.writing.lock().await
    }

    /// Whether background work has to stop: someone wants to change the library, or a meeting
    /// is recorded or saved.
    pub fn is_needed(&self) -> bool {
        self.needed.load(Ordering::SeqCst) || self.has_unsaved_meeting()
    }

    pub async fn until_idle(&self) {
        while self.is_needed() {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    }

    pub fn active(&self) -> MutexGuard<'_, MeetingSlot> {
        lock(&self.meeting)
    }

    /// The settings at this moment. Work that has begun keeps the ones it began with.
    pub fn config(&self) -> UiResult<Arc<Config>> {
        lock(&self.config)
            .clone()
            .map_err(|message| UiError::new("config", message))
    }

    pub fn user_file(&self) -> UiResult<&Path> {
        self.user_file
            .as_deref()
            .ok_or_else(|| UiError::new("config", "There is no settings file to change."))
    }

    /// Takes over what the settings file says now. The folders stay: the database is open.
    pub fn reload(&self) -> UiResult<()> {
        // Held together, so that nobody makes an engine from the settings being replaced. Before
        // the file is read, so that of two reloads the later reading stays.
        let mut engine = lock(&self.engine);
        let old = self.config()?;
        let mut new = read(self.user_file()?)?;
        new.models_dir_override = Some(old.models_dir());
        new.data_dir = old.data_dir.clone();
        *lock(&self.config) = Ok(Arc::new(new));
        *engine = None;
        self.following.start_again();
        Ok(())
    }

    pub fn options(&self) -> &EngineOptions {
        &self.options
    }

    pub fn store(&self) -> UiResult<Arc<Store>> {
        if let Some(store) = self.store.get() {
            return Ok(Arc::clone(store));
        }
        let opened = Arc::new(Store::open(self.config()?.db_path())?);
        // A racing first call may have won; both handles point at the same database.
        Ok(Arc::clone(self.store.get_or_init(|| opened)))
    }

    /// Loads no model. Blocks the first time, while the database opens.
    fn open_engine(&self) -> UiResult<Arc<Engine>> {
        let store = self.store()?;
        let mut current = lock(&self.engine);
        if let Some(engine) = &*current {
            return Ok(Arc::clone(engine));
        }
        let config = without_pauses(&*self.config()?);
        let engine = Arc::new(Engine::with_store(config, store, self.options.clone()));
        *current = Some(Arc::clone(&engine));
        Ok(engine)
    }

    /// For what needs no model.
    pub async fn engine(self: &Arc<Self>) -> UiResult<Arc<Engine>> {
        let app = Arc::clone(self);
        blocking(move || app.open_engine()).await
    }

    /// Ready to search and to add documents: the search model is loaded.
    pub async fn search_engine(self: &Arc<Self>) -> UiResult<Arc<Engine>> {
        let engine = self.engine().await?;
        if !crate::setup::search_ready(engine.config(), &self.options) {
            return Err(UiError::new(
                "needs_search",
                "The search model is not on this computer yet.",
            ));
        }
        engine.search_model().await?;
        Ok(engine)
    }

    /// Ready to answer: both models are loaded.
    pub async fn answer_engine(self: &Arc<Self>) -> UiResult<Arc<Engine>> {
        let engine = self.search_engine().await?;
        if !crate::setup::answers_ready(engine.config(), &self.options) {
            return Err(UiError::new(
                "needs_answers",
                "The answer model is not on this computer yet.",
            ));
        }
        engine.answer_model().await?;
        Ok(engine)
    }

    /// Frees both models so the next use picks up newly downloaded files.
    pub async fn unload_models(&self) {
        let engine = lock(&self.engine).clone();
        if let Some(engine) = engine {
            engine.unload_models().await;
        }
        self.following.start_again();
    }

    /// The end of the answer model, before the process exits: that runs no destructors,
    /// and llama.cpp aborts when a model is still in memory. Set a time limit: a stopped answer holds the model until its next word.
    pub async fn free_answer_model(&self) {
        self.stop_answer.notify_waiters();
        self.stop_writing.notify_waiters();
        let engine = lock(&self.engine).clone();
        if let Some(engine) = engine {
            engine.unload_answer_model().await;
        }
        hiddengems::generator::free_for_exit().await;
    }
}

fn read(user_file: &Path) -> hiddengems::Result<Config> {
    let cwd = std::env::current_dir()?;
    Config::load_from_os_env(&cwd, None, Some(user_file), &|key| std::env::var_os(key))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Indexing rests 2.5 s after every four batches to keep a computer cool in the background.
/// A small file is a batch, so a folder of notes would be mostly waiting, and here someone
/// is watching the progress bar. Pauses chosen in the config file are kept.
fn without_pauses(config: &Config) -> Config {
    let mut config = config.clone();
    if config.indexing == IndexingConfig::default() {
        config.indexing.batches_before_cooldown = u32::MAX;
    }
    config
}

/// See [`App::user_turn`].
pub struct UserTurn<'a> {
    needed: &'a AtomicBool,
    _writing: Option<tokio::sync::MutexGuard<'a, ()>>,
    _user: tokio::sync::MutexGuard<'a, ()>,
}

impl Drop for UserTurn<'_> {
    fn drop(&mut self) {
        self.needed.store(false, Ordering::SeqCst);
    }
}

/// A meeting being saved. Dropping it, also through an error or a panic, ends that.
pub struct Saving {
    app: Arc<App>,
    event_id: String,
}

impl Drop for Saving {
    fn drop(&mut self) {
        self.app.saving.send_modify(|saving| {
            if let Some(pos) = saving.iter().position(|id| *id == self.event_id) {
                saving.remove(pos);
            }
        });
    }
}

#[cfg(test)]
mod tests;
