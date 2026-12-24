//! The hiddengems desktop app: a window over the same library `hgem` uses.

// The public ones are what `tests/` drives.
pub mod ask;
pub mod error;
pub mod folders;
pub mod follow;
pub mod ignored;
pub mod ingest;
pub mod library;
pub mod notes;
mod passage;
mod quick;
pub mod quit;
pub mod record;
mod recover;
pub mod settings;
pub mod setup;
pub mod space;
pub mod speakers;
pub mod state;
pub mod transcriber;
pub mod transcript;
pub mod translate;
pub mod work;

use std::sync::Arc;

use hiddengems::EngineOptions;
use tauri::{Emitter, Manager, RunEvent, WindowEvent};

use state::App;

pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.menu(quit::menu);
    builder
        .on_menu_event(quit::on_menu_event)
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let state = Arc::new(App::load(engine_options(app)));
            app.manage(Arc::clone(&state));
            #[cfg(any(target_os = "macos", windows))]
            quick::show_item(app.handle())?;
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(follow::run(state, move |library_changed| {
                // Without a page there is nobody to tell.
                let _ = handle.emit("folders", library_changed);
            }));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ask::ask,
            ask::search,
            ask::stop_answer,
            folders::check_folders,
            folders::folders,
            folders::open_folder_permissions,
            folders::suggested_folders,
            folders::unwatch_folder,
            folders::watch_folders,
            ignored::ignore,
            ignored::ignore_preview,
            ignored::ignored,
            ignored::stop_ignoring,
            ingest::add_paths,
            ingest::stop_import,
            library::library,
            library::open_item,
            library::open_original,
            library::remove_item,
            library::unread_pages,
            notes::complete_notes,
            notes::meeting_notes,
            notes::save_notes,
            transcript::catch_up_meetings,
            transcript::index_waiting_meetings,
            quick::close_quick,
            quick::hand_over,
            record::pause_meeting,
            record::recording,
            record::rename_meeting,
            record::start_meeting,
            record::stop_meeting,
            settings::rebuild_search,
            settings::save_settings,
            settings::server_models,
            settings::settings,
            speakers::choose_remembering,
            speakers::forget_speaker,
            speakers::forget_voices,
            speakers::name_speaker,
            speakers::remembering,
            speakers::split_speaker,
            speakers::voice_sample,
            setup::download_part,
            setup::setup_status,
            setup::stop_download,
            space::delete_part,
            space::free_space,
            space::space,
            translate::stop_writing,
            translate::translate_item,
            work::work,
        ])
        .build(tauri::generate_context!())
        .expect("the bundled app configuration is valid")
        .run(|handle, event| {
            if let RunEvent::WindowEvent {
                event: WindowEvent::Focused(true),
                ..
            } = &event
            {
                handle.state::<Arc<App>>().following.window_focused();
            }
            quick::on_run_event(handle, &event);
            quit::on_run_event(handle, event);
        });
}

/// Uses the ONNX Runtime shipped inside the app, so nothing has to be installed first. An
/// explicit `HG_ORT_DYLIB` wins.
fn engine_options(app: &tauri::App) -> EngineOptions {
    let mut options = EngineOptions::from_env();
    let file = if cfg!(target_os = "macos") {
        "libonnxruntime.dylib"
    } else if cfg!(windows) {
        "onnxruntime.dll"
    } else {
        "libonnxruntime.so"
    };
    let bundled = app
        .path()
        .resource_dir()
        .map(|dir| dir.join("onnxruntime").join(file));
    if options.onnx_runtime.is_none()
        && let Ok(path) = bundled
        && path.is_file()
    {
        options.onnx_runtime = Some(path);
    }
    options
}
