//! The shelf: files and meetings in one list, and the words inside any one of them.

use std::collections::HashMap;
use std::sync::Arc;

use hiddengems::meetings::{self, Names, has_several_speakers};
use hiddengems_core::contract::SourceType;
use hiddengems_core::store::{EventRow, SegmentRow, Store};
use serde::Serialize;
use tauri::State;
use tauri_plugin_opener::OpenerExt;

use crate::error::{UiError, UiResult, blocking};
use crate::passage::{self, Passage};
use crate::speakers::{self, Speaker};
use crate::state::App;

/// More meetings than anyone records; `recent_events` requires a limit.
pub const MAX_MEETINGS: u32 = 10_000;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    /// The document id citations use. A meeting not yet indexed uses its event id.
    pub id: String,
    /// Set for meetings.
    pub event_id: Option<String>,
    pub name: String,
    /// The folder of a file.
    pub place: Option<String>,
    /// ms epoch: when a file was added or a meeting started.
    pub at: i64,
    pub duration_ms: Option<i64>,
    /// False when search cannot reach its words (a scanned PDF, an unindexed meeting).
    pub searchable: bool,
}

#[tauri::command]
pub async fn library(app: State<'_, Arc<App>>) -> UiResult<Vec<Item>> {
    let app = Arc::clone(&app);
    blocking(move || {
        let recording = app.recording_event();
        items(&*app.store()?, recording.as_deref())
    })
    .await
}

pub fn items(store: &Store, recording: Option<&str>) -> UiResult<Vec<Item>> {
    let mut sources: HashMap<_, _> = store
        .list_sources()?
        .into_iter()
        .map(|source| (source.document_id.clone(), source))
        .collect();
    let mut items = Vec::with_capacity(sources.len());
    for event in store.recent_events(MAX_MEETINGS)? {
        // The meeting being recorded has its own place on screen.
        if recording == Some(event.event_id.as_str()) {
            continue;
        }
        let transcript = store
            .documents_of_event(&event.event_id)?
            .into_iter()
            .find(|id| {
                sources
                    .get(id)
                    .is_some_and(|source| source.source_type == SourceType::Transcript)
            });
        let indexed = transcript.as_ref().and_then(|id| sources.remove(id));
        items.push(Item {
            id: transcript.unwrap_or_else(|| event.event_id.clone()),
            duration_ms: duration(store, &event)?,
            searchable: indexed.is_some_and(|source| source.chunk_count > 0),
            event_id: Some(event.event_id),
            name: event.name,
            place: None,
            at: event.started_at,
        });
    }
    items.extend(sources.into_values().map(|source| {
        let path = std::path::Path::new(&source.source_link);
        // The file name, not a title found inside the file: people look for what they
        // saw in their folder.
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        Item {
            name: file_name
                .or(source.document_name)
                .unwrap_or_else(|| source.document_id.clone()),
            place: path.parent().map(|dir| dir.display().to_string()),
            id: source.document_id,
            event_id: None,
            at: source.indexed_at,
            duration_ms: None,
            searchable: source.chunk_count > 0,
        }
    }));
    items.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
    Ok(items)
}

fn duration(store: &Store, event: &EventRow) -> UiResult<Option<i64>> {
    if let Some(ended) = event.ended_at {
        return Ok(Some(ended - event.started_at));
    }
    // A recording cut short by a crash has no end; its last words are the best answer.
    let segments = store.segments_of(&event.event_id)?;
    Ok(segments.iter().map(|segment| segment.end_ms).max())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    start_ms: i64,
    text: String,
    /// Named only when a recording has more than one speaker.
    speaker: Option<String>,
    /// Part of the passage that was asked for.
    hit: bool,
}

/// Lines of the passage `wanted` are hits; `marks` narrow those to the ones that matter.
pub fn lines(
    segments: &[SegmentRow],
    names: &Names,
    wanted: Option<&str>,
    marks: &[String],
) -> Vec<Line> {
    let several = has_several_speakers(segments);
    let wanted = wanted.map(passage::squeeze);
    let mut lines: Vec<Line> = segments
        .iter()
        .filter(|segment| !segment.text.trim().is_empty())
        .map(|segment| Line {
            start_ms: segment.start_ms,
            text: segment.text.trim().to_owned(),
            speaker: names.of(segment).filter(|_| several).map(str::to_owned),
            hit: wanted
                .as_ref()
                .is_some_and(|wanted| overlaps(wanted, &passage::squeeze(&segment.text))),
        })
        .collect();
    let marks: Vec<String> = marks.iter().map(|mark| passage::squeeze(mark)).collect();
    let marked = |line: &Line| {
        let text = passage::squeeze(&line.text);
        line.hit && marks.iter().any(|mark| overlaps(mark, &text))
    };
    // Without a line that carries a mark, the whole passage is still true.
    if lines.iter().any(marked) {
        for line in &mut lines {
            line.hit = marked(line);
        }
    }
    lines
}

/// A passage usually spans whole lines, but a long line can be split between two.
fn overlaps(wanted: &str, line: &str) -> bool {
    !wanted.is_empty() && (wanted.contains(line) || line.contains(wanted))
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Opened {
    File {
        passage: Passage,
        exists: bool,
    },
    Meeting {
        lines: Vec<Line>,
        speakers: Vec<Speaker>,
    },
}

/// What an item says, positioned at the passage `wanted`, with `marks` highlighted in it.
#[tauri::command]
pub async fn open_item(
    app: State<'_, Arc<App>>,
    id: String,
    event_id: Option<String>,
    wanted: Option<String>,
    marks: Vec<String>,
) -> UiResult<Opened> {
    let app = Arc::clone(&app);
    blocking(move || {
        let store = app.store()?;
        if let Some(event_id) = event_id {
            let segments = store.segments_of(&event_id)?;
            let names = speakers::names(&store, &event_id)?;
            return Ok(Opened::Meeting {
                lines: lines(&segments, &names, wanted.as_deref(), &marks),
                speakers: speakers::of_meeting(&store, &*app.config()?, &event_id)?,
            });
        }
        let source = store
            .source(&id)?
            .ok_or_else(|| UiError::new("missing", "This file is no longer in the library."))?;
        Ok(Opened::File {
            exists: std::path::Path::new(&source.record.source_link).exists(),
            passage: passage::around(&source.record.content, wanted.as_deref(), &marks),
        })
    })
    .await
}

/// The pages of a PDF that search does not find, because they are scans that nothing has read.
/// Apart from [`open_item`], because it reads the whole file again.
#[tauri::command]
pub async fn unread_pages(app: State<'_, Arc<App>>, id: String) -> UiResult<Vec<usize>> {
    Ok(app.engine().await?.unread_pages(&id).await?)
}

/// Opens the original in its own app, or shows it in its folder. The path comes from the
/// library, never from the page, so page content cannot open arbitrary files.
#[tauri::command]
pub async fn open_original(
    handle: tauri::AppHandle,
    app: State<'_, Arc<App>>,
    id: String,
    in_folder: bool,
) -> UiResult<()> {
    let app = Arc::clone(&app);
    blocking(move || {
        let source = app
            .store()?
            .source(&id)?
            .ok_or_else(|| UiError::new("missing", "This file is no longer in the library."))?;
        if source.record.source_type == SourceType::Transcript {
            return Err(UiError::new(
                "invalid",
                "Meetings do not have a separate file to open.",
            ));
        }
        let path = source.record.source_link;
        if !std::path::Path::new(&path).is_absolute() || !std::path::Path::new(&path).is_file() {
            return Err(UiError::new(
                "missing",
                format!("The file has moved or been deleted. It was at {path}"),
            ));
        }
        let opener = handle.opener();
        // `hgem` can add scripts to the library, and opening one can run it.
        if in_folder || !hiddengems::folders::is_document(std::path::Path::new(&path)) {
            opener.reveal_item_in_dir(path).map_err(UiError::other)
        } else {
            opener.open_path(path, None::<&str>).map_err(UiError::other)
        }
    })
    .await
}

/// Takes a file out of the library (the file itself is untouched), or deletes a meeting
/// with its transcript (there is no other copy; the page asks first).
#[tauri::command]
pub async fn remove_item(
    app: State<'_, Arc<App>>,
    id: String,
    event_id: Option<String>,
) -> UiResult<()> {
    remove(&app, id, event_id).await
}

pub async fn remove(app: &Arc<App>, id: String, event_id: Option<String>) -> UiResult<()> {
    let _turn = app.user_turn().await?;
    let app = Arc::clone(app);
    blocking(move || {
        let store = app.store()?;
        if let Some(event_id) = event_id {
            if app.recording_event().as_deref() == Some(event_id.as_str()) {
                return Err(UiError::new(
                    "busy",
                    "Stop the recording before deleting it.",
                ));
            }
            // The transcript would come back when the saving ends.
            if app.is_unsaved(&event_id) {
                return Err(UiError::new(
                    "busy",
                    "This meeting is still being saved. Try again in a moment.",
                ));
            }
            meetings::delete_meeting(&store, &*app.config()?, &event_id)?;
        } else {
            // Marked, so that a watched folder does not bring it back.
            store.remove_document(&id)?;
        }
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests;
