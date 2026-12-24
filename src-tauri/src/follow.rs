//! Keeps the watched folders in the library up to date while the app is open: one complete
//! check at launch, then whatever the system reports.
//!
//! It works in short spells and gives way to everything a person does. A round without
//! changes loads no model.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hiddengems::folders::{FolderCheck, Noticed};
use hiddengems::{FileOutcome, IngestEvent};
use tokio::sync::Notify;
use tokio::time::sleep;

use crate::error::{UiError, UiResult};
use crate::ingest::{same_for_all, takes_too_long};
use crate::state::App;

/// How long it reads before it lets the computer rest for as long.
const SPELL: Duration = Duration::from_millis(2_500);
/// Files handed over at once. A spell ends long before, except with files that need no work.
const HANDFUL: usize = 200;
/// After a problem, or when the system does not report every change.
const TRY_AGAIN: Duration = Duration::from_secs(15 * 60);
/// A check this old is repeated when someone returns to the window. By then a drive may be
/// connected again.
const OLD: Duration = Duration::from_secs(60 * 60);

/// What the page shows, and the signal to begin anew.
#[derive(Default)]
pub struct Following {
    status: Mutex<Status>,
    again: AtomicBool,
    wake: Notify,
}

#[derive(Clone, Default)]
pub struct Status {
    pub checks: Vec<FolderCheck>,
    pub checking: bool,
    pub left: usize,
    pub problem: Option<UiError>,
    pub delayed: bool,
    checked: Option<Instant>,
}

impl Status {
    /// Checks of some folders say nothing about the others.
    fn keep(&mut self, checks: Vec<FolderCheck>) {
        self.checks
            .retain(|old| checks.iter().all(|new| new.path != old.path));
        self.checks.extend(checks);
    }
}

impl Following {
    pub fn status(&self) -> Status {
        self.lock().clone()
    }

    /// Checks all folders again: they, the settings or the models are not what they were.
    pub fn start_again(&self) {
        self.again.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    pub fn window_focused(&self) {
        if self.lock().checked.is_some_and(|at| at.elapsed() > OLD) {
            self.start_again();
        }
    }

    fn lock(&self) -> MutexGuard<'_, Status> {
        self.status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn is_outdated(&self) -> bool {
        self.again.load(Ordering::SeqCst)
    }

    async fn outdated(&self) {
        while !self.is_outdated() {
            self.wake.notified().await;
        }
    }
}

/// Runs as long as the app. `tell` is called when the status changed, with true when the
/// documents in the library did too.
pub async fn run(app: Arc<App>, tell: impl Fn(bool) + Send + Sync) {
    let following = &app.following;
    loop {
        following.again.store(false, Ordering::SeqCst);
        if let Err(problem) = follow(&app, &tell).await {
            tracing::warn!("watched folders: {}", problem.message);
            {
                let mut status = following.lock();
                status.checking = false;
                status.left = 0;
                status.problem = Some(problem);
            }
            tell(false);
            tokio::select! {
                () = following.outdated() => {}
                () = sleep(TRY_AGAIN) => {}
            }
        }
    }
}

/// Returns when everything has to be checked again.
async fn follow(app: &Arc<App>, tell: &(impl Fn(bool) + Send + Sync)) -> UiResult<()> {
    let engine = app.engine().await?;
    let folders = engine.watched_folders().await?;
    if folders.is_empty() {
        *app.following.lock() = Status::default();
        tell(false);
        app.following.outdated().await;
        return Ok(());
    }
    app.following.lock().checking = true;
    tell(false);
    // Before the check, so that nothing falls in between. On macOS this waits for as long as
    // someone takes to answer whether this app may read the folder.
    let mut watcher = engine.watch_changes().await?;
    app.following.lock().checks.clear();
    if round(app, &folders, tell).await? {
        // Only now is it known which of the new files cannot be read.
        let checked = engine.changes(&folders).await?;
        app.following.lock().keep(checked.folders);
    }
    app.following.lock().checked = Some(Instant::now());
    loop {
        let delayed = !watcher.is_complete();
        {
            let mut status = app.following.lock();
            status.problem = None;
            status.delayed = delayed;
        }
        tell(false);
        let next_check = async {
            if delayed {
                sleep(TRY_AGAIN).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            () = app.following.outdated() => return Ok(()),
            () = next_check => return Ok(()),
            noticed = watcher.next() => match noticed {
                Noticed::Paths(paths) => {
                    round(app, &paths, tell).await?;
                }
                Noticed::Everything => return Ok(()),
            },
        }
    }
}

/// Brings the library in line with what is on disk in `scopes`, and returns whether it had to
/// read anything. Ends early when a new check of everything is due.
async fn round(
    app: &Arc<App>,
    scopes: &[PathBuf],
    tell: &(impl Fn(bool) + Send + Sync),
) -> UiResult<bool> {
    let engine = app.engine().await?;
    let changes = engine.changes(scopes).await?;
    {
        let mut status = app.following.lock();
        status.checking = false;
        status.left = changes.files.len();
        status.keep(changes.folders);
    }
    tell(false);
    let mut left = &changes.files[..];
    while !left.is_empty() {
        app.until_idle().await;
        if app.following.is_outdated() {
            return Ok(false);
        }
        let started = Instant::now();
        let read = spell(app, left).await?;
        left = &left[read..];
        app.following.lock().left = left.len();
        tell(true);
        if !left.is_empty() {
            sleep(started.elapsed().min(SPELL)).await;
        }
    }
    app.until_idle().await;
    let _turn = app.background_turn().await;
    let pruned = engine.prune_watched(scopes).await?;
    if !pruned.removed.is_empty() {
        tell(true);
    }
    Ok(!changes.files.is_empty())
}

/// Reads for a while. Returns how many of `files` are done.
async fn spell(app: &Arc<App>, files: &[PathBuf]) -> UiResult<usize> {
    let files = &files[..files.len().min(HANDFUL)];
    let _turn = app.background_turn().await;
    let give_way = || app.is_needed() || app.following.is_outdated();
    // Whoever had the turn before can have removed the folder of these files.
    if give_way() {
        return Ok(0);
    }
    // Every time, because the settings can have changed in the meantime.
    let engine = app.search_engine().await?;
    let started = Instant::now();
    let mut problem = None;
    let mut last = None;
    let reading = engine.sync_files(files, |event| {
        let IngestEvent::Finished(file) = event else {
            return std::ops::ControlFlow::Continue(());
        };
        last = Some(file.path.clone());
        if let FileOutcome::Failed(failure) = &file.outcome {
            problem = same_for_all(failure);
        }
        if problem.is_some() || started.elapsed() >= SPELL || give_way() {
            std::ops::ControlFlow::Break(())
        } else {
            std::ops::ControlFlow::Continue(())
        }
    });
    let report = tokio::select! {
        report = reading => Some(report?),
        () = takes_too_long(give_way) => None,
    };
    if let Some(problem) = problem {
        return Err(problem);
    }
    // Files that were taken out by hand in the meantime are not in the report, so the count
    // of the others does not say how far it came.
    let up_to = |last| files.iter().position(|file| *file == last);
    let done = last.and_then(up_to).map(|at| at + 1);
    Ok(match report {
        // The file it was at is read again from its beginning.
        None => done.unwrap_or(0),
        Some(report) if report.stopped => done.unwrap_or(files.len()),
        Some(_) => files.len(),
    })
}

#[cfg(test)]
mod tests {
    use hiddengems::EngineOptions;
    use hiddengems_core::config::Config;

    use super::*;

    #[tokio::test]
    async fn a_folder_removed_while_a_spell_waits_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "Its folder was removed.").unwrap();
        let config = Config {
            data_dir: dir.path().join("data"),
            models_dir_override: Some(dir.path().join("models")),
            ..Config::default()
        };
        let options = EngineOptions {
            fake_search_model: true,
            ..EngineOptions::default()
        };
        let app = Arc::new(App::new(Ok(config), options));
        let files = [file];

        let turn = app.background_turn().await;
        let remove = async {
            // Once the spell waits, which is polled first.
            tokio::task::yield_now().await;
            app.following.start_again();
            drop(turn);
        };
        let (read, ()) = tokio::join!(biased; spell(&app, &files), remove);
        assert_eq!(read.unwrap(), 0);
        let engine = app.engine().await.unwrap();
        assert!(engine.list().await.unwrap().is_empty());

        app.following.again.store(false, Ordering::SeqCst);
        assert_eq!(spell(&app, &files).await.unwrap(), 1);
        assert_eq!(engine.list().await.unwrap().len(), 1);
    }
}
