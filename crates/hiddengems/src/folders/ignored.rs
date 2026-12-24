//! What someone wants to keep out of the library (IDX-22).

use std::collections::HashSet;
use std::io::{Error as IoError, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hiddengems_core::error::Result;
use hiddengems_core::store::{IgnoreKind, Store};
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use super::text;
use crate::{Engine, blocking};

/// Something to keep out. Naming an ignored file or folder itself in
/// [`Engine::ingest`] reads it anyway.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IgnoreRule {
    /// A file, or a folder with everything in it.
    Path(PathBuf),
    /// Files and folders by name, at any depth, as in a gitignore file: `*.csv`, `drafts/`.
    /// Letter case does not count.
    Pattern(String),
}

/// The result of [`Engine::ignore`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Ignoring {
    /// This many documents left the index.
    Ignored { documents: usize },
    /// This watched folder is the path or in it. Use [`Engine::unwatch_folder`].
    Watched { folder: PathBuf },
    /// It is not one name, or it would match everything. For one place use its path.
    BadPattern,
}

impl Engine {
    /// What is kept out: the paths, then the patterns.
    pub async fn ignored(&self) -> Result<Vec<IgnoreRule>> {
        let store = Arc::clone(&self.store);
        blocking(move || {
            let rule = |(kind, rule)| match kind {
                IgnoreKind::Path => IgnoreRule::Path(PathBuf::from(rule)),
                IgnoreKind::Pattern => IgnoreRule::Pattern(rule),
            };
            Ok(store.ignored()?.into_iter().map(rule).collect())
        })
        .await
    }

    /// Keeps something out from now on, and takes its documents out of the index. The files
    /// stay. A path has to exist. Outside of watched folders a pattern only finds documents by
    /// the name of their file, because nothing tells where their folder was read from.
    pub async fn ignore(&self, rule: &IgnoreRule) -> Result<Ignoring> {
        self.apply(rule, true).await
    }

    /// What [`Self::ignore`] would do. Changes nothing.
    pub async fn ignore_preview(&self, rule: &IgnoreRule) -> Result<Ignoring> {
        self.apply(rule, false).await
    }

    async fn apply(&self, rule: &IgnoreRule, save: bool) -> Result<Ignoring> {
        let (store, rule) = (Arc::clone(&self.store), rule.clone());
        blocking(move || {
            let watched = store.watched_folders()?;
            let (kind, rule, documents) = match rule {
                IgnoreRule::Path(path) => {
                    let real = std::fs::canonicalize(path)?;
                    if let Some(folder) = watched.iter().find(|at| Path::new(at).starts_with(&real))
                    {
                        let folder = folder.into();
                        return Ok(Ignoring::Watched { folder });
                    }
                    let path = text(&real)?;
                    let mut documents = store.file_locations_below(path)?;
                    documents.extend(store.file_location(path)?);
                    (IgnoreKind::Path, path.to_owned(), documents)
                }
                IgnoreRule::Pattern(pattern) => {
                    let pattern = pattern.trim().to_owned();
                    let Some(patterns) = matcher(&pattern) else {
                        return Ok(Ignoring::BadPattern);
                    };
                    let only = Ignored {
                        paths: HashSet::new(),
                        patterns,
                    };
                    let mut documents = store.file_locations()?;
                    documents.retain(|seen| only.hides_document(&watched, &seen.canonical_uri));
                    (IgnoreKind::Pattern, pattern, documents)
                }
            };
            let documents: Vec<_> = documents.into_iter().map(|seen| seen.document_id).collect();
            let documents = if save {
                store.ignore(kind, &rule, &documents)?
            } else {
                documents.len()
            };
            Ok(Ignoring::Ignored { documents })
        })
        .await
    }

    /// Ends [`Self::ignore`]. The next check of a watched folder reads the files again. A path
    /// is one from [`Self::ignored`], and does not have to exist any more. False when there
    /// was no such rule.
    pub async fn stop_ignoring(&self, rule: &IgnoreRule) -> Result<bool> {
        let (store, rule) = (Arc::clone(&self.store), rule.clone());
        blocking(move || match rule {
            IgnoreRule::Path(path) => {
                if store.stop_ignoring(IgnoreKind::Path, &path.to_string_lossy())? {
                    return Ok(true);
                }
                let real = crate::prune::canonical(&path)?;
                store.stop_ignoring(IgnoreKind::Path, &real.to_string_lossy())
            }
            IgnoreRule::Pattern(pattern) => {
                store.stop_ignoring(IgnoreKind::Pattern, pattern.trim())
            }
        })
        .await
    }
}

/// The rules in a form that answers quickly.
pub(crate) struct Ignored {
    paths: HashSet<PathBuf>,
    patterns: Gitignore,
}

impl Ignored {
    pub(crate) fn none() -> Self {
        Self {
            paths: HashSet::new(),
            patterns: Gitignore::empty(),
        }
    }

    pub(crate) fn load(store: &Store) -> Result<Self> {
        let mut paths = HashSet::new();
        let mut patterns = builder();
        for (kind, rule) in store.ignored()? {
            match kind {
                IgnoreKind::Path => {
                    paths.insert(PathBuf::from(rule));
                }
                IgnoreKind::Pattern => {
                    patterns.add_line(None, &rule).map_err(unusable)?;
                }
            }
        }
        Ok(Self {
            paths,
            patterns: patterns.build().map_err(unusable)?,
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.patterns.is_empty()
    }

    /// Whether a rule names exactly this one. `path` is a real path.
    pub(crate) fn names(&self, path: &Path, is_dir: bool) -> bool {
        self.paths.contains(path)
            // The name alone, so that a pattern means the same wherever a walk begins.
            || path
                .file_name()
                .is_some_and(|name| self.patterns.matched(name, is_dir).is_ignore())
    }

    /// Whether a rule keeps a walk that begins at `root` from reaching `path`. Asks no disk,
    /// so it also answers for what is gone.
    pub(crate) fn hides(&self, root: &Path, path: &Path, is_dir: bool) -> bool {
        let Ok(inside) = path.strip_prefix(root) else {
            return false;
        };
        let mut at = root.to_owned();
        let mut parts = inside.components().peekable();
        while let Some(part) = parts.next() {
            at.push(part);
            if self.names(&at, is_dir || parts.peek().is_some()) {
                return true;
            }
        }
        false
    }

    /// [`Self::hides`] for the file of a document, wherever it came from.
    pub(crate) fn hides_document(&self, watched: &[String], uri: &str) -> bool {
        let path = Path::new(uri);
        match watched.iter().find(|folder| path.starts_with(folder)) {
            Some(folder) => self.hides(Path::new(folder), path, false),
            None => self.names(path, false),
        }
    }
}

fn builder() -> GitignoreBuilder {
    let mut builder = GitignoreBuilder::new("");
    // It cannot fail, see the crate.
    let _ = builder.case_insensitive(true);
    builder
}

/// `None` when the pattern is not one name. The place of a pattern with a `/` inside would
/// depend on where a walk begins, and `!` on the order of the rules.
fn matcher(pattern: &str) -> Option<Gitignore> {
    let name = pattern.strip_suffix('/').unwrap_or(pattern);
    if name.contains('/') || name.trim_matches(['*', '?', '.']).is_empty() {
        return None;
    }
    let mut builder = builder();
    builder.add_line(None, pattern).ok()?;
    let built = builder.build().ok()?;
    // A comment or an exception gives none.
    (built.num_ignores() == 1).then_some(built)
}

/// Every stored pattern was built once before.
fn unusable(error: ignore::Error) -> IoError {
    IoError::new(ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_is_one_name_that_does_not_match_everything() {
        for good in [
            "*.csv",
            "drafts/",
            "~old*",
            "[0-9]*.txt",
            "Tax 2023",
            r"\#1",
        ] {
            assert!(matcher(good).is_some(), "{good}");
        }
        for bad in [
            "",
            "*",
            "**/",
            "*.*",
            "/",
            "!keep.txt",
            "# note",
            "a/b",
            "/a",
            "**/a",
            "a{b",
        ] {
            assert!(matcher(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_pattern_goes_by_the_name_at_any_depth() {
        let rules = |pattern| Ignored {
            paths: HashSet::new(),
            patterns: matcher(pattern).unwrap(),
        };
        let hides =
            |pattern, path: &str| rules(pattern).hides(Path::new("/docs"), Path::new(path), false);
        assert!(hides("*.csv", "/docs/a/b/List.CSV"));
        assert!(!hides("*.csv", "/docs/list.csv.txt"));
        assert!(hides("drafts/", "/docs/a/Drafts/b/c.txt"));
        assert!(!hides("drafts/", "/docs/a/drafts"), "a file of that name");
        assert!(!hides("docs/", "/docs/a.txt"), "where the walk begins");
        assert!(!hides("a.txt", "/elsewhere/a.txt"));
    }
}
