fn main() {
    // The app runs from macOS 13.4 on, but recording system sound uses functions that came
    // with 14.2. Linked normally, a missing one stops the whole app from starting.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-weak_framework,CoreAudio");
    }
    tauri_build::build()
}
