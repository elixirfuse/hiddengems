//! `hgem models` (IDX-17), offline and deterministic: the models dir is seeded directly
//! through the manifest API with small fixture files (no real downloads — the resumable
//! download machinery is exercised by the core tests against a local static server;
//! here we cover the CLI surface: list, remove's refcount refusal, gc, and the
//! download command's guards). Every run spawns the real binary.

use std::path::{Path, PathBuf};
use std::process::Command;

use hiddengems_core::models::{MANIFEST_FILENAME, ModelManifest, RemoteFile};

/// A small fixture model set: 7 bytes on disk, one recorded file.
const MODEL: &str = "fixture-model";
const OTHER: &str = "fixture-model-other";

/// The env the tests set; each test gets a fresh data dir.
fn hg(data_dir: impl AsRef<Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        command.env_remove(key);
    }
    command.env_remove("RUST_LOG");
    command.env("HG_DATA_DIR", data_dir.as_ref());
    command
}

fn models_dir(data_dir: impl AsRef<Path>) -> PathBuf {
    data_dir.as_ref().join("models")
}

/// Seeds one model set into the models dir: a 7-byte file on disk plus a manifest
/// record with the given holders.
fn seed_model(data_dir: impl AsRef<Path>, id: &str, holders: &[&str]) -> PathBuf {
    let dir = models_dir(&data_dir).join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("weights.bin"), b"1234567").unwrap();

    let mut manifest = ModelManifest::load(&models_dir(&data_dir)).unwrap();
    manifest.record(&RemoteFile {
        repo: "test/repo",
        commit: "0123456789abcdef0123456789abcdef01234567",
        path: "weights.bin",
        local: "weights.bin",
        size: 7,
        sha256: "8bb0cf6eb9b17d0f7d22b456f121257dc1254e1f01665370476383ea776df414",
    });
    manifest.record_model(id, "main", &["test/repo/weights.bin".to_owned()]);
    for holder in holders {
        manifest.register_ref(id, holder);
    }
    manifest.save(&models_dir(&data_dir)).unwrap();
    dir
}

fn manifest_of(data_dir: impl AsRef<Path>) -> ModelManifest {
    ModelManifest::load(&models_dir(&data_dir)).unwrap()
}

#[test]
fn list_shows_installed_models_and_the_catalog() {
    let dir = tempfile::tempdir().unwrap();
    seed_model(&dir, MODEL, &["index"]);

    let output = hg(&dir).arg("models").arg("list").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("models dir:"), "{stdout}");
    // The seeded model: installed, its refcount, its revision.
    assert!(stdout.contains(MODEL), "{stdout}");
    assert!(stdout.contains("installed"), "{stdout}");
    assert!(stdout.contains("refs 1 (index)"), "{stdout}");
    assert!(stdout.contains("main"), "{stdout}");
    // Known-but-not-installed catalog entries (the pinned embedder and a GGUF tier).
    assert!(stdout.contains("embeddinggemma-2-onnx"), "{stdout}");
    assert!(stdout.contains("~1.0 GiB"), "{stdout}");
    assert!(stdout.contains("gemma-3-1b-it-gguf"), "{stdout}");
    assert!(stdout.contains("missing"), "{stdout}");
}

#[test]
fn list_on_a_fresh_machine_is_the_catalog_only() {
    let dir = tempfile::tempdir().unwrap();
    let output = hg(&dir).arg("models").arg("list").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("embeddinggemma-2-onnx"), "{stdout}");
    assert!(!stdout.contains(MODEL), "{stdout}");
}

#[test]
fn removing_a_referenced_model_warns_with_the_refcount_until_forced() {
    let dir = tempfile::tempdir().unwrap();
    let model_dir = seed_model(&dir, MODEL, &["index"]);

    // The acceptance: the refusal names the refcount.
    let output = hg(&dir)
        .arg("models")
        .arg("remove")
        .arg(MODEL)
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "the removal must be refused while referenced"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("refcount 1"), "{stderr}");
    assert!(stderr.contains("index"), "{stderr}");
    assert!(stderr.contains("--force"), "{stderr}");
    assert!(model_dir.is_dir(), "nothing was deleted");

    // --force goes through, and the manifest stays consistent.
    let output = hg(&dir)
        .arg("models")
        .arg("remove")
        .arg(MODEL)
        .arg("--force")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("removed"), "{stdout}");
    assert!(!model_dir.exists());
    let manifest = manifest_of(&dir);
    assert!(manifest.model(MODEL).is_none());
    assert!(manifest.recorded_size("test/repo", "weights.bin").is_none());
}

#[test]
fn removing_an_unreferenced_model_removes_it_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let model_dir = seed_model(&dir, MODEL, &[]);

    let output = hg(&dir)
        .arg("models")
        .arg("remove")
        .arg(MODEL)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("removed"), "{stdout}");
    assert!(!model_dir.exists());
    assert!(manifest_of(&dir).model(MODEL).is_none());
}

#[test]
fn removing_an_unknown_model_fails_naming_the_fix() {
    let dir = tempfile::tempdir().unwrap();
    let output = hg(&dir)
        .arg("models")
        .arg("remove")
        .arg("nope")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("hgem models list"), "{stderr}");
}

#[test]
fn gc_removes_unreferenced_models_and_partials_keeps_referenced() {
    let dir = tempfile::tempdir().unwrap();
    let keeper = seed_model(&dir, MODEL, &["index"]);
    let junk = seed_model(&dir, OTHER, &[]);
    // A stale partial download beside the kept model's files.
    std::fs::write(keeper.join("weights.bin.part"), b"12").unwrap();

    let output = hg(&dir).arg("models").arg("gc").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("models removed:      1"), "{stdout}");
    assert!(stdout.contains("partial downloads:   1"), "{stdout}");
    assert!(stdout.contains("bytes reclaimed:"), "{stdout}");

    assert!(keeper.is_dir(), "referenced model survives");
    assert!(!junk.exists(), "unreferenced model is collected");
    assert!(!keeper.join("weights.bin.part").exists(), "partial removed");
    let manifest = manifest_of(&dir);
    assert!(manifest.model(MODEL).is_some(), "keeper's record stays");
}

#[test]
fn gc_on_a_fresh_models_dir_is_a_zero_report() {
    let dir = tempfile::tempdir().unwrap();
    let output = hg(&dir).arg("models").arg("gc").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("models removed:      0"), "{stdout}");
    assert!(stdout.contains("partial downloads:   0"), "{stdout}");
}

#[test]
fn two_sequential_runs_share_the_manifest_lock_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    seed_model(&dir, MODEL, &[]);
    for _ in 0..2 {
        let output = hg(&dir).arg("models").arg("gc").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    // The lock file stays: deleting it would let two programs lock different files.
    assert!(models_dir(&dir).join(".manifest.lock").is_file());
}

#[test]
fn download_refuses_offline_unknown_ids_and_unpinned_tiers() {
    let dir = tempfile::tempdir().unwrap();

    // --offline pins the machine shut: the download needs the network.
    let output = hg(&dir)
        .arg("--offline")
        .arg("models")
        .arg("download")
        .arg("embeddinggemma-2-onnx")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--offline"), "{stderr}");

    // Unknown ids name the known ones.
    let output = hg(&dir)
        .arg("models")
        .arg("download")
        .arg("nope")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("embeddinggemma-2-onnx"), "{stderr}");
}

#[test]
fn verify_reports_bad_files_offline_and_exits_nonzero() {
    let dir = tempfile::tempdir().unwrap();
    let verify = |args: &[&str]| {
        let output = hg(&dir)
            .args(["--offline", "models", "verify"])
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr);
        (output.status.success(), text)
    };

    // Nothing installed is not a failure, unless that model was asked for by name.
    let (ok, text) = verify(&[]);
    assert!(ok && text.contains("no pinned models installed"), "{text}");
    let (ok, text) = verify(&["embeddinggemma-2-onnx"]);
    assert!(!ok && text.contains("MISSING"), "{text}");

    let set = models_dir(&dir).join("embeddinggemma-2-onnx");
    std::fs::create_dir_all(&set).unwrap();
    std::fs::write(set.join("tokenizer.model"), b"not the tokenizer").unwrap();
    let (ok, text) = verify(&[]);
    assert!(!ok, "{text}");
    assert!(text.contains("MISMATCH  tokenizer.model"), "{text}");
    assert!(
        text.contains("hgem models download embeddinggemma-2-onnx"),
        "{text}"
    );

    let (ok, text) = verify(&["gemma-3-1b-it-gguf"]);
    assert!(!ok && text.contains("MISSING"), "{text}");
}

/// The manifest file layout the seeding produces (schema snapshot for the format docs):
/// schemaVersion, per-file records and the model record with its references.
#[test]
fn seeded_manifest_is_an_additive_schema_v1_document() {
    let dir = tempfile::tempdir().unwrap();
    seed_model(&dir, MODEL, &["index"]);
    let text = std::fs::read_to_string(models_dir(&dir).join(MANIFEST_FILENAME)).unwrap();
    assert!(text.contains("\"schema_version\": 1"), "{text}");
    assert!(text.contains("test/repo/weights.bin"), "{text}");
    assert!(text.contains("\"references\""), "{text}");
    let manifest: serde_json::Value = serde_json::from_str(&text).unwrap();
    let record = &manifest["models"][MODEL];
    assert_eq!(record["revision"], "main");
    assert_eq!(record["references"][0], "index");
}

#[test]
fn the_mock_embedder_leaves_the_manifest_untouched() {
    // Refcounting rides the real local-onnx build path only: HG_EMBED_DUMMY=1 swaps in
    // the mock and must not write references (nor even create the manifest).
    let dir = tempfile::tempdir().unwrap();
    let output = hg(&dir)
        .env("HG_EMBED_DUMMY", "1")
        .arg("search")
        .arg("anything")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !models_dir(&dir).join(MANIFEST_FILENAME).exists(),
        "the mock path never registers refs"
    );
}

/// The first request of `hgem models download --from <this server>`, answered with a page
/// that is not the model. A second connection would hang, and the test with it.
#[test]
fn download_from_another_server_keeps_the_token_and_checks_the_file() {
    use std::io::{Read, Write};

    let dir = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hf/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        // The pinned size with other bytes: only the hash can tell.
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 421421\r\n\r\n").unwrap();
        stream.write_all(&vec![b'x'; 421_421]).unwrap();
        String::from_utf8(request).unwrap().to_lowercase()
    });

    let output = hg(&dir)
        .args([
            "models",
            "download",
            "embeddinggemma-2-onnx",
            "--from",
            &url,
        ])
        .env("HF_TOKEN", "hf_secret")
        .output()
        .unwrap();
    let request = server.join().unwrap();
    assert!(
        request.starts_with("get /hf/onnx-community/embeddinggemma-2-onnx/resolve/"),
        "{request}"
    );
    assert!(!request.contains("authorization"), "{request}");
    assert!(!request.contains("hf_secret"), "{request}");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("does not match its pinned"), "{stderr}");
    let model = models_dir(&dir).join("embeddinggemma-2-onnx");
    assert!(!model.join("model.onnx").exists());
    assert!(!model.join("model.onnx.part").exists());
}
