//! Without a loadable ONNX Runtime, `hgem` must say so and exit 1: `ort` panics when it
//! looks for the library itself, which also left the model reserved for good.

use std::process::Command;

#[test]
fn a_missing_onnx_runtime_is_an_error_and_leaves_no_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let model = models.join("embeddinggemma-2-onnx");
    std::fs::create_dir_all(&model).unwrap();
    std::fs::write(model.join("model.onnx"), "placed by hand").unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    for key in [
        "RUST_LOG",
        "HG_EMBED_DUMMY",
        "HG_ORT_DYLIB",
        "HG_TEST_MODEL_DIR",
    ] {
        command.env_remove(key);
    }
    let output = command
        .env("HG_DATA_DIR", dir.path())
        .env("ORT_DYLIB_PATH", dir.path().join("no-such-runtime"))
        .args(["--offline", "search", "x"])
        .output()
        .unwrap();

    let shown = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{shown}");
    assert!(shown.contains("no-such-runtime"), "{shown}");
    assert!(shown.contains("HG_ORT_DYLIB"), "{shown}");
    let manifest = std::fs::read_to_string(models.join("manifest.json")).unwrap_or_default();
    assert!(!manifest.contains("\"index\""), "{manifest}");
    assert!(model.join("model.onnx").is_file());
}
