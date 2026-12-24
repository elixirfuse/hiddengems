//! Notices changes in the watched folders while the program runs.
//!
//! Events only say where to look. What changed is decided by [`Engine::changes`], so an event
//! too many costs a look and nothing else.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hiddengems_core::error::Result;
use notify::{Config, ErrorKind, Event, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::Notify;

use super::ignored::Ignored;
use super::rules::{Reading, Rules, is_document};
use crate::{Engine, blocking};

/// Programs write a file in several steps. This is how long nothing may happen before it is
/// read.
const QUIET: Duration = Duration::from_secs(2);
/// Something that never stops changing must not hold up the rest.
const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// Above this, a check of the whole folder costs less than one of every path, and the list
/// cannot grow without end.
const MAX_PATHS: usize = 256;

/// Made by [`Engine::watch_changes`]. Dropping it ends the watching.
pub struct FolderWatcher {
    _watcher: Option<RecommendedWatcher>,
    shared: Arc<Shared>,
}

/// Where to look, for [`Engine::changes`] and then [`Engine::prune_watched`].
#[derive(Clone, Debug, PartialEq)]
pub enum Noticed {
    Paths(Vec<PathBuf>),
    /// So much changed that the system or this program did not keep count. Check all watched
    /// folders.
    Everything,
}

#[derive(Default)]
struct Shared {
    pending: Mutex<Pending>,
    wake: Notify,
}

#[derive(Default)]
struct Pending {
    paths: HashSet<PathBuf>,
    everything: bool,
    /// The first and the last event.
    since: Option<(Instant, Instant)>,
    /// Some folder is not covered.
    incomplete: bool,
}

impl Engine {
    /// Starts to notice changes in the folders that are watched now. After adding or removing
    /// one, or an ignore rule, make a new watcher. Start it before a full check, so that nothing falls in between.
    ///
    /// The system tells of changes by itself, so waiting costs no processor time. On Linux it
    /// needs one kernel watch for every folder inside. When that or anything else fails,
    /// [`FolderWatcher::is_complete`] is false.
    pub async fn watch_changes(&self) -> Result<FolderWatcher> {
        let (config, store) = (Arc::clone(&self.config), Arc::clone(&self.store));
        blocking(move || {
            let folders = store.watched_folders()?;
            let folders: Vec<PathBuf> = folders.into_iter().map(PathBuf::from).collect();
            let rules =
                Rules::new(Reading::Watched, &config.data_dir).without(Ignored::load(&store)?);
            Ok(start(folders, rules))
        })
        .await
    }
}

fn start(folders: Vec<PathBuf>, rules: Rules) -> FolderWatcher {
    let shared = Arc::new(Shared::default());
    let config = Config::default()
        // Reading a file is not a change. Our own reading would come back as one.
        .with_event_kinds(EventKindMask::CORE)
        .with_follow_symlinks(false);
    let handler = {
        let (shared, folders) = (Arc::clone(&shared), folders.clone());
        move |event| shared.receive(event, &folders, &rules)
    };
    let mut watcher = match RecommendedWatcher::new(handler, config) {
        Ok(watcher) => Some(watcher),
        Err(error) => {
            shared.uncovered(&error);
            None
        }
    };
    if let Some(watcher) = &mut watcher {
        for folder in &folders {
            if let Err(error) = watcher.watch(folder, RecursiveMode::Recursive) {
                shared.uncovered(&error);
            }
        }
    }
    FolderWatcher {
        _watcher: watcher,
        shared,
    }
}

impl FolderWatcher {
    /// Waits until something changed and then was quiet for 2 seconds, or for 30 seconds of
    /// changes without a pause. Dropping the future loses nothing.
    pub async fn next(&mut self) -> Noticed {
        loop {
            let wait = self.shared.lock().wait(Instant::now());
            match wait {
                None => self.shared.wake.notified().await,
                Some(Duration::ZERO) => return self.shared.lock().take(),
                Some(wait) => tokio::time::sleep(wait).await,
            }
        }
    }

    /// False when changes can go unnoticed: a folder is missing, or the system has no watches
    /// left. Then check the folders from time to time. Can turn false later.
    pub fn is_complete(&self) -> bool {
        !self.shared.lock().incomplete
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn receive(&self, event: notify::Result<Event>, folders: &[PathBuf], rules: &Rules) {
        let event = match event {
            Ok(event) => event,
            // One folder inside: gone again before it could be watched, or not readable.
            Err(error) if is_passing(&error) => return,
            Err(error) => return self.uncovered(&error),
        };
        // Such an event can come without a path.
        if event.need_rescan() {
            return self.add(None);
        }
        for path in event.paths {
            if folders.contains(&path) {
                self.add(None);
            } else if matters(&path, folders, rules) {
                self.add(Some(path));
            }
        }
    }

    /// `None` is everything.
    fn add(&self, path: Option<PathBuf>) {
        self.lock().add(path, Instant::now());
        self.wake.notify_one();
    }

    fn uncovered(&self, error: &notify::Error) {
        tracing::warn!("some changes in watched folders can go unnoticed: {error}");
        self.lock().incomplete = true;
    }
}

fn is_passing(error: &notify::Error) -> bool {
    match &error.kind {
        ErrorKind::PathNotFound => true,
        ErrorKind::Io(error) => matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
        ),
        _ => false,
    }
}

/// Whether a check would look at `path`. A watched home folder gets events all the time, from
/// caches, logs and builds.
fn matters(path: &Path, folders: &[PathBuf], rules: &Rules) -> bool {
    folders.iter().any(|folder| rules.reaches(folder, path))
        // What is gone can have been a folder, whatever its name looks like.
        && (is_document(path) || !path.is_file())
}

impl Pending {
    fn add(&mut self, path: Option<PathBuf>, now: Instant) {
        self.since = Some((self.since.map_or(now, |(first, _)| first), now));
        match path {
            Some(path) if !self.everything => {
                self.paths.insert(path);
                self.everything = self.paths.len() > MAX_PATHS;
            }
            Some(_) => {}
            None => self.everything = true,
        }
        if self.everything {
            self.paths = HashSet::new();
        }
    }

    /// How long until it is time to look, or `None` when nothing happened.
    fn wait(&self, now: Instant) -> Option<Duration> {
        let (first, last) = self.since?;
        let due = (last + QUIET).min(first + LONGEST_WAIT);
        Some(due.saturating_duration_since(now))
    }

    fn take(&mut self) -> Noticed {
        self.since = None;
        if std::mem::take(&mut self.everything) {
            return Noticed::Everything;
        }
        let mut paths: Vec<PathBuf> = std::mem::take(&mut self.paths).into_iter().collect();
        paths.sort();
        Noticed::Paths(paths)
    }
}

#[cfg(test)]
mod tests {
    use notify::EventKind;
    use notify::event::Flag;

    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn path(name: usize) -> Option<PathBuf> {
        Some(format!("/docs/{name}.txt").into())
    }

    #[test]
    fn a_busy_folder_is_looked_at_after_a_pause_or_after_30_seconds() {
        let start = Instant::now();
        let mut pending = Pending::default();
        assert_eq!(pending.wait(start), None);
        pending.add(path(1), start);
        assert_eq!(pending.wait(start), Some(QUIET));
        for second in 1..30 {
            let now = start + SECOND * second;
            pending.add(path(1), now);
            assert_eq!(
                pending.wait(now),
                Some(QUIET.min(LONGEST_WAIT - SECOND * second))
            );
        }
        assert_eq!(pending.wait(start + LONGEST_WAIT), Some(Duration::ZERO));
        assert_eq!(pending.take(), Noticed::Paths(vec![path(1).unwrap()]));
        assert_eq!(pending.wait(start), None);
    }

    #[test]
    fn too_many_paths_become_everything_and_take_no_memory() {
        let mut pending = Pending::default();
        for name in 0..MAX_PATHS {
            pending.add(path(name), Instant::now());
        }
        assert!(!pending.everything);
        for name in 0..1_000 {
            pending.add(path(MAX_PATHS + name), Instant::now());
        }
        assert!(pending.paths.is_empty());
        assert_eq!(pending.take(), Noticed::Everything);
        pending.add(path(1), Instant::now());
        assert_eq!(pending.take(), Noticed::Paths(vec![path(1).unwrap()]));
    }

    #[test]
    fn lost_events_and_missing_watches_are_not_overlooked() {
        let shared = Shared::default();
        let rules = Rules::new(Reading::Watched, Path::new("/no-such-folder"));
        shared.receive(
            Ok(Event::new(EventKind::Other).set_flag(Flag::Rescan)),
            &[],
            &rules,
        );
        assert_eq!(shared.lock().take(), Noticed::Everything);
        assert!(!shared.lock().incomplete);
        let error = notify::Error::new(ErrorKind::MaxFilesWatch);
        shared.receive(Err(error), &[], &rules);
        assert!(shared.lock().incomplete);
    }
}
