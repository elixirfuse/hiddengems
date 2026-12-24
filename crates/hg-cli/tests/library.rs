//! `hgem` and a program built on the `hiddengems` crate can share one index.

use std::ops::ControlFlow;
use std::process::Command;

use hiddengems::{Config, Engine, EngineOptions, FileOutcome, SkipReason};

#[tokio::test]
async fn a_file_ingested_by_hg_is_the_same_document_to_the_library() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let file = dir.path().join("My notes.txt");
    std::fs::write(&file, "The budget review is Tuesday.\n").unwrap();
    let mut hg = Command::new(env!("CARGO_BIN_EXE_hgem"));
    for key in hiddengems_core::config::ENV_KEYS {
        hg.env_remove(key);
    }
    let output = hg
        .env("HG_EMBED_DUMMY", "1")
        .env("HG_DATA_DIR", &data)
        .arg("ingest")
        .arg(&file)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    let config = Config {
        data_dir: data,
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: true,
        ..EngineOptions::default()
    };
    let engine = Engine::open(config, options).await.unwrap();
    let report = engine
        .ingest(&[file], |_| ControlFlow::Continue(()))
        .await
        .unwrap();
    let FileOutcome::Skipped {
        document_id,
        reason: SkipReason::FileUnchanged,
    } = &report.files[0].outcome
    else {
        panic!("{report:?}");
    };
    let listed = engine.list().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(&listed[0].document_id, document_id);
    let printed = String::from_utf8(output.stdout).unwrap();
    assert!(
        printed.contains(&format!("indexed {document_id} ")),
        "{printed}"
    );
}
