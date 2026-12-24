//! Quitting without losing the end of a meeting, and without leaving a model behind.
//!
//! Closing the window, or Quit in the menu, asks first (`ExitRequested`): the app finishes
//! the meeting and then quits. macOS does not ask for Quit in the Dock or a logout, it only
//! says that the app is ending (`Exit`), so the meeting has to be finished right there. Every
//! way of quitting ends with `Exit`, and every wait has a limit: the app always quits.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tauri::{AppHandle, Manager, RunEvent};

use crate::record;
use crate::state::{App, MeetingSlot};

/// How long the system's own quit may be held up. Enough for the last sentence. The next
/// launch transcribes the audio of the rest and indexes the meeting.
const LAST_CHANCE: Duration = Duration::from_secs(10);

/// How long the answer model may hold up quitting. It is usually gone at once.
const FREEING: Duration = Duration::from_secs(5);

pub fn on_run_event(handle: &AppHandle, event: RunEvent) {
    match event {
        RunEvent::ExitRequested { api, .. } => {
            let app = Arc::clone(&handle.state::<Arc<App>>());
            match on_request(&app) {
                Request::Allow => {}
                Request::Hold => api.prevent_exit(),
                Request::HoldAndFinish => {
                    api.prevent_exit();
                    finish_and_exit(handle, app);
                }
            }
        }
        RunEvent::Exit => {
            let app = Arc::clone(&handle.state::<Arc<App>>());
            tauri::async_runtime::block_on(shut_down(&app, LAST_CHANCE, FREEING));
        }
        _ => {}
    }
}

#[derive(Debug, PartialEq)]
enum Request {
    Allow,
    /// The meetings are being finished already, and the app exits after that.
    Hold,
    HoldAndFinish,
}

/// What to do when someone asks the app to quit. Also asked by our own `exit` at the end of
/// [`finish_and_exit`], which must get through even if a meeting is still not saved.
fn on_request(app: &App) -> Request {
    if app.waited.load(Ordering::SeqCst) || !app.has_unsaved_meeting() {
        Request::Allow
    } else if app.quitting.swap(true, Ordering::SeqCst) {
        Request::Hold
    } else {
        Request::HoldAndFinish
    }
}

fn finish_and_exit(handle: &AppHandle, app: Arc<App>) {
    // Shows that quitting has begun. Saving can take a while.
    for window in handle.webview_windows().values() {
        let _ = window.hide();
    }
    let handle = handle.clone();
    tauri::async_runtime::spawn(async move {
        finish_in_time(&app, LAST_CHANCE).await;
        handle.exit(0);
    });
}

/// The last thing before the process exits.
pub async fn shut_down(app: &Arc<App>, last_chance: Duration, freeing: Duration) {
    // Transcribing older audio stops after the segment it is at.
    app.quitting.store(true, Ordering::SeqCst);
    finish_in_time(app, last_chance).await;
    if tokio::time::timeout(freeing, app.free_answer_model())
        .await
        .is_err()
    {
        tracing::warn!("quit while the answer model was still in use");
    }
}

/// [`finish_meetings`] with a limit. Waits only once.
async fn finish_in_time(app: &Arc<App>, limit: Duration) {
    if !app.waited.load(Ordering::SeqCst)
        && tokio::time::timeout(limit, finish_meetings(app))
            .await
            .is_err()
    {
        tracing::error!("quit before the meeting was completely saved");
    }
    app.waited.store(true, Ordering::SeqCst);
}

/// Ends the recording and waits for it, and for a meeting that was stopped just before.
/// Skips search indexing so shutdown finishes quickly; the next launch indexes waiting meetings.
pub async fn finish_meetings(app: &Arc<App>) {
    while app.has_unsaved_meeting() {
        if let Err(error) = record::finish_without_indexing(app).await {
            tracing::error!("finishing the meeting: {}", error.message);
        }
        app.all_saved().await;
        // A meeting that is just starting can only be stopped when it has started.
        if matches!(*app.active(), MeetingSlot::Starting) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// The menu entry, in the app's menu and in that of the menu bar item.
pub const QUIT: &str = "quit";

/// Tauri's standard menu with a Quit of our own. The standard one ends the app without
/// asking, so Command-Q would cut off a meeting.
#[cfg(target_os = "macos")]
pub fn menu(handle: &AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, MenuItem};

    let menu = Menu::default(handle)?;
    if let Some(app_menu) = menu.items()?.first().and_then(|item| item.as_submenu())
        // Quit is last in the app menu, where macOS wants it.
        && let Some(last) = app_menu.items()?.len().checked_sub(1)
        && let Some(standard) = app_menu.remove_at(last)?
    {
        let label = match standard.as_predefined_menuitem() {
            Some(item) => item.text()?,
            None => format!("Quit {}", handle.package_info().name),
        };
        app_menu.append(&MenuItem::with_id(
            handle,
            QUIT,
            label,
            true,
            Some("Cmd+Q"),
        )?)?;
    }
    Ok(menu)
}

pub fn on_menu_event(handle: &AppHandle, event: tauri::menu::MenuEvent) {
    if event.id() == QUIT {
        handle.exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Duration = Duration::from_millis(50);

    fn app() -> Arc<App> {
        Arc::new(App::with_config(Err("not needed".into())))
    }

    /// The app hid its windows and then never quit when the meeting took longer than the limit.
    #[tokio::test]
    async fn quitting_goes_on_when_a_meeting_is_not_saved_in_time() {
        let app = app();
        assert_eq!(on_request(&app), Request::Allow);
        let _saving = app.begin_saving("m-1");
        assert_eq!(on_request(&app), Request::HoldAndFinish);
        assert_eq!(on_request(&app), Request::Hold);
        finish_in_time(&app, SHORT).await;
        assert!(app.has_unsaved_meeting());
        assert_eq!(on_request(&app), Request::Allow);

        // The rest of quitting does not wait a second time.
        let long = Duration::from_secs(600);
        let rest = tokio::time::timeout(SHORT * 100, shut_down(&app, long, long));
        rest.await.expect("quits");
    }

    /// While the speech model loads there is nothing to stop yet, and asking all the time kept
    /// a processor core busy.
    #[tokio::test]
    async fn a_meeting_that_is_starting_is_waited_for_without_spinning() {
        let app = app();
        assert!(app.try_begin_starting());
        let finishing = finish_meetings(&app);
        tokio::pin!(finishing);
        let mut polls = 0;
        let counted = std::future::poll_fn(|context| {
            polls += 1;
            finishing.as_mut().poll(context)
        });
        assert!(tokio::time::timeout(SHORT * 4, counted).await.is_err());
        assert!(polls < 20, "polled {polls} times");
        app.cancel_starting();
        tokio::time::timeout(SHORT * 100, finishing).await.unwrap();
    }
}
