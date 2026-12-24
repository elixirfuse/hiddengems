//! Ten small files and an app that uses the installed models with a throwaway library.

use std::path::PathBuf;
use std::sync::Arc;

use hiddengems_app::state::App;
use hiddengems_core::config::Config;

pub const FILES: [(&str, &str); 10] = [
    (
        "lease.txt",
        "Office lease. Either party may end this agreement by writing to the other three \
         months ahead. The deposit is two months of rent and is returned within 30 days.",
    ),
    (
        "pricing.md",
        "# Pilot\n\nPilot teams pay 18 dollars per seat each month. From April the list \
         price is 24 dollars per seat.",
    ),
    (
        "handbook.md",
        "# Time off\n\nEveryone gets 25 days of paid leave a year. Tell your manager two \
         weeks before you go. Unused days do not carry over.",
    ),
    (
        "support.csv",
        "theme,count\nLogin emails arrive late,41\nExport to PDF loses images,17\n",
    ),
    (
        "launch.md",
        "# Launch checklist\n\nFreeze the code on Monday. Send the press note on Wednesday. \
         Turn on sign-ups on Thursday morning.",
    ),
    (
        "sourdough.txt",
        "Feed the starter the night before. Mix flour, water and salt, rest four hours, \
         then bake in a covered pot at 240 degrees.",
    ),
    (
        "boiler.txt",
        "If the radiators stay cold, check that the pressure gauge reads between 1 and 1.5 \
         bar. Top it up with the valve under the boiler.",
    ),
    (
        "interviews.md",
        "# Interviews\n\nThree of five customers gave up during setup because they could not \
         find where to connect their calendar.",
    ),
    (
        "backup.md",
        "# Backups\n\nThe database is copied to a second region every night and each copy is \
         kept for 90 days.",
    ),
    (
        "ferien.txt",
        "Der Zug nach Hamburg fährt um 9:15 Uhr von Gleis 7. Die Plätze sind reserviert.",
    ),
];

/// Call once per process: it may set `HG_ORT_DYLIB`.
pub fn library() -> (tempfile::TempDir, PathBuf, Arc<App>) {
    let runtime = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/onnxruntime/libonnxruntime.dylib"
    );
    if std::env::var_os("HG_ORT_DYLIB").is_none() {
        // SAFETY: the only test in this process; nothing reads the environment yet.
        unsafe { std::env::set_var("HG_ORT_DYLIB", runtime) };
    }
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Documents");
    std::fs::create_dir(&folder).unwrap();
    for (name, text) in FILES {
        std::fs::write(folder.join(name), text).unwrap();
    }
    let installed = std::env::var_os("HG_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Config::default().models_dir());
    let mut config = Config {
        data_dir: dir.path().join("data"),
        models_dir_override: Some(installed),
        ..Config::default()
    };
    if let Ok(url) = std::env::var("HG_TEST_SPEECH_URL") {
        config.audio.asr.provider = "external".into();
        config.providers.external_speech.base_url = Some(url);
        config.providers.external_speech.model = Some("whisper-1".into());
    }
    let app = Arc::new(App::with_config(Ok(config)));
    (dir, folder, app)
}
