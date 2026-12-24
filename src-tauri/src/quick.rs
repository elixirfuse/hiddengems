//! The item in the menu bar (the notification area on Windows) and the small search window
//! below it. The window exists only while it is used: with a hidden one, closing the main window
//! would no longer quit the app.

use std::sync::{Mutex, PoisonError};
#[cfg(any(target_os = "macos", windows))]
use std::time::Duration;
use std::time::Instant;

use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};

use crate::error::{UiError, UiResult};

const LABEL: &str = "quick";
const MAIN: &str = "main";

/// When it lost the focus.
static CLOSED: Mutex<Option<Instant>> = Mutex::new(None);

#[cfg(any(target_os = "macos", windows))]
fn closed_just_now() -> bool {
    let closed = CLOSED.lock().unwrap_or_else(PoisonError::into_inner);
    closed.is_some_and(|at| at.elapsed() < Duration::from_millis(500))
}

/// Opens what was chosen in the main window. The page there knows what is in `handed`.
#[tauri::command]
pub fn hand_over(handle: AppHandle, handed: Value) -> UiResult<()> {
    let sent = handle.emit_to(MAIN, "handed", handed);
    sent.map_err(UiError::other)?;
    show_main(&handle);
    close(&handle);
    Ok(())
}

#[tauri::command]
pub fn close_quick(handle: AppHandle) {
    close(&handle);
}

fn show_main(handle: &AppHandle) {
    if let Some(window) = handle.get_webview_window(MAIN) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn close(handle: &AppHandle) {
    if let Some(window) = handle.get_webview_window(LABEL) {
        let _ = window.destroy();
    }
}

/// It goes away as soon as something else is clicked, and with the main window.
pub fn on_run_event(handle: &AppHandle, event: &RunEvent) {
    let RunEvent::WindowEvent { label, event, .. } = event else {
        return;
    };
    let left = label == LABEL && matches!(event, WindowEvent::Focused(false));
    if left {
        *CLOSED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    }
    if left || (label == MAIN && matches!(event, WindowEvent::Destroyed)) {
        close(handle);
    }
}

#[cfg(any(target_os = "macos", windows))]
pub use item::show_item;

#[cfg(any(target_os = "macos", windows))]
mod item {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use tauri::{
        AppHandle, LogicalPosition, Manager, PhysicalPosition, PhysicalSize, Position, Rect,
        WebviewUrl, WebviewWindowBuilder,
    };

    use super::{LABEL, close, closed_just_now, show_main};
    use crate::quit::QUIT;

    const OPEN: &str = "open";
    const WIDTH: f64 = 440.0;
    const HEIGHT: f64 = 330.0;
    const GAP: f64 = 6.0;

    pub fn show_item(handle: &AppHandle) -> tauri::Result<()> {
        let name = &handle.package_info().name;
        let entry = |id, label: String| MenuItem::with_id(handle, id, label, true, None::<&str>);
        let menu = Menu::with_items(
            handle,
            &[
                &entry(OPEN, format!("Open {name}"))?,
                &entry(QUIT, format!("Quit {name}"))?,
            ],
        )?;
        let item = TrayIconBuilder::new()
            .tooltip(format!("Search with {name}"))
            .menu(&menu)
            .show_menu_on_left_click(false)
            // `quit::on_menu_event` hears of Quit too.
            .on_menu_event(|handle, event| {
                if event.id() == OPEN {
                    show_main(handle);
                }
            });
        let item = if cfg!(target_os = "macos") {
            item.icon_templated(tauri::include_image!("icons/tray.png"))
        } else {
            match handle.default_window_icon() {
                Some(icon) => item.icon(icon.clone()),
                None => item,
            }
        };
        item.on_tray_icon_event(|item, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } = event
            {
                toggle(item.app_handle(), rect);
            }
        })
        .build(handle)?;
        Ok(())
    }

    fn toggle(handle: &AppHandle, item: Rect) {
        // The click takes the focus from an open window, which can have closed it already.
        if handle.get_webview_window(LABEL).is_some() || closed_just_now() {
            close(handle);
        } else if let Err(error) = open(handle, item) {
            tracing::warn!("the search window did not open: {error}");
        }
    }

    fn open(handle: &AppHandle, item: Rect) -> tauri::Result<()> {
        let window = WebviewWindowBuilder::new(handle, LABEL, WebviewUrl::App("index.html".into()))
            .title(&handle.package_info().name)
            .inner_size(WIDTH, HEIGHT)
            .resizable(false)
            .decorations(false)
            .always_on_top(true)
            .visible_on_all_workspaces(true)
            .skip_taskbar(true)
            .visible(false)
            .build()?;
        if let Some(at) = below(handle, item)? {
            window.set_position(at)?;
        }
        window.show()?;
        window.set_focus()
    }

    /// Where the window goes for this item. None when its screen is not known.
    fn below(handle: &AppHandle, item: Rect) -> tauri::Result<Option<Position>> {
        let at: PhysicalPosition<f64> = item.position.to_physical(1.0);
        let size: PhysicalSize<f64> = item.size.to_physical(1.0);
        if !cfg!(target_os = "macos") {
            let middle = at.x + size.width / 2.0;
            let screen = handle.monitor_from_point(middle, at.y)?;
            return Ok(screen.map(|screen| {
                let (corner, extent) = (screen.position().cast(), screen.size().cast());
                place(at, size, corner, extent, screen.scale_factor()).into()
            }));
        }
        // macOS measures all screens together in points. Pixels are points times the scale of a
        // screen, so with two scales they do not say which screen is meant. The pointer does:
        // it is on the item, and always in pixels of the main screen.
        let main = handle
            .primary_monitor()?
            .map_or(1.0, |main| main.scale_factor());
        let pointer = handle.cursor_position()?.to_logical::<f64>(main);
        let screen = handle.monitor_from_point(pointer.x, pointer.y)?;
        Ok(screen.map(|screen| {
            let scale = screen.scale_factor();
            let points =
                |at: PhysicalPosition<f64>| PhysicalPosition::new(at.x / scale, at.y / scale);
            let extent =
                |of: PhysicalSize<f64>| PhysicalSize::new(of.width / scale, of.height / scale);
            let (corner, screen) = (
                points(screen.position().cast()),
                extent(screen.size().cast()),
            );
            let at = place(points(at), extent(size), corner, screen, 1.0);
            LogicalPosition::new(at.x, at.y).into()
        }))
    }

    /// Centered on the item, below it, or above it where the bar is at the bottom.
    fn place(
        at: PhysicalPosition<f64>,
        item: PhysicalSize<f64>,
        corner: PhysicalPosition<f64>,
        screen: PhysicalSize<f64>,
        scale: f64,
    ) -> PhysicalPosition<f64> {
        let (width, height, gap) = (WIDTH * scale, HEIGHT * scale, GAP * scale);
        let first = corner.x + gap;
        let last = corner.x + screen.width - width - gap;
        let x = (at.x + item.width / 2.0 - width / 2.0).clamp(first, last.max(first));
        let below = at.y + item.height + gap;
        let y = if below + height > corner.y + screen.height {
            at.y - gap - height
        } else {
            below
        };
        PhysicalPosition::new(x, y)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_window_stays_on_the_screen_of_the_item() {
            let screen = PhysicalSize::new(3000.0, 2000.0);
            let item = PhysicalSize::new(60.0, 48.0);
            let at = |x, y| PhysicalPosition::new(x, y);
            let menu_bar = place(at(1500.0, 0.0), item, at(0.0, 0.0), screen, 2.0);
            assert_eq!(menu_bar, at(1530.0 - 440.0, 60.0));
            let corner = place(at(5950.0, 0.0), item, at(3000.0, 0.0), screen, 2.0);
            assert_eq!(corner.x, 6000.0 - 880.0 - 12.0);
            let task_bar = place(at(1500.0, 1950.0), item, at(0.0, 0.0), screen, 2.0);
            assert_eq!(task_bar.y, 1950.0 - 12.0 - 660.0);
        }

        #[test]
        fn a_screen_above_the_main_one_is_measured_from_its_own_corner() {
            let at = |x, y| PhysicalPosition::new(x, y);
            let (item, screen) = (
                PhysicalSize::new(30.0, 24.0),
                PhysicalSize::new(5120.0, 1440.0),
            );
            let found = place(at(2700.0, -1440.0), item, at(-1761.0, -1440.0), screen, 1.0);
            assert_eq!(found, at(2495.0, -1410.0));
        }
    }
}
