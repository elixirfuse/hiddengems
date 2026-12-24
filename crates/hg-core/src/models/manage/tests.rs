//! Tests for the mutating model operations (IDX-17): refcounts, remove and gc.

use super::*;
use crate::models::{SHA_1234567, test_file};

fn seed_model(models_dir: &Path, id: &str, refs: &[&str]) {
    let dir = models_dir.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("weights.bin"), b"1234567").unwrap();
    std::fs::write(dir.join("weights.bin.part"), b"123").unwrap();

    let mut manifest = ModelManifest::load(models_dir).unwrap();
    manifest.record(&test_file("weights.bin", 7, SHA_1234567));
    manifest.record_model(id, "main", &["test/repo/weights.bin".to_owned()]);
    for holder in refs {
        manifest.register_ref(id, holder);
    }
    manifest.save(models_dir).unwrap();
}

#[test]
fn register_ref_creates_the_record_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(register_ref(dir.path(), "m", "index").unwrap(), 1);
    assert_eq!(register_ref(dir.path(), "m", "index").unwrap(), 1);
    let manifest = ModelManifest::load(dir.path()).unwrap();
    assert_eq!(manifest.model("m").unwrap().references, vec!["index"]);
}

#[test]
fn an_unreferenced_model_is_removed_with_its_records() {
    let dir = tempfile::tempdir().unwrap();
    seed_model(dir.path(), "gone", &[]);

    let verdict = remove(dir.path(), "gone", false).unwrap();
    assert_eq!(
        verdict,
        RemoveVerdict::Removed {
            id: "gone".to_owned(),
            bytes: 7 // the .part file does not count toward the model size
        }
    );
    assert!(!dir.path().join("gone").exists());
    let manifest = ModelManifest::load(dir.path()).unwrap();
    assert!(manifest.model("gone").is_none());
    assert!(manifest.recorded_size("test/repo", "weights.bin").is_none());
}

#[test]
fn a_referenced_model_is_refused_until_forced() {
    let dir = tempfile::tempdir().unwrap();
    seed_model(dir.path(), "used", &["index"]);

    let verdict = remove(dir.path(), "used", false).unwrap();
    assert_eq!(
        verdict,
        RemoveVerdict::Refused {
            id: "used".to_owned(),
            refs: vec!["index".to_owned()]
        }
    );
    assert!(dir.path().join("used").is_dir(), "nothing was deleted");

    let verdict = remove(dir.path(), "used", true).unwrap();
    assert!(matches!(verdict, RemoveVerdict::Removed { .. }));
    assert!(!dir.path().join("used").exists());
}

#[test]
fn removing_an_unknown_model_is_an_error_naming_the_fix() {
    let dir = tempfile::tempdir().unwrap();
    let error = remove(dir.path(), "nope", false).unwrap_err();
    assert!(error.to_string().contains("hgem models list"), "{error}");
}

#[test]
fn gc_removes_unreferenced_models_and_partials_keeps_referenced() {
    let dir = tempfile::tempdir().unwrap();
    seed_model(dir.path(), "keeper", &["index"]);
    seed_model(dir.path(), "junk", &[]);
    // A stale record with no directory (crashed download bookkeeping).
    let mut manifest = ModelManifest::load(dir.path()).unwrap();
    manifest.record_model("stale-record", "main", &[]);
    manifest.save(dir.path()).unwrap();

    let outcome = gc(dir.path()).unwrap();
    assert_eq!(outcome.models, ["junk", "stale-record"]);
    assert_eq!(outcome.part_files.len(), 1);
    assert_eq!(outcome.bytes_reclaimed, 7 + 3);
    assert!(dir.path().join("keeper").is_dir());
    assert!(!dir.path().join("junk").exists());
    let manifest = ModelManifest::load(dir.path()).unwrap();
    assert!(manifest.model("keeper").is_some());
    assert!(manifest.model("junk").is_none());
    assert!(manifest.model("stale-record").is_none());
    assert_eq!(manifest.model("keeper").unwrap().references, ["index"]);

    // A referenced model whose directory vanished keeps its record (it can be
    // re-downloaded); gc does not drop registrations it did not create.
    std::fs::remove_dir_all(dir.path().join("keeper")).unwrap();
    let outcome = gc(dir.path()).unwrap();
    assert!(outcome.models.is_empty(), "keeper still has refs");
    assert!(manifest_model_kept(dir.path(), "keeper"));
}

/// The models folder can be one that other programs use, and browsers write `.part` files too.
#[test]
fn gc_deletes_a_stopped_download_and_no_partial_of_another_program() {
    let dir = tempfile::tempdir().unwrap();
    let known = catalog().remove(0).id.to_string();
    for folder in [known.as_str(), "movies"] {
        std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        std::fs::write(dir.path().join(folder).join("big.part"), b"123").unwrap();
    }
    std::fs::write(dir.path().join("loose.part"), b"xyz").unwrap();

    let outcome = gc(dir.path()).unwrap();
    assert_eq!(
        outcome.part_files,
        [dir.path().join(known).join("big.part")]
    );
    assert!(!outcome.part_files[0].exists());
    assert!(dir.path().join("movies/big.part").exists());
    assert!(dir.path().join("loose.part").exists());
}

/// A stopped `--pirateface` download leaves a whole folder, also in a model that is in use.
#[test]
fn gc_deletes_a_staging_folder_and_keeps_its_model() {
    let dir = tempfile::tempdir().unwrap();
    seed_model(dir.path(), "keeper", &["index"]);
    let staging = crate::models::staging_dir(dir.path(), "keeper");
    std::fs::create_dir_all(staging.join("pf")).unwrap();
    std::fs::write(staging.join("pf").join("half"), b"12345").unwrap();

    let outcome = gc(dir.path()).unwrap();
    assert!(outcome.part_files.contains(&staging), "{outcome:?}");
    assert_eq!(outcome.bytes_reclaimed, 5 + 3); // and the fixture's own `.part`
    assert!(!staging.exists());
    assert_eq!(ops::dir_size(&dir.path().join("keeper")), 7);
}

fn manifest_model_kept(models_dir: &Path, id: &str) -> bool {
    ModelManifest::load(models_dir).unwrap().model(id).is_some()
}

#[test]
fn untracked_directories_survive_gc() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("hand-placed")).unwrap();
    std::fs::write(dir.path().join("hand-placed/model.gguf"), b"gguf").unwrap();

    let outcome = gc(dir.path()).unwrap();
    assert!(outcome.models.is_empty());
    assert!(dir.path().join("hand-placed").is_dir());
}

/// Path containment (concurrency follow-up): a crafted id must never delete
/// outside the models dir.
#[test]
fn crafted_ids_are_refused_before_any_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("precious"), b"keep").unwrap();

    for crafted in ["../escape", "a/b", "..", ".", "", "sub\\dir"] {
        let error = remove(dir.path(), crafted, false).unwrap_err();
        assert!(
            error.to_string().contains("not a valid model id"),
            "{crafted}: {error}"
        );
    }
    // Even with a matching record, the refusal comes first.
    let mut manifest = ModelManifest::load(dir.path()).unwrap();
    manifest.record_model("../escape", "main", &[]);
    manifest.save(dir.path()).unwrap();
    let error = gc(dir.path()).unwrap_err();
    assert!(
        error.to_string().contains("not a valid model id"),
        "{error}"
    );
    assert!(outside.path().join("precious").is_file());
}

/// Symlinked model directories are never deleted through (concurrency follow-up).
#[cfg(unix)]
#[test]
fn a_symlinked_model_dir_is_refused_not_followed() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("target.bin"), b"keep").unwrap();
    std::fs::create_dir_all(dir.path().join("models")).unwrap();
    symlink(outside.path(), dir.path().join("models/link-model")).unwrap();

    let mut manifest = ModelManifest::load(&dir.path().join("models")).unwrap();
    manifest.record_model("link-model", "main", &[]);
    manifest.save(&dir.path().join("models")).unwrap();

    let error = remove(&dir.path().join("models"), "link-model", false).unwrap_err();
    assert!(error.to_string().contains("symlink"), "{error}");
    // A gc with the same record hits the same refusal (bytes of a link read as 0).
    let error = gc(&dir.path().join("models")).unwrap_err();
    assert!(error.to_string().contains("symlink"), "{error}");
    assert!(outside.path().join("target.bin").is_file(), "target intact");
}

/// The reservation (concurrency follow-up "reserve before GC"): a reserved model
/// survives gc even when the reservation happened right before a collect; releasing
/// makes it reclaimable again.
#[test]
fn reserve_blocks_gc_until_released() {
    let dir = tempfile::tempdir().unwrap();
    seed_model(dir.path(), "kept", &[]);

    assert!(reserve(dir.path(), "kept", "index").unwrap(), "newly added");
    assert!(
        !reserve(dir.path(), "kept", "index").unwrap(),
        "already held by an earlier run: not the caller's to release"
    );
    assert!(
        gc(dir.path()).unwrap().models.is_empty(),
        "the reservation shields the model"
    );
    // Reserving a model with no directory is an error naming the fix.
    let error = reserve(dir.path(), "ghost", "index").unwrap_err();
    assert!(error.to_string().contains("hgem models list"), "{error}");

    release(dir.path(), "kept", "index").unwrap();
    let outcome = gc(dir.path()).unwrap();
    assert_eq!(outcome.models, ["kept"], "released: reclaimable again");
}
