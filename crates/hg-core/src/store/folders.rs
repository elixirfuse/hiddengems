//! The folders that are kept up to date, and what their files looked like when they were last
//! read. A file that still looks the same does not have to be opened.
//!
//! Paths are the canonical ones `file_locations` uses.

use std::path::{MAIN_SEPARATOR, Path};

use rusqlite::{Connection, OptionalExtension, Transaction};

use crate::error::{Result, StoreError};

use super::uri::FileLocation;
use super::{Store, now_ms, write_tx};

/// What reading a file came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StampOutcome {
    Indexed,
    /// Damaged, protected with a password, or a format nothing reads.
    Unreadable,
    /// Taken out of the library by hand. Its folder must not bring it back.
    Removed,
}

impl StampOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Indexed => "indexed",
            Self::Unreadable => "unreadable",
            Self::Removed => "removed",
        }
    }

    fn parse(text: &str) -> Result<Self> {
        [Self::Indexed, Self::Unreadable, Self::Removed]
            .into_iter()
            .find(|outcome| outcome.as_str() == text)
            .ok_or_else(|| StoreError::Corrupt(format!("file_stamps.outcome is `{text}`")).into())
    }
}

/// A file as it was when it was last read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub size_bytes: i64,
    /// Nanoseconds since the Unix epoch.
    pub modified_ns: i64,
    /// The settings it was read with. Others can give another text, or other passages.
    pub reader: String,
    pub outcome: StampOutcome,
}

/// How the text of an ignore rule is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IgnoreKind {
    /// This file, or this folder with everything in it.
    Path,
    /// Files and folders with such a name, as in a gitignore file.
    Pattern,
}

impl IgnoreKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Pattern => "pattern",
        }
    }
}

/// The result of [`Store::watch_folder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Watching {
    /// `replaced` are the watched folders inside it, which it now covers.
    Added { replaced: Vec<String> },
    /// This watched folder is the same one or contains it. Nothing was changed.
    Covered { by: String },
}

/// The first and the first excluded text of everything below `folder`, for the primary key.
/// `folder` itself is not in between.
fn below(folder: &str) -> (String, String) {
    let base = folder.trim_end_matches(MAIN_SEPARATOR);
    let after = char::from(MAIN_SEPARATOR as u8 + 1);
    (format!("{base}{MAIN_SEPARATOR}"), format!("{base}{after}"))
}

impl Store {
    /// The folders kept up to date, in the order of their paths.
    pub fn watched_folders(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT path FROM watched_folders ORDER BY path")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
    }

    /// Keeps `folder` up to date from now on. No file is ever under two watched folders.
    pub fn watch_folder(&self, folder: &str) -> Result<Watching> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        let watched = watched_in_tx(&tx)?;
        if let Some(by) = covering(&watched, folder) {
            return Ok(Watching::Covered { by: by.to_owned() });
        }
        let mut replaced = Vec::new();
        for inner in watched {
            if Path::new(&inner).starts_with(folder) {
                tx.execute("DELETE FROM watched_folders WHERE path = ?1", [&inner])?;
                replaced.push(inner);
            }
        }
        tx.execute(
            "INSERT INTO watched_folders (path, added_at) VALUES (?1, ?2)",
            rusqlite::params![folder, now_ms()],
        )?;
        tx.commit()?;
        Ok(Watching::Added { replaced })
    }

    /// Stops keeping `folder` up to date and forgets the stamps below it, also those of files
    /// that were taken out by hand. Its documents stay. False when it was not watched.
    pub fn unwatch_folder(&self, folder: &str) -> Result<bool> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        let removed = tx.execute("DELETE FROM watched_folders WHERE path = ?1", [folder])? > 0;
        if removed {
            let (from, to) = below(folder);
            tx.execute(
                "DELETE FROM file_stamps WHERE uri >= ?1 AND uri < ?2",
                [from, to],
            )?;
        }
        tx.commit()?;
        Ok(removed)
    }

    /// What stays out of the library: the paths, then the patterns.
    pub fn ignored(&self) -> Result<Vec<(IgnoreKind, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT kind, rule FROM ignored ORDER BY kind, rule")?;
        let rows = stmt.query_map([], |row| {
            // The table allows no third kind.
            let kind = match row.get::<_, String>(0)?.as_str() {
                "path" => IgnoreKind::Path,
                _ => IgnoreKind::Pattern,
            };
            Ok((kind, row.get(1)?))
        })?;
        rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
    }

    /// Adds a rule and deletes these documents, which it covers, in one step. Returns how many
    /// there were. Nothing marks them as removed by hand: without the rule they come back.
    pub fn ignore(&self, kind: IgnoreKind, rule: &str, documents: &[String]) -> Result<usize> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        tx.execute(
            "INSERT INTO ignored (rule, kind, added_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (rule) DO UPDATE SET kind = excluded.kind",
            rusqlite::params![rule, kind.as_str(), now_ms()],
        )?;
        let mut deleted = 0;
        for id in documents {
            deleted += tx.execute("DELETE FROM documents WHERE document_id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(deleted)
    }

    /// False when there was no such rule.
    pub fn stop_ignoring(&self, kind: IgnoreKind, rule: &str) -> Result<bool> {
        let removed = self.conn().execute(
            "DELETE FROM ignored WHERE rule = ?1 AND kind = ?2",
            [rule, kind.as_str()],
        )?;
        Ok(removed > 0)
    }

    pub fn file_stamp(&self, canonical_uri: &str) -> Result<Option<FileStamp>> {
        let row = self
            .conn()
            .query_row(
                "SELECT size_bytes, modified_ns, reader, outcome FROM file_stamps
                 WHERE uri = ?1",
                [canonical_uri],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(size_bytes, modified_ns, reader, outcome)| {
            Ok(FileStamp {
                size_bytes,
                modified_ns,
                reader,
                outcome: StampOutcome::parse(&outcome)?,
            })
        })
        .transpose()
    }

    pub fn put_file_stamp(&self, canonical_uri: &str, stamp: &FileStamp) -> Result<()> {
        put(&self.conn(), canonical_uri, stamp)
    }

    /// Writes the stamp of a file that was read because its folder is watched; `None` forgets
    /// it. False when someone took the document out by hand in the meantime: their mark
    /// stays, and the document goes again if reading brought it back.
    pub fn put_file_stamp_unless_removed(
        &self,
        canonical_uri: &str,
        stamp: Option<&FileStamp>,
    ) -> Result<bool> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        let removed: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM file_stamps WHERE uri = ?1 AND outcome = ?2)",
            [canonical_uri, StampOutcome::Removed.as_str()],
            |row| row.get(0),
        )?;
        if removed {
            tx.execute(
                "DELETE FROM documents WHERE document_id IN
                     (SELECT document_id FROM file_locations WHERE uri = ?1)",
                [canonical_uri],
            )?;
        } else if let Some(stamp) = stamp {
            put(&tx, canonical_uri, stamp)?;
        } else {
            forget(&tx, canonical_uri)?;
        }
        tx.commit()?;
        Ok(!removed)
    }

    /// The file is looked at again next time, also when it was taken out by hand.
    pub fn forget_file_stamp(&self, canonical_uri: &str) -> Result<()> {
        forget(&self.conn(), canonical_uri)
    }

    /// Files below `folder` that have a stamp.
    pub fn stamped_below(&self, folder: &str) -> Result<Vec<String>> {
        let (from, to) = below(folder);
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT uri FROM file_stamps
             WHERE uri >= ?1 AND uri < ?2 ORDER BY uri",
        )?;
        let rows = stmt.query_map([from, to], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
    }

    /// [`Store::file_locations`] for the files below `folder`.
    pub fn file_locations_below(&self, folder: &str) -> Result<Vec<FileLocation>> {
        let (from, to) = below(folder);
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT uri, document_id, content_hash, indexed_at
             FROM file_locations
             WHERE uri >= ?1 AND uri < ?2 ORDER BY uri",
        )?;
        let rows = stmt.query_map([from, to], super::uri::read_row)?;
        rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
    }

    /// Deletes a document because someone asked for it. If its file is in a watched folder,
    /// that folder does not bring it back. Returns whether there was such a document.
    pub fn remove_document(&self, document_id: &str) -> Result<bool> {
        let conn = self.conn();
        let tx = write_tx(&conn)?;
        let uri: Option<String> = tx
            .query_row(
                "SELECT uri FROM file_locations WHERE document_id = ?1",
                [document_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(uri) = uri
            && covering(&watched_in_tx(&tx)?, &uri).is_some()
        {
            tx.execute(
                "INSERT INTO file_stamps (uri, size_bytes, modified_ns, reader, outcome)
                 VALUES (?1, 0, 0, '', ?2)
                 ON CONFLICT (uri) DO UPDATE SET outcome = excluded.outcome",
                [&uri, StampOutcome::Removed.as_str()],
            )?;
        }
        let removed = tx.execute(
            "DELETE FROM documents WHERE document_id = ?1",
            [document_id],
        )?;
        tx.commit()?;
        Ok(removed > 0)
    }
}

fn put(conn: &Connection, canonical_uri: &str, stamp: &FileStamp) -> Result<()> {
    conn.execute(
        "INSERT INTO file_stamps (uri, size_bytes, modified_ns, reader, outcome)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (uri) DO UPDATE SET
             size_bytes  = excluded.size_bytes,
             modified_ns = excluded.modified_ns,
             reader      = excluded.reader,
             outcome     = excluded.outcome",
        rusqlite::params![
            canonical_uri,
            stamp.size_bytes,
            stamp.modified_ns,
            stamp.reader,
            stamp.outcome.as_str(),
        ],
    )?;
    Ok(())
}

fn forget(conn: &Connection, canonical_uri: &str) -> Result<()> {
    conn.execute("DELETE FROM file_stamps WHERE uri = ?1", [canonical_uri])?;
    Ok(())
}

fn watched_in_tx(tx: &Transaction<'_>) -> Result<Vec<String>> {
    let mut stmt = tx.prepare("SELECT path FROM watched_folders ORDER BY path")?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
}

/// The watched folder that is `path` or contains it.
fn covering<'a>(watched: &'a [String], path: &str) -> Option<&'a str> {
    watched
        .iter()
        .map(String::as_str)
        .find(|folder| Path::new(path).starts_with(folder))
}
