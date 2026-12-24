//! What other work may do while a model is being downloaded.

use std::time::Duration;

use super::manage::{gc, release, remove, reserve};
use super::*;

fn entry(id: &str) -> ModelEntry {
    ModelEntry {
        id: id.to_owned(),
        revision: "main".to_owned(),
        role: "embedding".to_owned(),
        description: "test entry".to_owned(),
        files: vec![test_file("weights.bin", 7, SHA_1234567)],
    }
}

/// A server that accepts the request and never answers.
async fn silent_server() -> (tokio::net::TcpListener, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (listener, url)
}

/// Opening a model registers it in the manifest, so a download must not be in the way: the
/// recorder used to sit on "Starting" until a gigabyte had arrived.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_download_blocks_nothing_but_itself() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    std::fs::create_dir_all(path.join("speech")).unwrap();
    let (listener, url) = silent_server().await;
    let download = tokio::spawn({
        let path = path.clone();
        async move {
            let client = hf::HfClient::pointing_at(&url).unwrap();
            ensure_model(&client, &path, &entry("big"), &|_| {}).await
        }
    });
    // Connected: the download is under way and holds whatever it holds.
    let _connection = listener.accept().await.unwrap();
    std::fs::write(path.join("big/weights.bin.part"), b"12").unwrap();

    let work = tokio::task::spawn_blocking({
        let path = path.clone();
        move || {
            assert!(reserve(&path, "speech", "record").unwrap());
            release(&path, "speech", "record").unwrap();
            // An interrupted download left a record behind; it is still not garbage.
            let mut manifest = ModelManifest::load(&path).unwrap();
            manifest.record_model("big", "main", &["test/repo/weights.bin".to_owned()]);
            manifest.save(&path).unwrap();
            let outcome = gc(&path).unwrap();
            assert!(outcome.models.is_empty(), "{outcome:?}");
            assert!(outcome.part_files.is_empty(), "{outcome:?}");
            let refused = remove(&path, "big", true).unwrap_err().to_string();
            assert!(refused.contains("being downloaded"), "{refused}");
            assert!(path.join("big/weights.bin.part").is_file());
        }
    });
    tokio::time::timeout(Duration::from_secs(20), work)
        .await
        .expect("the manifest is free during a download")
        .unwrap();

    // Stopping the download frees the model.
    download.abort();
    let _ = download.await;
    assert_eq!(gc(&path).unwrap().models, ["big"]);
}

/// References registered while the files arrive must survive the record at the end.
#[tokio::test]
async fn a_finished_download_keeps_what_others_recorded_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("speech")).unwrap();
    let server = hf::tests::TestServer::serve_static(b"1234567").await;
    let client = hf::HfClient::pointing_at(&server.url).unwrap();
    let during = |_: &hf::DownloadProgress<'_>| {
        reserve(dir.path(), "speech", "record").unwrap();
        reserve(dir.path(), "big", "index").unwrap();
    };
    ensure_model(&client, dir.path(), &entry("big"), &during)
        .await
        .unwrap();
    let manifest = ModelManifest::load(dir.path()).unwrap();
    assert_eq!(manifest.model("speech").unwrap().references, ["record"]);
    let big = manifest.model("big").unwrap();
    assert_eq!(big.references, ["index"]);
    assert_eq!(big.files, ["test/repo/weights.bin"]);
    server.shutdown().await;
}

#[tokio::test]
async fn two_downloads_of_one_model_take_turns() {
    let dir = tempfile::tempdir().unwrap();
    let server = hf::tests::TestServer::serve_static(b"1234567").await;
    let client = hf::HfClient::pointing_at(&server.url).unwrap();
    let entry = entry("big");
    let (first, second) = tokio::join!(
        ensure_model(&client, dir.path(), &entry, &|_| {}),
        ensure_model(&client, dir.path(), &entry, &|_| {}),
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(first.downloaded.len() + second.downloaded.len(), 1);
    server.shutdown().await;
}
