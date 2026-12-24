//! What `gc` and `remove` must never delete, and what they must record when they stop.

use super::*;

/// A model the user copied in by hand: files on disk, nothing in the manifest.
fn hand_placed(models_dir: &Path, id: &str) -> PathBuf {
    let file = models_dir.join(id).join("model.gguf");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"gguf").unwrap();
    file
}

#[test]
fn a_failed_load_of_a_hand_placed_model_does_not_hand_it_to_gc() {
    let dir = tempfile::tempdir().unwrap();
    let file = hand_placed(dir.path(), "mine");
    assert!(reserve(dir.path(), "mine", "generate").unwrap());
    release(dir.path(), "mine", "generate").unwrap();

    assert!(gc(dir.path()).unwrap().models.is_empty());
    assert!(file.is_file());
}

/// Earlier builds left such empty records behind, so `gc` has to recognize them as well.
#[test]
fn gc_drops_a_leftover_placeholder_record_but_keeps_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let file = hand_placed(dir.path(), "mine");
    let mut manifest = ModelManifest::load(dir.path()).unwrap();
    manifest.register_ref("mine", "generate");
    manifest.release_ref("mine", "generate");
    manifest.save(dir.path()).unwrap();

    let outcome = gc(dir.path()).unwrap();
    assert!(outcome.models.is_empty(), "{outcome:?}");
    assert!(file.is_file());
    let manifest = ModelManifest::load(dir.path()).unwrap();
    assert!(manifest.model("mine").is_none());
}

/// macOS and Windows resolve `KEPT` to `kept`, whose references are listed under `kept`.
#[test]
fn remove_does_not_reach_a_referenced_model_by_another_letter_case() {
    let dir = tempfile::tempdir().unwrap();
    let file = hand_placed(dir.path(), "kept");
    reserve(dir.path(), "kept", "index").unwrap();

    assert!(remove(dir.path(), "KEPT", false).is_err());
    assert!(file.is_file());
}

#[cfg(unix)]
#[test]
fn a_refused_model_does_not_lose_the_record_of_what_gc_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    hand_placed(dir.path(), "a-junk");
    hand_placed(dir.path(), "z-junk");
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
    let mut manifest = ModelManifest::load(dir.path()).unwrap();
    for id in ["a-junk", "link", "z-junk"] {
        manifest.record_model(id, "main", &[]);
    }
    manifest.save(dir.path()).unwrap();

    let error = gc(dir.path()).unwrap_err();
    assert!(error.to_string().contains("symlink"), "{error}");
    let manifest = ModelManifest::load(dir.path()).unwrap();
    assert!(
        manifest.model("a-junk").is_none(),
        "deleted, so not recorded"
    );
    assert!(
        manifest.model("z-junk").is_none(),
        "the rest is still collected"
    );
    assert!(
        manifest.model("link").is_some(),
        "refused, so still recorded"
    );
    assert!(outside.path().is_dir());
}
