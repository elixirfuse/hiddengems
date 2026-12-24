//! The library the way a program uses it: from async code, with no `HG_*` variable.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hiddengems::{
    AnswerOutcome, Config, Engine, EngineOptions, FileOutcome, IndexStatus, IngestEvent,
    IngestReport, SearchOptions, SkipReason, SourceRecord, SourceType,
};

const KAYAKS: &str = "The kayaks are stored in the blue shed by the harbor.\n";

fn config(dir: &Path) -> Config {
    Config {
        data_dir: dir.join("data"),
        ..Config::default()
    }
}

fn fakes() -> EngineOptions {
    EngineOptions {
        fake_search_model: true,
        fake_answer_model: true,
        ..EngineOptions::default()
    }
}

async fn open(dir: &Path) -> Engine {
    Engine::open(config(dir), fakes()).await.unwrap()
}

/// `docs/` under `dir` with the given files.
fn docs(dir: &Path, files: &[(&str, &[u8])]) -> PathBuf {
    let docs = dir.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    for (name, bytes) in files {
        std::fs::write(docs.join(name), bytes).unwrap();
    }
    docs
}

async fn ingest(engine: &Engine, path: &Path) -> IngestReport {
    engine
        .ingest(&[path.to_owned()], |_| ControlFlow::Continue(()))
        .await
        .unwrap()
}

fn everything() -> SearchOptions {
    SearchOptions {
        min_similarity: Some(-1.0),
        ..SearchOptions::default()
    }
}

#[tokio::test]
async fn a_document_can_be_added_found_asked_about_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs(dir.path(), &[("kayaks.txt", KAYAKS.as_bytes())]);
    let engine = open(dir.path()).await;

    let report = ingest(&engine, &docs).await;
    let FileOutcome::Indexed {
        document_id,
        chunks: 1,
        ..
    } = &report.files[0].outcome
    else {
        panic!("{report:?}");
    };

    let hits = engine.search("kayaks", &everything()).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(&hits[0].document_id, document_id);
    assert_eq!(hits[0].document_name.as_deref(), Some("kayaks.txt"));
    assert!(hits[0].text.contains("blue shed"));

    let (mut streamed, mut passages) = (String::new(), Vec::new());
    let mut options = engine.answer_options();
    options.min_similarity = -1.0;
    let answer = engine
        .ask_with_passages(
            "Where are the kayaks?",
            &[],
            options,
            &mut |hits| passages.extend(hits.iter().map(|hit| hit.chunk.document_id.clone())),
            &mut |delta| {
                streamed.push_str(delta);
                Ok(())
            },
        )
        .await
        .unwrap();
    let AnswerOutcome::Grounded(answer) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(&answer.citations[0].document_id, document_id);
    assert!(streamed.contains(document_id), "{streamed}");
    assert_eq!(passages, [document_id.as_str()]);

    assert_eq!(&engine.list().await.unwrap()[0].document_id, document_id);
    assert!(engine.remove(document_id).await.unwrap());
    assert!(!engine.remove(document_id).await.unwrap());
    assert!(engine.list().await.unwrap().is_empty());
    assert!(
        engine
            .search("kayaks", &everything())
            .await
            .unwrap()
            .is_empty()
    );

    // The removed file is not taken for an unchanged one.
    let again = ingest(&engine, &docs).await;
    assert!(matches!(
        again.files[0].outcome,
        FileOutcome::Indexed { .. }
    ));
}

/// The stand-in for the search model knows nothing of meaning, so the words decide here.
#[tokio::test]
async fn an_exact_number_is_the_first_hit() {
    let dir = tempfile::tempdir().unwrap();
    let texts: Vec<(String, String)> = (0..20)
        .map(|n| (format!("{n}.txt"), format!("Invoice INV-{n:04} for chairs")))
        .collect();
    let files: Vec<(&str, &[u8])> = texts
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_bytes()))
        .collect();
    let docs = docs(dir.path(), &files);
    let mut config = config(dir.path());
    config.indexing.cooldown_ms = 1;
    let engine = Engine::open(config, fakes()).await.unwrap();
    ingest(&engine, &docs).await;
    for n in [3, 11, 17] {
        let question = format!("what was INV-{n:04} about?");
        let hits = engine.search(&question, &everything()).await.unwrap();
        assert!(hits[0].text.contains(&format!("INV-{n:04}")), "{hits:?}");
    }
}

#[tokio::test]
async fn search_can_be_limited_to_documents() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs(dir.path(), &[("a.txt", b"Alpha."), ("b.txt", b"Beta.")]);
    let engine = open(dir.path()).await;
    ingest(&engine, &docs).await;
    let all = engine.search("Alpha", &everything()).await.unwrap();
    assert_eq!(all.len(), 2);
    let only = SearchOptions {
        document_ids: vec![all[1].document_id.clone()],
        ..everything()
    };
    let hits = engine.search("Alpha", &only).await.unwrap();
    assert_eq!(hits, all[1..]);
}

#[tokio::test]
async fn events_arrive_in_order_and_break_ends_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs(
        dir.path(),
        &[("a.txt", b"One."), ("b.txt", b"Two."), ("c.txt", b"Three.")],
    );
    let engine = open(dir.path()).await;

    let mut seen = Vec::new();
    let report = engine
        .ingest(std::slice::from_ref(&docs), |event| {
            let name = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
            seen.push(match &event {
                IngestEvent::Found { total } => format!("found {total}"),
                IngestEvent::Started { path } => format!("started {}", name(path)),
                IngestEvent::Finished(file) => format!("finished {}", name(&file.path)),
                other => panic!("{other:?}"),
            });
            match event {
                IngestEvent::Finished(file) if file.path.ends_with("b.txt") => {
                    ControlFlow::Break(())
                }
                _ => ControlFlow::Continue(()),
            }
        })
        .await
        .unwrap();
    assert_eq!(
        seen,
        [
            "found 3",
            "started a.txt",
            "finished a.txt",
            "started b.txt",
            "finished b.txt"
        ]
    );
    assert!(report.stopped);
    assert_eq!(report.files.len(), 2);
    assert_eq!(engine.list().await.unwrap().len(), 2, "finished files stay");

    // A second run picks up where the first one ended.
    let report = ingest(&engine, &docs).await;
    assert!(!report.stopped);
    assert!(matches!(
        report.files[0].outcome,
        FileOutcome::Skipped {
            reason: SkipReason::FileUnchanged,
            ..
        }
    ));
    assert!(matches!(
        report.files[2].outcome,
        FileOutcome::Indexed { .. }
    ));
}

#[tokio::test]
async fn a_bad_file_is_reported_and_does_not_end_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs(
        dir.path(),
        &[
            ("a.txt", b"Fine."),
            ("broken.pdf", b"%PDF-1.4\ncut short"),
            ("disk.iso", b"\0\x01"),
            ("z.txt", b"Also fine."),
        ],
    );
    let engine = open(dir.path()).await;
    let missing = dir.path().join("no-such-folder");
    let report = engine
        .ingest(&[missing.clone(), docs.clone()], |_| {
            ControlFlow::Continue(())
        })
        .await
        .unwrap();
    assert_eq!(report.files.len(), 5);
    let failed: Vec<_> = report.failures().map(|(path, _)| path.to_owned()).collect();
    assert_eq!(failed, [missing, docs.join("broken.pdf")]);
    assert!(report.failures().all(|(_, why)| !why.earlier_version_kept));
    assert_eq!(engine.list().await.unwrap().len(), 2);

    // A known file that breaks keeps its earlier version, and the report says so.
    std::fs::write(docs.join("a.txt"), [0_u8; 64]).unwrap();
    let report = ingest(&engine, &docs.join("a.txt")).await;
    assert!(report.failures().next().unwrap().1.earlier_version_kept);
    assert_eq!(engine.list().await.unwrap().len(), 2);
}

/// A server or a desktop app holds one engine and calls it from many tasks.
#[tokio::test(flavor = "multi_thread")]
async fn one_engine_serves_many_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs(dir.path(), &[("kayaks.txt", KAYAKS.as_bytes())]);
    let engine = Arc::new(open(dir.path()).await);
    let writer = {
        let engine = Arc::clone(&engine);
        tokio::spawn(async move { ingest(&engine, &docs).await.files.len() })
    };
    assert_eq!(writer.await.unwrap(), 1);
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let engine = Arc::clone(&engine);
            tokio::spawn(async move {
                let options = engine.answer_options();
                let answer = engine.ask("kayaks?", &[], options, &mut |_| Ok(())).await;
                answer.unwrap();
                engine.search("kayaks", &everything()).await.unwrap().len()
            })
        })
        .collect();
    for task in tasks {
        assert_eq!(task.await.unwrap(), 1);
    }
}

#[tokio::test]
async fn an_error_from_the_callback_stops_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    let engine = open(dir.path()).await;
    let options = engine.answer_options();
    let answer = engine
        .ask("kayaks?", &[], options, &mut |_| {
            Err(std::io::Error::other("the window closed").into())
        })
        .await;
    assert!(
        answer
            .unwrap_err()
            .to_string()
            .contains("the window closed")
    );
}

/// Keys come from the options alone, and only `config` can turn a cloud provider on.
#[tokio::test]
async fn a_cloud_provider_needs_its_key_and_is_refused_offline() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(dir.path());
    config.embedding_provider = "openai".to_owned();
    let build = async |config: &Config, options: &EngineOptions| {
        let built = hiddengems::embedder::build(config, options).await;
        built.map(|embedder| embedder.name())
    };
    let with_key = EngineOptions {
        openai_api_key: Some("test-key".to_owned()),
        ..EngineOptions::default()
    };
    assert_eq!(build(&config, &with_key).await.unwrap(), "openai");
    let error = build(&config, &EngineOptions::default()).await.unwrap_err();
    assert!(error.to_string().contains("HG_OPENAI_API_KEY"), "{error}");
    config.offline = true;
    let error = build(&config, &with_key).await.unwrap_err();
    assert!(error.to_string().contains("offline"), "{error}");
}

#[tokio::test]
async fn a_missing_search_model_is_an_error_that_names_the_fix() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs(dir.path(), &[("a.txt", b"One.")]);
    let engine = Engine::open(config(dir.path()), EngineOptions::default())
        .await
        .unwrap();
    // Listing needs no model.
    assert!(engine.list().await.unwrap().is_empty());
    let result = engine.ingest(&[docs], |_| ControlFlow::Continue(())).await;
    let error = result.unwrap_err().to_string();
    assert!(error.contains("hgem setup"), "{error}");
}

#[tokio::test]
async fn text_without_a_file_is_indexed_and_replaced_by_id() {
    let dir = tempfile::tempdir().unwrap();
    let engine = open(dir.path()).await;
    let mut record = SourceRecord {
        document_id: "meeting-1".into(),
        content: "We ship on Friday.".into(),
        source_link: "note:meeting-1".into(),
        source_type: SourceType::Transcript,
        timestamp: 1_000,
        document_name: Some("Standup".into()),
        image: None,
        mime_type: Some("text/plain".into()),
        user_id: String::new(),
        embedding_model_id: String::new(),
    };
    let first = engine.index(&record).await.unwrap();
    assert!(matches!(first, IndexStatus::Indexed { chunks: 1, .. }));
    let again = engine.index(&record).await.unwrap();
    assert!(matches!(again, IndexStatus::Skipped { .. }));
    record.content = "We ship on Monday.".into();
    engine.index(&record).await.unwrap();
    let hits = engine.search("ship", &everything()).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].text, "We ship on Monday.");
    assert_eq!(hits[0].document_name.as_deref(), Some("Standup"));
}

/// A program that installs a model while it runs has to get it without a restart.
#[tokio::test]
async fn models_are_shared_until_they_are_unloaded() {
    let dir = tempfile::tempdir().unwrap();
    let engine = open(dir.path()).await;
    let (search, answer) = (
        engine.search_model().await.unwrap(),
        engine.answer_model().await.unwrap(),
    );
    assert!(Arc::ptr_eq(&search, &engine.search_model().await.unwrap()));
    assert!(Arc::ptr_eq(&answer, &engine.answer_model().await.unwrap()));
    engine.unload_models().await;
    assert!(!Arc::ptr_eq(&search, &engine.search_model().await.unwrap()));
    assert!(!Arc::ptr_eq(&answer, &engine.answer_model().await.unwrap()));
}

/// "Build hgem with ..." alone does not help someone who mistyped the name.
#[tokio::test]
async fn a_missing_answer_model_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(dir.path());
    config.generation_provider = "lama".into();
    let engine = Engine::open(config, EngineOptions::default())
        .await
        .unwrap();
    let error = engine.answer_model().await.err().unwrap().to_string();
    assert!(error.contains("no usable generation provider"), "{error}");
    assert!(error.contains("lama: "), "{error}");
}
