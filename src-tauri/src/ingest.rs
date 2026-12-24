//! Adding files: pick what is readable, hand it to the same ingest `hgem` uses, and report
//! its progress in words for the page.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use hiddengems::folders::{Reading, Rules, Seen};
use hiddengems::{Error, FileOutcome, FileReport, IngestEvent, SkipReason};
use hiddengems_core::error::{ParseErrorKind, ProviderError};
use hiddengems_core::parse::ENCRYPTED_PDF;
use serde::Serialize;
use tauri::State;
use tauri::ipc::Channel;

use crate::error::{UiError, UiResult, blocking};
use crate::state::App;

const TOO_LARGE: &str = "The file is too large to read.";
const UNOPENED: &str = "It could not be opened. It may have moved, or this app may not read it.";

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ImportEvent {
    Found {
        total: usize,
    },
    /// `next` is the file being read now.
    File {
        done: usize,
        next: Option<String>,
    },
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub added: usize,
    pub unchanged: usize,
    /// Left out: other formats.
    pub ignored: usize,
    pub failed: Vec<Failure>,
    /// Added, but some of their pages are scans that were not read.
    pub partly: Vec<Partly>,
    pub stopped: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Failure {
    pub name: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Partly {
    pub name: String,
    pub pages: usize,
}

#[tauri::command]
pub async fn add_paths(
    app: State<'_, Arc<App>>,
    paths: Vec<PathBuf>,
    on_event: Channel<ImportEvent>,
) -> UiResult<ImportReport> {
    let work = app.work.importing();
    let progress = work.clone();
    let report = import(&app, paths, move |event| {
        progress.saw(&event);
        // A closed page does not stop the import.
        let _ = on_event.send(event);
    })
    .await;
    work.done(&report);
    report
}

pub async fn import(
    app: &Arc<App>,
    paths: Vec<PathBuf>,
    on_event: impl Fn(ImportEvent) + Send + 'static,
) -> UiResult<ImportReport> {
    let _turn = app.user_turn().await?;
    // Clear stop flag BEFORE loading the model so a Stop click during load counts.
    app.stop_import.store(false, Ordering::Relaxed);
    let engine = app.search_engine().await?;
    if app.stop_import.load(Ordering::Relaxed) {
        return Ok(ImportReport {
            stopped: true,
            ..ImportReport::default()
        });
    }

    let rules = engine.rules(Reading::OnRequest).await?;
    let (files, mut report) = blocking(move || Ok(documents(&rules, &paths))).await?;
    on_event(ImportEvent::Found { total: files.len() });
    if files.is_empty() {
        return Ok(report);
    }
    let progress = |done: usize| {
        on_event(ImportEvent::File {
            done,
            next: files.get(done).map(|path| name(path)),
        });
    };
    let mut done = 0;
    let mut problem = None;
    progress(done);
    // Every file passed in is finished exactly once, in order.
    let reading = engine.ingest(&files, |event| {
        if let IngestEvent::Finished(file) = event {
            if let FileOutcome::Failed(failure) = &file.outcome {
                problem = same_for_all(failure);
                if problem.is_some() {
                    return ControlFlow::Break(());
                }
            }
            report.count(file);
            done += 1;
            progress(done);
        }
        if app.stop_import.load(Ordering::Relaxed) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    let stopping = || app.stop_import.load(Ordering::Relaxed);
    let stopped = tokio::select! {
        report = reading => report?.stopped,
        () = takes_too_long(stopping) => true,
    };
    match problem {
        Some(problem) => Err(problem),
        None => Ok(ImportReport { stopped, ..report }),
    }
}

/// Returns when reading was asked to stop and the file it is at has not ended soon after, as a
/// long scan would not for minutes. Nothing of that file is kept then.
pub(crate) async fn takes_too_long(asked_to_stop: impl Fn() -> bool) {
    let mut waited = 0;
    while waited < 4 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        waited = if asked_to_stop() { waited + 1 } else { 0 };
    }
}

/// A failure that every other file would have too.
pub(crate) fn same_for_all(failure: &hiddengems::Failure) -> Option<UiError> {
    match &failure.error {
        Error::DimMismatch { .. } => Some(UiError::new(
            "other_model",
            "Your files were read with another search model.",
        )),
        Error::Provider(ProviderError {
            unreachable: Some(server),
            ..
        }) => Some(UiError::unreachable(server)),
        _ => None,
    }
}

#[tauri::command]
pub fn stop_import(app: State<'_, Arc<App>>) {
    app.stop_import.store(true, Ordering::Relaxed);
}

pub(crate) fn name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// The documents under `paths`, once each, and a report that starts with what was left out.
fn documents(rules: &Rules, paths: &[PathBuf]) -> (Vec<PathBuf>, ImportReport) {
    let mut files = Vec::new();
    let mut report = ImportReport::default();
    for path in paths {
        rules.walk(path, |seen| match seen {
            Seen::Document(file, _) => files.push(file),
            Seen::TooLarge(file) => report.fail(&file, TOO_LARGE),
            Seen::Unreadable(at, _) => report.fail(&at, UNOPENED),
            Seen::Other | Seen::OnlineOnly(_) => report.ignored += 1,
        });
    }
    files.sort();
    files.dedup();
    (files, report)
}

impl ImportReport {
    fn fail(&mut self, path: &Path, message: &str) {
        self.failed.push(Failure {
            name: name(path),
            message: message.to_owned(),
        });
    }

    fn count(&mut self, file: &FileReport) {
        let message = match &file.outcome {
            FileOutcome::Indexed { unread_pages, .. } => {
                self.added += 1;
                if *unread_pages > 0 {
                    self.partly.push(Partly {
                        name: name(&file.path),
                        pages: *unread_pages,
                    });
                }
                return;
            }
            // Counting these as unchanged would hide that a document cannot be found.
            FileOutcome::Skipped {
                reason: SkipReason::NoTextInPdf,
                ..
            } => "No text could be read from this PDF. It may be a scan.".to_owned(),
            FileOutcome::Skipped {
                reason: SkipReason::NoText,
                ..
            } => "No text could be read from this file.".to_owned(),
            FileOutcome::Skipped {
                reason: SkipReason::UnsupportedFormat,
                ..
            } => {
                self.ignored += 1;
                return;
            }
            FileOutcome::Skipped { .. } => {
                self.unchanged += 1;
                return;
            }
            FileOutcome::Failed(failure) => explain(failure),
            // `FileOutcome` can grow. Not knowing what happened is not success.
            other => format!("{other:?}"),
        };
        self.failed.push(Failure {
            name: name(&file.path),
            message,
        });
    }
}

fn explain(failure: &hiddengems::Failure) -> String {
    match &failure.error {
        Error::Parse(error) if error.message == ENCRYPTED_PDF => {
            "This PDF is protected with a password.".to_owned()
        }
        Error::Parse(error) if error.kind == ParseErrorKind::Unsupported => {
            "The file is damaged, or is not the format its name says.".to_owned()
        }
        Error::Parse(error) if error.kind == ParseErrorKind::Malformed => {
            "The file is damaged or unreadable.".to_owned()
        }
        Error::Parse(error) if error.kind == ParseErrorKind::TooLarge => TOO_LARGE.to_owned(),
        Error::Provider(ProviderError {
            unreachable: Some(server),
            ..
        }) => UiError::unreachable(server).message,
        _ => failure.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use hiddengems_core::error::ParseError;

    use super::*;

    #[test]
    fn a_dropped_folder_yields_documents_only() {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        };
        for path in [
            "lease.PDF",
            "notes/day.md",
            "photo.png",
            "clip.mp4",
            ".env",
            ".git/readme.md",
            "node_modules/pkg/readme.md",
        ] {
            write(path);
        }
        let root = dir.path().to_path_buf();
        // The same folder twice, as an overlapping selection gives.
        let rules = Rules::new(Reading::OnRequest, Path::new("/no-such-folder"));
        let (files, report) = documents(&rules, &[root.clone(), root.clone()]);
        assert_eq!(
            files,
            [
                root.join("lease.PDF"),
                root.join("notes/day.md"),
                root.join("photo.png"),
            ]
        );
        assert_eq!(report.ignored, 2, "clip.mp4, once per walk");
    }

    #[tokio::test]
    async fn only_a_file_that_does_not_end_soon_is_given_up() {
        let patience = Duration::from_secs(4);
        let asked = tokio::time::timeout(patience, takes_too_long(|| true));
        let not_asked = tokio::time::timeout(patience, takes_too_long(|| false));
        let begun = std::time::Instant::now();
        let (asked, not_asked) =
            tokio::join!(async { asked.await.map(|()| begun.elapsed()) }, not_asked);
        let gave_up = asked.expect("a long file does not hold up a person");
        assert!(gave_up >= Duration::from_secs(1), "a short one can end");
        assert!(not_asked.is_err());
    }

    #[test]
    fn a_document_without_readable_text_is_reported() {
        let mut report = ImportReport::default();
        let skipped = |reason| FileOutcome::Skipped {
            document_id: "a-1".into(),
            reason,
        };
        let failed = |message: &str| {
            let error = ParseError::new(ParseErrorKind::Unsupported, "x.pdf", message);
            FileOutcome::Failed(hiddengems::Failure {
                document_id: None,
                error: error.into(),
                earlier_version_kept: false,
            })
        };
        for outcome in [
            skipped(SkipReason::FileUnchanged),
            skipped(SkipReason::NoTextInPdf),
            failed("no header"),
            failed(ENCRYPTED_PDF),
        ] {
            let path = "/docs/x.pdf".into();
            report.count(&FileReport { path, outcome });
        }
        assert_eq!((report.added, report.unchanged), (0, 1));
        let shown: Vec<&str> = report.failed.iter().map(|f| &*f.message).collect();
        assert_eq!(report.failed[0].name, "x.pdf");
        assert!(shown[0].contains("scan"), "{shown:?}");
        assert!(shown[1].contains("damaged"), "{shown:?}");
        assert!(shown[2].contains("password"), "{shown:?}");
    }
}
