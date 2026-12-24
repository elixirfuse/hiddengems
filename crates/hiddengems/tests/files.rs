//! What ingest does with files that changed only in part, or are too large to read.

use std::ops::ControlFlow;
use std::path::Path;

use hiddengems::{
    Config, Engine, EngineOptions, Error, FileOutcome, IngestReport, MAX_FILE_BYTES, SkipReason,
};

async fn open(dir: &Path) -> Engine {
    let config = Config {
        data_dir: dir.join("data"),
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: true,
        ..EngineOptions::default()
    };
    Engine::open(config, options).await.unwrap()
}

async fn ingest(engine: &Engine, path: &Path) -> IngestReport {
    engine
        .ingest(&[path.to_owned()], |_| ControlFlow::Continue(()))
        .await
        .unwrap()
}

#[tokio::test]
async fn a_new_title_shows_up_although_the_text_is_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("page.html");
    let write = |title: &str| {
        let html = format!("<html><head><title>{title}</title></head><body>Kayaks</body></html>");
        std::fs::write(&page, html).unwrap();
    };
    let engine = open(dir.path()).await;
    write("Draft");
    ingest(&engine, &page).await;
    write("Final");
    let report = ingest(&engine, &page).await;
    assert!(matches!(
        report.files[0].outcome,
        FileOutcome::Skipped {
            reason: SkipReason::FileUnchanged,
            ..
        }
    ));
    let listed = engine.list().await.unwrap();
    assert_eq!(listed[0].document_name.as_deref(), Some("Final"));
}

#[tokio::test]
async fn a_huge_file_is_refused_before_it_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("server.txt");
    // Sparse, so it takes no space on most disks.
    let file = std::fs::File::create(&log).unwrap();
    file.set_len(MAX_FILE_BYTES + 1).unwrap();
    let engine = open(dir.path()).await;
    let report = ingest(&engine, &log).await;
    let FileOutcome::Failed(failure) = &report.files[0].outcome else {
        panic!("{report:?}");
    };
    let Error::Parse(error) = &failure.error else {
        panic!("{failure}");
    };
    assert_eq!(error.kind.to_string(), "too-large", "{error}");
}

#[tokio::test]
async fn a_folder_gives_what_its_owner_put_there() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("project");
    for file in [
        "plan.md",
        ".git/description.txt",
        ".env.txt",
        "node_modules/a/readme.md",
        "Tool.app/Contents/readme.txt",
        "target/notes.md",
    ] {
        let path = folder.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("Text of {file}")).unwrap();
    }
    let engine = open(dir.path()).await;
    let inside = |report: IngestReport| -> Vec<String> {
        let files = report.files.into_iter();
        files
            .map(|file| file.path.strip_prefix(&folder).unwrap().to_owned())
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .collect()
    };
    let report = ingest(&engine, &folder).await;
    assert_eq!(inside(report), ["plan.md", "target/notes.md"]);
    // Whoever names it wants it.
    let named = ingest(&engine, &folder.join("node_modules")).await;
    assert_eq!(inside(named), ["node_modules/a/readme.md"]);
    let named = ingest(&engine, &folder.join(".env.txt")).await;
    assert_eq!(inside(named), [".env.txt"]);
}

#[tokio::test]
async fn a_file_with_the_wrong_extension_is_read_as_what_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let engine = open(dir.path()).await;
    let file = dir.path().join("minutes.txt");
    std::fs::write(&file, br"{\rtf1 Kayaks are stored in the shed.}").unwrap();
    ingest(&engine, &file).await;
    let id = engine.document_at(&file).await.unwrap().unwrap();
    let stored = engine.store().source(&id).unwrap().unwrap().record;
    assert_eq!(stored.content.trim(), "Kayaks are stored in the shed.");
    assert_eq!(stored.mime_type.as_deref(), Some("application/rtf"));
    // People know the file by its own name.
    assert_eq!(stored.document_name.as_deref(), Some("minutes.txt"));

    // Not text either, and too damaged to read.
    let broken = dir.path().join("broken.txt");
    std::fs::write(&broken, b"%PDF-1.7\nnothing more").unwrap();
    let report = ingest(&engine, &broken).await;
    let FileOutcome::Failed(failure) = &report.files[0].outcome else {
        panic!("{report:?}");
    };
    assert!(failure.to_string().contains("broken.txt"), "{failure}");
}

#[tokio::test]
async fn extensionless_supported_files_are_sniffed_and_jar_or_binary_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let engine = open(dir.path()).await;

    let rtf_file = dir.path().join("memo_no_ext");
    std::fs::write(&rtf_file, br"{\rtf1 Sniffed extensionless memo}").unwrap();
    let report = ingest(&engine, &rtf_file).await;
    assert!(matches!(
        report.files[0].outcome,
        FileOutcome::Indexed { .. }
    ));
    let id = engine.document_at(&rtf_file).await.unwrap().unwrap();
    assert_eq!(
        engine
            .store()
            .source(&id)
            .unwrap()
            .unwrap()
            .record
            .mime_type
            .as_deref(),
        Some("application/rtf")
    );

    let bin_file = dir.path().join("blob_no_ext");
    std::fs::write(&bin_file, b"\x00\x01\x02\x03binary").unwrap();
    let report = ingest(&engine, &bin_file).await;
    assert!(matches!(
        report.files[0].outcome,
        FileOutcome::Skipped {
            reason: SkipReason::UnsupportedFormat,
            ..
        }
    ));

    // A .jar archive with no Office metadata is skipped rather than indexed as a zip.
    let jar = dir.path().join("app.jar");
    std::fs::write(
        &jar,
        stored_zip("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\n"),
    )
    .unwrap();
    let report = ingest(&engine, &jar).await;
    assert!(matches!(
        report.files[0].outcome,
        FileOutcome::Skipped {
            reason: SkipReason::UnsupportedFormat,
            ..
        }
    ));
}

/// Minimal single-entry stored ZIP archive (no external dev-dependency needed).
fn stored_zip(name: &str, data: &[u8]) -> Vec<u8> {
    let name_bytes = name.as_bytes();
    let (nlen, dlen) = (name_bytes.len() as u32, data.len() as u32);
    let mut crc = 0xFFFF_FFFF_u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc = !crc;
    let mut out = Vec::new();
    // Local file header
    out.extend_from_slice(&0x0403_4B50_u32.to_le_bytes());
    out.extend_from_slice(&20_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes()); // stored
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&dlen.to_le_bytes());
    out.extend_from_slice(&dlen.to_le_bytes());
    out.extend_from_slice(&(nlen as u16).to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(data);
    let cd_offset = out.len() as u32;
    // Central directory header
    out.extend_from_slice(&0x0201_4B50_u32.to_le_bytes());
    out.extend_from_slice(&20_u16.to_le_bytes());
    out.extend_from_slice(&20_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&dlen.to_le_bytes());
    out.extend_from_slice(&dlen.to_le_bytes());
    out.extend_from_slice(&(nlen as u16).to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(name_bytes);
    let cd_size = (out.len() as u32) - cd_offset;
    // End of central directory
    out.extend_from_slice(&0x0605_4B50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out
}

#[tokio::test]
async fn renaming_a_file_relocates_its_record_without_reembedding() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("notes");
    std::fs::create_dir_all(&folder).unwrap();
    let old = folder.join("draft.txt");
    std::fs::write(&old, "Kayaks are stored in the boathouse over winter.").unwrap();

    let engine = open(dir.path()).await;
    let first = ingest(&engine, &old).await;
    let FileOutcome::Indexed {
        document_id: original_id,
        ..
    } = &first.files[0].outcome
    else {
        panic!("{first:?}");
    };
    let original_id = original_id.clone();

    let moved = folder.join("final.txt");
    std::fs::rename(&old, &moved).unwrap();
    let second = ingest(&engine, &moved).await;
    match &second.files[0].outcome {
        FileOutcome::Skipped {
            document_id,
            reason: SkipReason::FileUnchanged,
        } => assert_eq!(document_id, &original_id),
        other => panic!("expected relocated skip, got {other:?}"),
    }
    assert!(engine.document_at(&old).await.unwrap().is_none());
    assert_eq!(
        engine.document_at(&moved).await.unwrap().as_deref(),
        Some(original_id.as_str())
    );
    let stored = engine.store().source(&original_id).unwrap().unwrap().record;
    assert_eq!(stored.document_name.as_deref(), Some("final.txt"));
    assert_eq!(
        stored.source_link,
        std::fs::canonicalize(&moved).unwrap().to_string_lossy()
    );

    // Copying while the original still exists creates a separate document.
    let copy = folder.join("copy.txt");
    std::fs::copy(&moved, &copy).unwrap();
    let third = ingest(&engine, &copy).await;
    match &third.files[0].outcome {
        FileOutcome::Indexed { document_id, .. } => assert_ne!(document_id, &original_id),
        other => panic!("expected copy to index separately, got {other:?}"),
    }

    // A symlink pointing at a new file must never hijack the original document's record.
    #[cfg(unix)]
    {
        let link_target = folder.join("target.txt");
        let link_path = folder.join("link.txt");
        std::fs::write(&link_target, "Symlink safety payload for relocation test.").unwrap();
        std::os::unix::fs::symlink(&link_target, &link_path).unwrap();
        let target_report = ingest(&engine, &link_target).await;
        let FileOutcome::Indexed {
            document_id: target_id,
            ..
        } = &target_report.files[0].outcome
        else {
            panic!("{target_report:?}");
        };
        let target_id = target_id.clone();
        let link_report = ingest(&engine, &link_path).await;
        assert!(
            matches!(
                &link_report.files[0].outcome,
                FileOutcome::Skipped {
                    document_id,
                    reason: SkipReason::FileUnchanged,
                } if document_id == &target_id
            ),
            "{link_report:?}"
        );
    }
}

#[tokio::test]
async fn a_new_file_does_not_replace_the_one_that_had_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("notes");
    std::fs::create_dir_all(&folder).unwrap();
    let (report, old) = (folder.join("report.txt"), folder.join("report-old.txt"));
    let engine = open(dir.path()).await;
    std::fs::write(&report, "Kayaks are stored in the boathouse over winter.").unwrap();
    ingest(&engine, &folder).await;
    std::fs::rename(&report, &old).unwrap();
    ingest(&engine, &folder).await;
    std::fs::write(&report, "The orchard needs pruning in February.").unwrap();
    ingest(&engine, &folder).await;

    let first = engine.document_at(&old).await.unwrap().unwrap();
    let second = engine.document_at(&report).await.unwrap().unwrap();
    assert_ne!(first, second);
    let text = |id: &str| engine.store().source(id).unwrap().unwrap().record.content;
    assert!(text(&first).contains("Kayaks"));
    assert!(text(&second).contains("orchard"));

    for file in ingest(&engine, &folder).await.files {
        let unchanged = SkipReason::FileUnchanged;
        assert!(
            matches!(&file.outcome, FileOutcome::Skipped { reason, .. } if *reason == unchanged),
            "{file:?}"
        );
    }
}

#[tokio::test]
async fn a_missing_drive_is_not_a_moved_file() {
    // Its folder goes with it, or stays and is empty.
    for folder_stays in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (drive, home) = (dir.path().join("drive"), dir.path().join("home"));
        std::fs::create_dir_all(&drive).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let (there, copy) = (drive.join("plan.txt"), home.join("plan.txt"));
        std::fs::write(&there, "Kayaks are stored in the boathouse over winter.").unwrap();
        std::fs::copy(&there, &copy).unwrap();
        let engine = open(dir.path()).await;
        ingest(&engine, &there).await;
        std::fs::rename(&drive, dir.path().join("unplugged")).unwrap();
        if folder_stays {
            std::fs::create_dir(&drive).unwrap();
        }
        let report = ingest(&engine, &copy).await;
        assert!(
            matches!(report.files[0].outcome, FileOutcome::Indexed { .. }),
            "{report:?}"
        );
        assert!(engine.document_at(&there).await.unwrap().is_some());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_unknown_file_that_cannot_be_opened_is_skipped_in_a_folder() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("x.dat");
    std::fs::write(&file, "secret").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::File::open(&file).is_ok() {
        return; // root
    }
    let engine = open(dir.path()).await;
    assert_eq!(ingest(&engine, dir.path()).await.failures().count(), 0);
    // Whoever asks for the file itself wants to know.
    assert_eq!(ingest(&engine, &file).await.failures().count(), 1);
}
