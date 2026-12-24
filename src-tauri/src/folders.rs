//! The folders someone chose to keep in the library, as the page shows them. The work itself
//! is in `follow.rs`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hiddengems::folders::{self, FolderState, PlaceKind, Watching};
use serde::Serialize;
use tauri::State;
use tauri_plugin_opener::OpenerExt;

use crate::error::{UiError, UiResult, blocking};
use crate::state::App;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    /// `documents`, `desktop` or `downloads`.
    kind: &'static str,
    pub path: PathBuf,
    pub shown: String,
}

/// Folders to offer. Finding them opens none of them.
#[tauri::command]
pub async fn suggested_folders() -> UiResult<Vec<Suggestion>> {
    blocking(|| {
        let suggestion = |place: folders::Place| {
            let kind = match place.kind {
                PlaceKind::Documents => "documents",
                PlaceKind::Desktop => "desktop",
                PlaceKind::Downloads => "downloads",
                // Without words for it on the page, it cannot be offered.
                _ => return None,
            };
            Some(Suggestion {
                kind,
                shown: shown(&place.path),
                path: place.path,
            })
        };
        let places = folders::suggested_folders();
        Ok(places.into_iter().filter_map(suggestion).collect())
    })
    .await
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub path: PathBuf,
    pub shown: String,
    pub state: Condition,
    /// Its documents in the library.
    pub documents: usize,
    /// The rest is from the last complete check.
    pub unreadable: usize,
    pub too_large: usize,
    pub online_only: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Condition {
    /// Not checked since the app started.
    Waiting,
    Ready,
    Missing,
    NotAllowed,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Folders {
    pub folders: Vec<Folder>,
    /// The folders are being looked through.
    pub checking: bool,
    /// Files still to be read.
    pub left: usize,
    /// Why nothing is being read, until it is tried again.
    pub problem: Option<UiError>,
    /// The system reports no changes for some folder, so they show up later.
    pub delayed: bool,
}

#[tauri::command]
pub async fn folders(app: State<'_, Arc<App>>) -> UiResult<Folders> {
    list(&app).await
}

pub async fn list(app: &Arc<App>) -> UiResult<Folders> {
    let app = Arc::clone(app);
    blocking(move || {
        let store = app.store()?;
        let status = app.following.status();
        let mut folders = Vec::new();
        for path in store.watched_folders()? {
            let documents = store.file_locations_below(&path)?.len();
            let path = PathBuf::from(path);
            let check = status.checks.iter().find(|check| check.path == path);
            folders.push(Folder {
                shown: shown(&path),
                state: check.map_or(Condition::Waiting, |check| match check.state {
                    FolderState::Ready => Condition::Ready,
                    FolderState::NotAllowed => Condition::NotAllowed,
                    _ => Condition::Missing,
                }),
                documents,
                unreadable: check.map_or(0, |check| check.unreadable),
                too_large: check.map_or(0, |check| check.too_large),
                online_only: check.map_or(0, |check| check.online_only),
                path,
            });
        }
        // A folder that was just added must not look like an empty one.
        let new = folders
            .iter()
            .any(|folder| folder.state == Condition::Waiting);
        Ok(Folders {
            checking: status.checking || (new && status.problem.is_none()),
            folders,
            left: status.left,
            problem: status.problem,
            delayed: status.delayed,
        })
    })
    .await
}

/// A folder that was not added.
#[derive(Debug, Serialize)]
pub struct Refused {
    pub name: String,
    pub message: &'static str,
}

/// Adds folders and starts reading them. Returns those that cannot be watched.
#[tauri::command]
pub async fn watch_folders(
    app: State<'_, Arc<App>>,
    paths: Vec<PathBuf>,
) -> UiResult<Vec<Refused>> {
    watch(&app, paths).await
}

pub async fn watch(app: &Arc<App>, paths: Vec<PathBuf>) -> UiResult<Vec<Refused>> {
    let engine = app.engine().await?;
    let mut refused = Vec::new();
    for path in paths {
        let message = match engine.watch_folder(&path).await {
            Ok(Watching::WholeDrive) => "A whole drive cannot be watched. Choose folders on it.",
            Ok(Watching::OwnData) => "hiddengems keeps its own data in this folder.",
            Ok(Watching::Ignored) => "It is ignored. Stop ignoring it first.",
            Ok(_) => continue,
            Err(hiddengems::Error::Io(_)) => {
                "The folder could not be opened. It may have moved, or this app may not read it."
            }
            Err(error) => return Err(error.into()),
        };
        refused.push(Refused {
            name: crate::ingest::name(&path),
            message,
        });
    }
    app.following.start_again();
    Ok(refused)
}

/// Stops watching a folder, and takes its documents out of the library if asked to. The files
/// themselves are untouched.
#[tauri::command]
pub async fn unwatch_folder(
    app: State<'_, Arc<App>>,
    path: PathBuf,
    remove_documents: bool,
) -> UiResult<()> {
    unwatch(&app, &path, remove_documents).await
}

pub async fn unwatch(app: &Arc<App>, path: &Path, remove_documents: bool) -> UiResult<()> {
    // Otherwise the file being read right now would come in after the others have gone.
    let _turn = app.user_turn().await?;
    let engine = app.engine().await?;
    engine.unwatch_folder(path, remove_documents).await?;
    app.following.start_again();
    Ok(())
}

#[tauri::command]
pub fn check_folders(app: State<'_, Arc<App>>) {
    app.following.start_again();
}

/// The page of the system settings where someone can let this app read a folder.
#[tauri::command]
pub fn open_folder_permissions(handle: tauri::AppHandle) -> UiResult<()> {
    const FILES_AND_FOLDERS: &str =
        "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders";
    if !cfg!(target_os = "macos") {
        return Err(UiError::other("only macOS has this page"));
    }
    let opened = handle.opener().open_url(FILES_AND_FOLDERS, None::<&str>);
    opened.map_err(UiError::other)
}

/// Windows returns real paths in a form that people do not know.
pub(crate) fn shown(path: &Path) -> String {
    let path = path.display().to_string();
    match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_shown_as_people_know_them() {
        for (path, expected) in [
            ("/Users/ada/Documents", "/Users/ada/Documents"),
            (r"\\?\C:\Users\ada", r"C:\Users\ada"),
            (r"\\?\UNC\nas\papers", r"\\nas\papers"),
        ] {
            assert_eq!(shown(Path::new(path)), expected);
        }
    }
}
