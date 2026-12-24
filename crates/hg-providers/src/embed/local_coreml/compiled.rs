//! The compiled model on disk, and the record that this Mac has run it successfully.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use hiddengems_core::error::Result;

use super::{DIMENSIONS, PACKAGE, model};

/// Where the compiled model goes, inside the set's directory so removing the set removes it.
const COMPILED: &str = ".compiled";
/// Extension of the saved ONNX vector beside the compiled model.
const REFERENCE: &str = "reference";
/// The same of the marks, one for each program.
const PREPARED: &str = "prepared";

/// Where the package in `model_dir` is compiled to. The name changes with the macOS build
/// and with the package, so neither can meet a compile made for another.
pub(super) fn compiled_path(model_dir: &Path) -> Result<PathBuf> {
    let package = model_dir.join(PACKAGE);
    let mut hasher = Sha256::new();
    hasher.update(model::os_build());
    // The manifest names the conversion. The model file's date catches a re-download.
    hasher.update(std::fs::read(package.join("Manifest.json"))?);
    let modified = package
        .join("Data/com.apple.CoreML/model.mlmodel")
        .metadata()?
        .modified()?;
    hasher.update(format!("{modified:?}"));
    let key: String = hasher.finalize()[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(model_dir.join(COMPILED).join(format!("{key}.mlmodelc")))
}

/// Marks the setup of `compiled` as finished. Failing only costs the next launch time. A
/// compile that could not be moved into the cache is not found again, so it gets no mark.
pub(super) fn save_reference(compiled: &Path, vector: &[f32]) {
    if compiled.parent().is_some_and(|dir| dir.ends_with(COMPILED)) {
        let bytes: Vec<u8> = vector.iter().flat_map(|v| v.to_le_bytes()).collect();
        if let Err(error) = std::fs::write(compiled.with_extension(REFERENCE), bytes) {
            tracing::info!(target: "local_coreml", "setup result not kept: {error}");
        }
    }
}

/// The file that says that this program has loaded `compiled` before. macOS keeps what it prepares
/// apart by the name of the program and the place of the model. An update of the program keeps it.
fn mark(compiled: &Path) -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let name = program.file_stem()?.to_str()?;
    Some(compiled.with_extension(format!("{name}.{PREPARED}")))
}

/// Whether this program can expect `compiled` to load in about a second.
pub(super) fn prepared(compiled: &Path) -> bool {
    let place = mark(compiled).and_then(|mark| std::fs::read(mark).ok());
    compiled.is_dir() && place.is_some_and(|place| place == compiled.as_os_str().as_bytes())
}

/// Remembers whether [`prepared`] is true. Failing only costs time.
pub(super) fn set_prepared(compiled: &Path, prepared: bool) {
    let Some(mark) = mark(compiled) else { return };
    if !prepared {
        let _ = std::fs::remove_file(mark);
    } else if compiled.parent().is_some_and(|dir| dir.ends_with(COMPILED))
        && let Err(error) = std::fs::write(mark, compiled.as_os_str().as_bytes())
    {
        tracing::info!(target: "local_coreml", "setup result not kept: {error}");
    }
}

/// The vector an earlier setup saved beside `compiled`, if that setup finished.
pub(super) fn saved_reference(compiled: &Path) -> Option<Vec<f32>> {
    let bytes = std::fs::read(compiled.with_extension(REFERENCE)).ok()?;
    let (values, rest) = bytes.as_chunks();
    let complete = rest.is_empty() && values.len() == DIMENSIONS as usize && compiled.is_dir();
    if !complete {
        return None;
    }
    let vector: Vec<f32> = values.iter().map(|v| f32::from_le_bytes(*v)).collect();
    // Every embedding has length 1. A damaged file would turn Core ML off on each launch.
    let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    ((length - 1.0).abs() < 1e-3).then_some(vector)
}

/// Copies the compile `fresh` to `wanted`, which is on another disk. The copy gets its name
/// only when it is complete.
fn copy_into_place(fresh: &Path, wanted: &Path) -> std::io::Result<()> {
    let partial = wanted.with_extension(format!("partial-{}", std::process::id()));
    let copied = copy_folder(fresh, &partial).and_then(|()| std::fs::rename(&partial, wanted));
    let _ = std::fs::remove_dir_all(if copied.is_ok() { fresh } else { &partial });
    copied
}

fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The compiled model of `model_dir`, compiling it if that has not been done yet.
pub(super) fn compiled_model(model_dir: &Path) -> Result<PathBuf> {
    let wanted = compiled_path(model_dir)?;
    if wanted.is_dir() {
        return Ok(wanted);
    }
    let fresh = model::compile(&model_dir.join(PACKAGE))?;
    let cache = model_dir.join(COMPILED);
    std::fs::create_dir_all(&cache)?;
    match std::fs::rename(&fresh, &wanted).or_else(|error| match error.kind() {
        std::io::ErrorKind::CrossesDevices => copy_into_place(&fresh, &wanted),
        _ => Err(error),
    }) {
        Ok(()) => {
            // Best-effort cleanup of older compiles after the new one is in place.
            if let Ok(entries) = std::fs::read_dir(&cache) {
                let keep_name = wanted.file_name();
                let keep_ref = wanted.with_extension(REFERENCE);
                let keep_ref_name = keep_ref.file_name();
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    if Some(name.as_os_str()) == keep_name
                        || Some(name.as_os_str()) == keep_ref_name
                    {
                        continue;
                    }
                    let path = entry.path();
                    if path.is_dir() {
                        let _ = std::fs::remove_dir_all(&path);
                    } else {
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
            Ok(wanted)
        }
        Err(_) if wanted.is_dir() => {
            // Another process finished compiling the same package first.
            let _ = std::fs::remove_dir_all(&fresh);
            Ok(wanted)
        }
        // The compile still works from where it is; only the next launch pays for it again.
        Err(error) => {
            tracing::info!(target: "local_coreml", "compiled model not kept: {error}");
            Ok(fresh)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_finished_setup_leaves_a_reference() {
        let dir = tempfile::tempdir().unwrap();
        let compiled = dir.path().join(COMPILED).join("key.mlmodelc");
        let file = compiled.with_extension(REFERENCE);
        std::fs::create_dir_all(&compiled).unwrap();
        assert_eq!(saved_reference(&compiled), None);

        std::fs::write(&file, [0; 100]).unwrap();
        assert_eq!(saved_reference(&compiled), None, "cut short");
        std::fs::write(&file, [0; DIMENSIONS as usize * 4]).unwrap();
        assert_eq!(saved_reference(&compiled), None, "zeros after a power loss");
        let mut vector = vec![0.0; DIMENSIONS as usize];
        vector[7] = 1.0;
        save_reference(&compiled, &vector);
        assert_eq!(saved_reference(&compiled), Some(vector));

        std::fs::remove_dir(&compiled).unwrap();
        assert_eq!(saved_reference(&compiled), None, "the model is gone");

        assert!(!prepared(&compiled));
        std::fs::create_dir(&compiled).unwrap();
        assert!(!prepared(&compiled), "another program finished it");
        set_prepared(&compiled, true);
        assert!(prepared(&compiled));
        let moved = dir.path().join("moved");
        std::fs::rename(dir.path().join(COMPILED), &moved).unwrap();
        assert!(!prepared(&moved.join("key.mlmodelc")), "the models moved");
        std::fs::rename(&moved, dir.path().join(COMPILED)).unwrap();
        set_prepared(&compiled, false);
        assert!(!prepared(&compiled));

        let uncached = dir.path().join("key.mlmodelc");
        save_reference(&uncached, &[0.0]);
        assert!(!uncached.with_extension(REFERENCE).exists());
    }

    #[test]
    fn a_compile_is_copied_when_it_cannot_be_moved() {
        let dir = tempfile::tempdir().unwrap();
        let fresh = dir.path().join("fresh.mlmodelc");
        std::fs::create_dir_all(fresh.join("weights")).unwrap();
        std::fs::write(fresh.join("weights/weight.bin"), b"weights").unwrap();
        let wanted = dir.path().join("key.mlmodelc");

        copy_into_place(&fresh, &wanted).unwrap();
        let copied = std::fs::read(wanted.join("weights/weight.bin")).unwrap();
        assert_eq!(copied, b"weights");
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "no half copy and no original: {left:?}");
    }
}
