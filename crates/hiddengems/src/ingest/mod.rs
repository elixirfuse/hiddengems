//! Adding files (IDX-8): walk the paths, parse each file, index it. One file is one
//! document, whatever name it is reached by.

mod file;
mod helpers;
mod stamp;
mod unread;
mod walk;
pub(crate) use file::throttle;
pub use helpers::MAX_FILE_BYTES;

use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hiddengems_core::error::{Error, Result};
use hiddengems_core::index::{IndexStatus, SkipReason};

use crate::folders::Reading;
use crate::{Engine, blocking};
pub(crate) use file::pipeline;
use file::{Document, Indexer, Prepared};
pub(crate) use stamp::{Look, expected_reader};

/// Files parsed ahead of the sequential embed+store loop.
const PARSE_PREFETCH: usize = 4;
/// How large they can be together. A parser holds a file about twice, so four large scans at
/// once would need gigabytes.
const PREFETCH_BYTES: u64 = 64 * 1024 * 1024;

/// A file, or a path that could not be read and why.
pub(crate) type Found = (PathBuf, Option<std::io::Error>);

/// Progress of [`Engine::ingest`].
#[derive(Debug)]
#[non_exhaustive]
pub enum IngestEvent<'a> {
    /// The folders are read. `total` counts what will be reported, one `Finished` each.
    /// Only what someone removes while [`Engine::sync_files`] runs has none.
    Found {
        total: usize,
    },
    Started {
        path: &'a Path,
    },
    Finished(&'a FileReport),
}

/// What happened to one file, or to a path that could not be read.
#[derive(Debug)]
pub struct FileReport {
    pub path: PathBuf,
    pub outcome: FileOutcome,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum FileOutcome {
    Indexed {
        document_id: String,
        chunks: usize,
        embed_calls: usize,
        /// Pages of a PDF that are pictures and could not be read, so search does not find them.
        /// [`Engine::unread_pages`] names them.
        unread_pages: usize,
    },
    Skipped {
        document_id: String,
        reason: SkipReason,
    },
    Failed(Failure),
}

#[derive(Debug)]
pub struct Failure {
    /// Set when the file was read, and indexing its text failed.
    pub document_id: Option<String>,
    pub error: Error,
    /// The index is known to still hold what this file said before, and search finds it.
    pub earlier_version_kept: bool,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.earlier_version_kept {
            f.write_str("the version indexed earlier stays searchable: ")?;
        }
        write!(f, "{}", self.error)
    }
}

/// The result of [`Engine::ingest`].
#[derive(Debug, Default)]
pub struct IngestReport {
    pub files: Vec<FileReport>,
    /// The callback ended the run before the last file.
    pub stopped: bool,
}

impl IngestReport {
    pub fn failures(&self) -> impl Iterator<Item = (&Path, &Failure)> {
        self.files.iter().filter_map(|file| match &file.outcome {
            FileOutcome::Failed(failure) => Some((file.path.as_path(), failure)),
            _ => None,
        })
    }
}

/// Options for [`Engine::ingest_with_options`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IngestOptions {
    /// Walk subdirectories recursively (default: `true`). When `false`, only files
    /// directly inside each given folder are ingested.
    pub recursive: bool,
}

impl Default for IngestOptions {
    fn default() -> Self {
        Self { recursive: true }
    }
}

impl Engine {
    /// Indexes files, and what is in folders, except hidden files, `node_modules`, app
    /// packages and what [`Self::ignored`] names. Unchanged files are skipped and changed ones
    /// replaced. A file that fails is reported and does not end the run; an `Err` means that
    /// nothing could be indexed, for example without a search model.
    ///
    /// `on_event` can end the run between files with [`ControlFlow::Break`]. Finished files
    /// stay indexed. Dropping the future also ends it within a file, which can take minutes
    /// when it is a long scan, and of that file the index keeps the earlier version.
    pub async fn ingest(
        &self,
        paths: &[PathBuf],
        on_event: impl FnMut(IngestEvent<'_>) -> ControlFlow<()>,
    ) -> Result<IngestReport> {
        self.ingest_with_options(paths, IngestOptions::default(), on_event)
            .await
    }

    /// Like [`Self::ingest`], with explicit [`IngestOptions`].
    ///
    /// Overlapping paths and symlinks to the same file are deduplicated within the run, and
    /// the index database file itself (plus SQLite side files) is always skipped.
    pub async fn ingest_with_options(
        &self,
        paths: &[PathBuf],
        options: IngestOptions,
        on_event: impl FnMut(IngestEvent<'_>) -> ControlFlow<()>,
    ) -> Result<IngestReport> {
        // A folder of code holds far more files of its tools than of its owner.
        let rules = self.rules(Reading::OnRequest).await?;
        let (named, paths) = (paths.to_vec(), paths.to_vec());
        let db_path = self.config.db_path();
        let find = move || Ok(walk::collect(&rules, &paths, options.recursive, &db_path));
        self.index_files(find, named, false, on_event).await
    }

    /// Indexes what `find` returns, in that order. An entry with an error is only reported.
    /// `named` are the paths that someone asked for, in this run.
    /// With `sync`, a document that someone takes out by hand during the run stays out and is
    /// not reported.
    pub(crate) async fn index_files(
        &self,
        find: impl FnOnce() -> Result<Vec<Found>> + Send + 'static,
        named: Vec<PathBuf>,
        sync: bool,
        mut on_event: impl FnMut(IngestEvent<'_>) -> ControlFlow<()>,
    ) -> Result<IngestReport> {
        let embedder = self.embedder().await?;
        let indexer = {
            let (config, store) = (Arc::clone(&self.config), Arc::clone(&self.store));
            let provider = Arc::clone(&embedder.provider);
            blocking(move || Indexer::new(&config, store, provider, named).map(Arc::new)).await?
        };
        let (found, sizes) = blocking(move || {
            let found = find()?;
            let size = |(path, _): &Found| std::fs::metadata(path).map_or(0, |meta| meta.len());
            let sizes: Vec<u64> = found.iter().map(size).collect();
            Ok((found, sizes))
        })
        .await?;

        let total = found.len();
        let mut report = IngestReport::default();
        let mut left_out = 0;
        let mut flow = on_event(IngestEvent::Found { total });
        let mut next_prefetch = 0;
        let mut prefetched: VecDeque<(usize, Prefetch)> = VecDeque::new();
        for index in 0..total {
            let (path, unreadable) = &found[index];
            if flow.is_break() || on_event(IngestEvent::Started { path }).is_break() {
                break;
            }
            let outcome = match unreadable {
                Some(error) => FileOutcome::Failed(Failure {
                    document_id: None,
                    error: Error::Io(std::io::Error::new(error.kind(), error.to_string())),
                    earlier_version_kept: false,
                }),
                None => {
                    while next_prefetch < total
                        && has_room(
                            prefetched.iter().map(|(i, _)| sizes[*i]),
                            sizes[next_prefetch],
                        )
                    {
                        let (next_path, next_err) = &found[next_prefetch];
                        if next_prefetch >= index && next_err.is_none() {
                            let indexer = Arc::clone(&indexer);
                            let p = next_path.clone();
                            prefetched.push_back((
                                next_prefetch,
                                Prefetch(tokio::task::spawn_blocking(move || {
                                    read_file(&indexer, &p, sync)
                                })),
                            ));
                        }
                        next_prefetch += 1;
                    }
                    let ready = if prefetched.front().is_some_and(|(i, _)| *i == index) {
                        let (_, handle) = prefetched.pop_front().unwrap();
                        join_prefetch(handle).await?
                    } else {
                        let (indexer, path) = (Arc::clone(&indexer), path.clone());
                        blocking(move || Ok(read_file(&indexer, &path, sync))).await?
                    };
                    let outcome = match ready {
                        Some(ready) => finish_file(&indexer, ready, sync).await?,
                        None => None,
                    };
                    // Record usage after each file so cancellation never drops billed tokens.
                    self.record_usage(&embedder).await;
                    let Some(outcome) = outcome else {
                        left_out += 1;
                        continue;
                    };
                    outcome
                }
            };
            let file = FileReport {
                path: path.clone(),
                outcome,
            };
            flow = on_event(IngestEvent::Finished(&file));
            report.files.push(file);
        }
        report.stopped = report.files.len() + left_out < total;
        self.record_usage(&embedder).await;
        Ok(report)
    }
}

/// `None` when the file is left out, see [`Engine::index_files`].
type Prefetched = Option<(Option<stamp::Before>, Prepared)>;

/// A file that is read ahead. Dropped, also with the whole run, it is not started any more.
struct Prefetch(tokio::task::JoinHandle<Prefetched>);

impl Drop for Prefetch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Whether a file of `next` bytes can be read beside those that wait. One always can alone.
fn has_room(mut waiting: impl ExactSizeIterator<Item = u64>, next: u64) -> bool {
    let count = waiting.len();
    count == 0
        || count < PARSE_PREFETCH
            && waiting
                .try_fold(next, |sum, size| sum.checked_add(size))
                .is_some_and(|sum| sum <= PREFETCH_BYTES)
}

async fn join_prefetch(mut prefetch: Prefetch) -> Result<Prefetched> {
    match (&mut prefetch.0).await {
        Ok(read) => Ok(read),
        Err(error) => match error.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            Err(error) => Err(Error::Io(std::io::Error::other(error))),
        },
    }
}

/// Blocks. A removal that comes after this is noticed when the stamp is written.
fn read_file(indexer: &Indexer, path: &Path, sync: bool) -> Prefetched {
    let before = indexer.stamps.before(path);
    let removed = |before| indexer.stamps.is_removed(before);
    if sync && before.as_ref().is_some_and(removed) {
        return None;
    }
    Some((before, indexer.prepare(path)))
}

async fn finish_file(
    indexer: &Arc<Indexer>,
    (before, prepared): (Option<stamp::Before>, Prepared),
    sync: bool,
) -> Result<Option<FileOutcome>> {
    let (outcome, content_hash) = match prepared {
        Prepared::Done(outcome) => (outcome, None),
        Prepared::Document(document) => {
            let content_hash = document.content_hash.clone();
            (index_document(indexer, *document).await, Some(content_hash))
        }
    };
    let Some(before) = before else {
        return Ok(Some(outcome));
    };
    let indexer = Arc::clone(indexer);
    blocking(move || {
        let stamps = &indexer.stamps;
        let kept = stamps
            .after(&before, &outcome, content_hash.as_deref(), sync)
            .unwrap_or_else(|error| {
                // Without its stamp the file is only read once more.
                tracing::warn!("could not note that a watched file was read: {error}");
                true
            });
        Ok(kept.then_some(outcome))
    })
    .await
}

async fn index_document(indexer: &Indexer, document: Document) -> FileOutcome {
    // The URI mapping commits in the SAME transaction as the document replace: written
    // later, it could name another version's text, and a later ingest would wrongly skip.
    let uri = Some((document.uri.as_str(), document.content_hash.as_str()));
    let indexed = indexer
        .pipeline
        .try_index_document_with_images(&document.record, &document.embedded_images, uri)
        .await;
    let document_id = document.record.document_id;
    match indexed {
        Ok(IndexStatus::Indexed {
            chunks,
            embed_calls,
        }) => FileOutcome::Indexed {
            document_id,
            chunks,
            embed_calls,
            unread_pages: document.unread_pages,
        },
        Ok(IndexStatus::Skipped { reason }) => FileOutcome::Skipped {
            document_id,
            reason,
        },
        Ok(IndexStatus::Failed { message }) => FileOutcome::Failed(Failure {
            document_id: Some(document_id),
            error: Error::Io(std::io::Error::other(message)),
            earlier_version_kept: document.seen_before,
        }),
        Err(error) => FileOutcome::Failed(Failure {
            document_id: Some(document_id),
            error,
            earlier_version_kept: document.seen_before,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_files_are_not_read_beside_others() {
        let has_room = |waiting: &[u64], next| has_room(waiting.iter().copied(), next);
        let large = PREFETCH_BYTES + 1;
        assert!(has_room(&[], large), "alone");
        assert!(!has_room(&[1], large));
        assert!(!has_room(&[large], 1));
        assert!(has_room(&[1, 1, 1], PREFETCH_BYTES - 3));
        assert!(!has_room(&[1, 1, 1, 1], 1), "at most four");
        assert!(!has_room(&[1], u64::MAX));
    }
}
