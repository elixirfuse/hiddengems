//! What a file looked like when it was read, so that a check of its folder can leave it closed.

use std::fs::Metadata;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hiddengems_core::chunk::{CharChunker, Tokenizer};
use hiddengems_core::config::Config;
use hiddengems_core::error::{Error, Result};
use hiddengems_core::index::{SkipReason, vision_fingerprint};
use hiddengems_core::store::{FileStamp, StampOutcome, Store, retry_busy};

use super::FileOutcome;
use crate::folders::Ignored;

/// Raise it when a parser starts to give another text for the same file. Watched files are
/// then read again; without it, only [`Engine::ingest`](crate::Engine::ingest) does that.
const PARSERS: u32 = 7;

/// A file that was just written can be written again without a new time: some file systems
/// count in steps of 2 seconds.
const SETTLED: Duration = Duration::from_secs(2);

/// How long a stamp waits for another program that holds the library.
const BUSY_RETRY: Duration = Duration::from_secs(10);

/// The settings that decide what reading a file gives. Not the search model: a new one
/// makes new vectors from the stored text, see [`Engine::reindex`](crate::Engine::reindex).
pub(crate) fn reader(config: &Config, chunk_unit: &str, pdf_fingerprint: &str) -> String {
    let seen = crate::vision::tokens(config).map(vision_fingerprint);
    format!(
        "parsers={PARSERS};{chunk_unit}={}/{};{pdf_fingerprint}{}",
        config.chunking.max_tokens_per_chunk,
        config.chunking.chunk_overlap,
        seen.unwrap_or_default()
    )
}

/// The [`reader`] a run would have, without loading anything.
pub(crate) fn expected_reader(config: &Config) -> String {
    let tokenizer = Tokenizer::default_model_candidates(Some(&config.models_dir()))
        .iter()
        .any(|path| path.is_file());
    let unit = if tokenizer {
        "tokens"
    } else {
        CharChunker::UNIT
    };
    reader(config, unit, &super::file::pdf_fingerprint(config))
}

/// Size and modified time of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Look {
    pub(crate) size_bytes: i64,
    pub(crate) modified_ns: i64,
}

impl Look {
    /// `None` on a file system without modified times.
    pub(crate) fn of(meta: &Metadata) -> Option<Self> {
        let modified_ns = match meta.modified().ok()?.duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_nanos()).ok()?,
            Err(before) => -i64::try_from(before.duration().as_nanos()).ok()?,
        };
        Some(Self {
            size_bytes: i64::try_from(meta.len()).ok()?,
            modified_ns,
        })
    }
}

/// Writes the stamps of one run.
pub(super) struct Stamps {
    store: Arc<Store>,
    reader: String,
    watched: Vec<String>,
}

/// A file in a watched folder, looked at before it is read. A write that comes later then
/// shows as a change.
pub(super) struct Before {
    uri: String,
    look: Option<Look>,
}

impl Stamps {
    pub(super) fn new(store: Arc<Store>, reader: String) -> Result<Self> {
        let watched = store.watched_folders()?;
        Ok(Self {
            store,
            reader,
            watched,
        })
    }

    /// `None` when the file is not in a watched folder. Blocks.
    pub(super) fn before(&self, path: &Path) -> Option<Before> {
        if self.watched.is_empty() {
            return None;
        }
        let real = std::fs::canonicalize(path).ok()?;
        self.watched
            .iter()
            .find(|folder| real.starts_with(folder))?;
        let settled = |meta: &Metadata| {
            let age = meta
                .modified()
                .map(|time| SystemTime::now().duration_since(time));
            match age {
                Ok(Ok(age)) => age >= SETTLED,
                // A time in the future.
                Ok(Err(ahead)) => ahead.duration() >= SETTLED,
                Err(_) => false,
            }
        };
        let meta = std::fs::metadata(&real).ok();
        Some(Before {
            uri: real.to_string_lossy().into_owned(),
            look: meta.filter(settled).as_ref().and_then(Look::of),
        })
    }

    /// Whether someone took the document out by hand, or ignores the file. Blocks.
    pub(super) fn is_removed(&self, before: &Before) -> bool {
        // Without an answer the file is read, and `after` looks again.
        let stamp = self.store.file_stamp(&before.uri).ok().flatten();
        stamp.is_some_and(|stamp| stamp.outcome == StampOutcome::Removed)
            || self.is_ignored(before).unwrap_or(false)
    }

    /// Asked for every file: a run can take hours, and another program can add a rule.
    fn is_ignored(&self, before: &Before) -> Result<bool> {
        Ok(Ignored::load(&self.store)?.hides_document(&self.watched, &before.uri))
    }

    /// Records what came of reading the file. When that is not final the file loses its
    /// stamp, and the next check reads it again. `content_hash` is the one that was to be
    /// indexed. False when a `sync` found that someone took the document out by hand or
    /// ignored the file meanwhile, and left it out. Blocks.
    pub(super) fn after(
        &self,
        before: &Before,
        outcome: &FileOutcome,
        content_hash: Option<&str>,
        sync: bool,
    ) -> Result<bool> {
        retry_busy(BUSY_RETRY, || {
            self.try_after(before, outcome, content_hash, sync)
        })
    }

    fn try_after(
        &self,
        before: &Before,
        outcome: &FileOutcome,
        content_hash: Option<&str>,
        sync: bool,
    ) -> Result<bool> {
        let outcome = match outcome {
            FileOutcome::Failed(failure) if !matches!(failure.error, Error::Parse(_)) => None,
            FileOutcome::Failed(_)
            | FileOutcome::Skipped {
                reason: SkipReason::UnsupportedFormat,
                ..
            } => Some(StampOutcome::Unreadable),
            FileOutcome::Indexed { .. } | FileOutcome::Skipped { .. } => {
                // A scan with a page that could not be read is stored with another hash, so
                // that it is tried again.
                let complete = match content_hash {
                    Some(hash) => self
                        .store
                        .file_location(&before.uri)?
                        .is_some_and(|seen| seen.content_hash == hash),
                    None => true,
                };
                complete.then_some(StampOutcome::Indexed)
            }
        };
        let stamp = before.look.zip(outcome).map(|(look, outcome)| FileStamp {
            size_bytes: look.size_bytes,
            modified_ns: look.modified_ns,
            reader: self.reader.clone(),
            outcome,
        });
        if sync && self.is_ignored(before)? {
            if let Some(seen) = self.store.file_location(&before.uri)? {
                self.store.delete_source(&seen.document_id)?;
            }
            self.store.forget_file_stamp(&before.uri)?;
            return Ok(false);
        }
        if sync {
            return self
                .store
                .put_file_stamp_unless_removed(&before.uri, stamp.as_ref());
        }
        match stamp {
            Some(stamp) => self.store.put_file_stamp(&before.uri, &stamp)?,
            None => self.store.forget_file_stamp(&before.uri)?,
        }
        Ok(true)
    }
}
