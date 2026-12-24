//! Scanned PDFs through the app, with the real models. Ignored because it needs both parts of
//! the search model (get them in the app, or with `hgem models download embeddinggemma-2-onnx`
//! and `embeddinggemma-2-vision`), `scripts/fetch-onnxruntime.sh`, and a folder of scanned
//! PDFs, the largest with ten pages or more. `HG_TEST_QUESTION` is something that only a page
//! of that one shows:
//! `HG_TEST_SCANS=folder HG_TEST_QUESTION=.. cargo test --test real_scans -- --ignored --nocapture`
#![cfg(target_os = "macos")]

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use hiddengems_app::ask::matches;
use hiddengems_app::folders::watch;
use hiddengems_app::follow;
use hiddengems_app::ingest::import;
use hiddengems_app::library::items;

mod sample;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the downloaded models and scanned PDFs"]
async fn scanned_pages_are_found_and_a_long_scan_can_be_stopped() {
    let (dir, folder, app) = sample::library();
    let scans = std::env::var("HG_TEST_SCANS").expect("set HG_TEST_SCANS");
    let mut scans: Vec<_> = std::fs::read_dir(scans)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    scans.sort_by_key(|path| path.metadata().unwrap().len());

    import(&app, vec![folder], |_| {}).await.unwrap();
    let begun = Instant::now();
    let report = import(&app, vec![scans[0].clone()], |_| {}).await.unwrap();
    println!("smallest scan: {:?}", begun.elapsed());
    assert_eq!((report.added, report.failed.len()), (1, 0));

    let largest = scans.last().unwrap().clone();
    let reading = {
        let (app, largest) = (app.clone(), largest.clone());
        tokio::spawn(async move { import(&app, vec![largest], |_| {}).await })
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    let mut slowest = Duration::ZERO;
    for _ in 0..5 {
        let begun = Instant::now();
        matches(&app, "warm up", Vec::new()).await.unwrap();
        slowest = slowest.max(begun.elapsed());
    }
    println!("slowest search while a scan is read: {slowest:?}");
    app.stop_import.store(true, Ordering::Relaxed);
    let begun = Instant::now();
    let report = reading.await.unwrap().unwrap();
    println!("stopped after {:?}", begun.elapsed());
    assert!(report.stopped && report.added == 0, "nothing half read");
    assert!(begun.elapsed() < Duration::from_secs(4));

    let begun = Instant::now();
    let report = import(&app, vec![largest], |_| {}).await.unwrap();
    println!("largest scan: {:?}", begun.elapsed());
    assert_eq!((report.added, report.failed.len()), (1, 0));

    let question = std::env::var("HG_TEST_QUESTION").expect("set HG_TEST_QUESTION");
    let listed = items(&app.store().unwrap(), None).unwrap();
    let hits = matches(&app, &question, Vec::new()).await.unwrap();
    for hit in &hits {
        let name = &listed.iter().find(|item| item.id == hit.document_id);
        println!("{:?} page {:?}", name.unwrap().name, hit.scanned_page);
    }
    assert!(hits.iter().any(|hit| hit.scanned_page.is_some()));

    // The same in the background, for a watched folder.
    let watched = dir.path().join("Watched");
    std::fs::create_dir(&watched).unwrap();
    std::fs::copy(&scans[0], watched.join("copy.pdf")).unwrap();
    let background = tokio::spawn(follow::run(app.clone(), |_| {}));
    watch(&app, vec![watched]).await.unwrap();
    let copies = || {
        let listed = items(&app.store().unwrap(), None).unwrap();
        listed.iter().filter(|item| item.name == "copy.pdf").count()
    };
    while app.following.status().left == 0 {
        assert_eq!(copies(), 0, "read before it could be interrupted");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    let begun = Instant::now();
    let turn = app.user_turn().await.unwrap();
    println!("a person waits {:?}", begun.elapsed());
    assert!(begun.elapsed() < Duration::from_secs(4));
    assert_eq!(copies(), 0);
    drop(turn);
    let begun = Instant::now();
    while copies() == 0 {
        assert!(begun.elapsed() < Duration::from_secs(300), "never read");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    background.abort();
}
