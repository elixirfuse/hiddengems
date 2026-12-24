//! Makes finished meetings searchable.
//!
//! The core does not index transcripts yet (AUD-7). When it does, this module goes away.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use hiddengems::{IndexStatus, meetings};
use serde::Serialize;
use tauri::State;

use crate::error::{UiError, UiResult, blocking};
use crate::library;
use crate::state::{App, UserTurn};

#[tauri::command]
pub async fn catch_up_meetings(app: State<'_, Arc<App>>) -> UiResult<Waiting> {
    catch_up(&app).await
}

#[tauri::command]
pub async fn index_waiting_meetings(app: State<'_, Arc<App>>) -> UiResult<Waiting> {
    index_waiting(&app).await
}

/// Transcribes speech that has no text yet and works out who spoke. Apart from
/// [`index_waiting`], because that waits for an import, and this can be shown before.
pub async fn catch_up(app: &Arc<App>) -> UiResult<Waiting> {
    let (more_words, problem) = match crate::recover::unfinished_meetings(app).await {
        Ok(added) => (added, None),
        Err(error) => (0, Some(error)),
    };
    let (speakers, no_speakers) = match crate::speakers::work_out(app).await {
        Ok(changed) => (changed, None),
        Err(error) => (0, Some(error)),
    };
    // The page reads the library again if anything was added.
    Ok(Waiting {
        added: more_words.max(speakers),
        problem: problem.or(no_speakers),
    })
}

/// Indexes meetings that have words but no searchable transcript: recorded before the search
/// model arrived, cut short by a crash, or with speakers that got a name.
pub async fn index_waiting(app: &Arc<App>) -> UiResult<Waiting> {
    if !crate::setup::search_ready(&*app.config()?, app.options()) {
        return Ok(Waiting::default());
    }
    let Some(_turn) = next_turn(app).await else {
        return Ok(Waiting::default());
    };
    let waiting = {
        let app = Arc::clone(app);
        blocking(move || {
            let store = app.store()?;
            let mut waiting = Vec::new();
            for event in store.recent_events(library::MAX_MEETINGS)? {
                if !app.is_unsaved(&event.event_id)
                    && meetings::transcript_document(&store, &event.event_id)?.is_none()
                {
                    waiting.push(event.event_id);
                }
            }
            Ok(waiting)
        })
        .await?
    };
    Ok(index_each(waiting, |id| async move { index_meeting(app, &id).await }).await)
}

/// Waits for an import, or for another run of this: what that run does not know yet, such as a
/// name given a moment ago, would else wait for the next launch. `None` when the app quits, or
/// when someone waits already, who will look for all meetings after this.
async fn next_turn(app: &App) -> Option<UserTurn<'_>> {
    let _next = app.index_next.try_lock().ok()?;
    while !app.quitting.load(Ordering::SeqCst) {
        if let Ok(turn) = app.user_turn().await {
            return Some(turn);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    None
}

#[derive(Debug, Default, Serialize)]
pub struct Waiting {
    pub added: usize,
    /// The first thing that went wrong. Meetings after it were still tried.
    pub problem: Option<UiError>,
}

/// One meeting that cannot be indexed must not keep the later ones from being found.
async fn index_each<F: Future<Output = UiResult<bool>>>(
    waiting: Vec<String>,
    index: impl Fn(String) -> F,
) -> Waiting {
    let mut result = Waiting::default();
    for event_id in waiting {
        match index(event_id).await {
            Ok(added) => result.added += usize::from(added),
            Err(error) => {
                // These would only happen again, each time after a wait.
                let same_for_all = ["needs_search", "other_model", "unreachable", "config"];
                let stop = same_for_all.contains(&error.kind);
                result.problem.get_or_insert(error);
                if stop {
                    break;
                }
            }
        }
    }
    result
}

/// Puts a finished transcript in the search index. False when nobody said anything.
pub async fn index_meeting(app: &Arc<App>, event_id: &str) -> UiResult<bool> {
    let _saving = app.begin_saving(event_id);
    let status = app.search_engine().await?.index_meeting(event_id).await?;
    if let Some(IndexStatus::Failed { message }) = status {
        return Err(UiError::new("index", message));
    }
    Ok(status.is_some())
}

#[cfg(test)]
mod tests {
    use hiddengems::{Config, EngineOptions};
    use hiddengems_core::store::{EventRow, SegmentRow};
    use tokio::time::timeout;

    use super::*;

    const EVENT: &str = "meeting-1";
    const SOON: Duration = Duration::from_secs(20);

    /// With one meeting that is not indexed.
    fn app(dir: &std::path::Path) -> Arc<App> {
        let config = Config {
            data_dir: dir.to_owned(),
            ..Config::default()
        };
        let options = EngineOptions {
            fake_search_model: true,
            ..EngineOptions::default()
        };
        let app = Arc::new(App::new(Ok(config), options));
        let store = app.store().unwrap();
        store
            .upsert_event(&EventRow {
                event_id: EVENT.into(),
                name: "Standup".into(),
                started_at: 1_000,
                ended_at: None,
                attendees: Vec::new(),
            })
            .unwrap();
        store
            .insert_segment(&SegmentRow {
                id: None,
                event_id: EVENT.into(),
                channel: "Microphone".into(),
                start_ms: 0,
                end_ms: 900,
                text: "We ship on Friday.".into(),
                speaker: "Microphone".into(),
                confidence: None,
            })
            .unwrap();
        app
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_name_given_during_an_import_is_indexed_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        let import = app.user_turn().await.unwrap();
        let first = tokio::spawn({
            let app = Arc::clone(&app);
            async move { index_waiting(&app).await }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!first.is_finished(), "it has not looked yet");
        // The one that waits looks for all of them.
        let second = timeout(SOON, index_waiting(&app)).await.unwrap().unwrap();
        assert_eq!(second.added, 0);
        drop(import);
        let first = timeout(SOON, first).await.unwrap().unwrap().unwrap();
        assert_eq!(first.added, 1);
        let store = app.store().unwrap();
        let document = meetings::transcript_document(&store, EVENT).unwrap();
        assert!(document.is_some());
        // Done, so the next one looks again.
        meetings::leave_index(&store, EVENT).unwrap();
        assert_eq!(index_waiting(&app).await.unwrap().added, 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn quitting_ends_the_wait_for_an_import() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path());
        let _import = app.user_turn().await.unwrap();
        app.quitting.store(true, Ordering::SeqCst);
        let waiting = timeout(SOON, index_waiting(&app)).await.unwrap();
        assert_eq!(waiting.unwrap().added, 0);
    }

    async fn run(kind: &'static str) -> (usize, Option<&'static str>) {
        let waiting = ["bad", "good", "silent"].map(str::to_owned).to_vec();
        let result = index_each(waiting, |id| async move {
            match &*id {
                "bad" => Err(UiError::new(kind, "")),
                id => Ok(id == "good"),
            }
        })
        .await;
        (result.added, result.problem.map(|error| error.kind))
    }

    #[tokio::test]
    async fn one_bad_meeting_does_not_hold_up_the_others() {
        assert_eq!(run("index").await, (1, Some("index")));
        assert_eq!(run("unreachable").await, (0, Some("unreachable")));
    }
}
