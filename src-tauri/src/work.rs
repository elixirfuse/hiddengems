//! How far long work is. The page hears of it through a channel, which ends when the page is
//! loaded again. The work goes on, so the new page asks here.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;
use tauri::State;

use crate::error::UiResult;
use crate::ingest::{ImportEvent, ImportReport};
use crate::setup::Progress;
use crate::state::App;

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Work {
    pub adding: Option<Adding>,
    /// What came of the last import, once `adding` is gone.
    pub added: Option<ImportReport>,
    pub download: Option<Download>,
    pub rebuilding: Option<Progress>,
}

#[derive(Clone, Default, Serialize)]
pub struct Adding {
    done: usize,
    total: usize,
    /// The file being read.
    name: String,
}

#[derive(Clone, Serialize)]
pub struct Download {
    part: String,
    done: u64,
    total: u64,
}

#[tauri::command]
pub fn work(app: State<'_, Arc<App>>) -> Work {
    app.work.now()
}

#[derive(Clone, Default)]
pub struct Running(Arc<Mutex<Work>>);

impl Running {
    pub fn now(&self) -> Work {
        self.lock().clone()
    }

    fn lock(&self) -> MutexGuard<'_, Work> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn piece(&self, end: fn(&mut Work)) -> Piece {
        Piece {
            work: self.clone(),
            seen: AtomicBool::new(false),
            end,
        }
    }

    pub fn importing(&self) -> Importing {
        Importing(Arc::new(self.piece(|work| work.adding = None)))
    }

    pub fn downloading(&self, part: &str) -> Downloading {
        Downloading {
            piece: self.piece(|work| work.download = None),
            part: part.to_owned(),
        }
    }

    pub fn rebuilding(&self) -> Rebuilding {
        Rebuilding(self.piece(|work| work.rebuilding = None))
    }
}

/// Ends when dropped, but only if it began: a second import is refused, and must not end the
/// first one here.
struct Piece {
    work: Running,
    seen: AtomicBool,
    end: fn(&mut Work),
}

impl Piece {
    fn change(&self, change: impl FnOnce(&mut Work)) {
        self.seen.store(true, Ordering::Relaxed);
        change(&mut self.work.lock());
    }
}

impl Drop for Piece {
    fn drop(&mut self) {
        if self.seen.load(Ordering::Relaxed) {
            (self.end)(&mut self.work.lock());
        }
    }
}

#[derive(Clone)]
pub struct Importing(Arc<Piece>);

impl Importing {
    pub fn saw(&self, event: &ImportEvent) {
        self.0.change(|work| {
            work.added = None;
            let adding = work.adding.get_or_insert_default();
            match event {
                ImportEvent::Found { total } => adding.total = *total,
                ImportEvent::File { done, next } => {
                    adding.done = *done;
                    adding.name = next.clone().unwrap_or_default();
                }
            }
        });
    }

    pub fn done(&self, report: &UiResult<ImportReport>) {
        if let Ok(report) = report {
            self.0.change(|work| work.added = Some(report.clone()));
        }
    }
}

pub struct Downloading {
    piece: Piece,
    part: String,
}

impl Downloading {
    pub fn saw(&self, &Progress { done, total }: &Progress) {
        let part = self.part.clone();
        self.piece
            .change(|work| work.download = Some(Download { part, done, total }));
    }
}

pub struct Rebuilding(Piece);

impl Rebuilding {
    pub fn saw(&self, progress: &Progress) {
        self.0
            .change(|work| work.rebuilding = Some(progress.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_import_does_not_end_the_running_one() {
        let running = Running::default();
        let first = running.importing();
        let events = first.clone();
        events.saw(&ImportEvent::Found { total: 2 });
        events.saw(&ImportEvent::File {
            done: 1,
            next: Some("b.txt".into()),
        });
        drop(running.importing());
        let adding = running.now().adding.unwrap();
        assert_eq!((adding.done, adding.total, &*adding.name), (1, 2, "b.txt"));

        drop(events);
        let report = ImportReport {
            added: 2,
            ..ImportReport::default()
        };
        first.done(&Ok(report));
        assert!(running.now().adding.is_some(), "until the command returns");
        drop(first);
        let now = running.now();
        assert!(now.adding.is_none());
        assert_eq!(now.added.unwrap().added, 2);
    }
}
