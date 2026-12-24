//! Saved translations through the library, with a stand-in for the model that always answers
//! `NO_ANSWER_FOUND`.

use hiddengems::{
    Config, Engine, EngineOptions, Error, Language, SourceRecord, SourceType, TranslateOutcome,
};

fn record(id: &str, content: &str) -> SourceRecord {
    SourceRecord {
        document_id: id.into(),
        content: content.into(),
        source_link: format!("note:{id}"),
        source_type: SourceType::Note,
        timestamp: 0,
        document_name: Some(id.into()),
        image: None,
        mime_type: None,
        user_id: String::new(),
        embedding_model_id: String::new(),
    }
}

async fn open(dir: &std::path::Path, fake_answer_model: bool) -> Engine {
    let config = Config {
        data_dir: dir.to_owned(),
        offline: true,
        ..Config::default()
    };
    let options = EngineOptions {
        fake_search_model: true,
        fake_answer_model,
        ..EngineOptions::default()
    };
    Engine::open(config, options).await.unwrap()
}

#[tokio::test]
async fn a_translation_is_saved_and_used_until_the_document_changes() {
    let dir = tempfile::tempdir().unwrap();
    let engine = open(dir.path(), true).await;
    let english = Language::new("en").unwrap();
    engine
        .index(&record("lease", "Drei Monate.\n"))
        .await
        .unwrap();

    let mut shown = String::new();
    let made = engine
        .translate("lease", &english, false, |text| {
            shown.push_str(text);
            Ok(())
        })
        .await
        .unwrap();
    let TranslateOutcome::Made(made) = made else {
        panic!("{made:?}");
    };
    assert_eq!(made.text, "NO_ANSWER_FOUND\n");
    assert_eq!(shown, made.text);
    assert_eq!(
        (made.language.as_str(), made.model_id.as_str()),
        ("en", "mock/script")
    );

    // No model at all: only the saved one can answer.
    let without_model = open(dir.path(), false).await;
    let mut shown = String::new();
    let saved = without_model
        .translate("lease", &english, false, |text| {
            shown.push_str(text);
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(saved, TranslateOutcome::Saved(made.clone()));
    assert_eq!(shown, made.text);
    let again = without_model
        .translate("lease", &english, true, |_| Ok(()))
        .await;
    assert!(again.is_err(), "asked for a new one");

    engine
        .index(&record("lease", "Sechs Monate.\n"))
        .await
        .unwrap();
    let stale = without_model
        .translate("lease", &english, false, |_| Ok(()))
        .await;
    assert!(stale.is_err(), "the saved one is out of date");
    let new = engine.translate("lease", &english, false, |_| Ok(())).await;
    assert!(matches!(new, Ok(TranslateOutcome::Made(new)) if new.current));
}

#[tokio::test]
async fn nothing_is_saved_when_the_work_stops_or_there_is_nothing_to_translate() {
    let dir = tempfile::tempdir().unwrap();
    let engine = open(dir.path(), true).await;
    let english = Language::new("en").unwrap();
    engine
        .index(&record("lease", "Drei Monate."))
        .await
        .unwrap();

    let stopped = engine
        .translate("lease", &english, false, |_| {
            Err(std::io::Error::other("closed").into())
        })
        .await;
    assert!(matches!(stopped, Err(Error::Io(_))));
    assert!(engine.store().translation("lease", "en").unwrap().is_none());

    let missing = engine
        .translate("nowhere", &english, false, |_| Ok(()))
        .await;
    assert_eq!(missing.unwrap(), TranslateOutcome::NotFound);

    engine
        .store()
        .insert_source(&record("scan", " \n"), "h")
        .unwrap();
    let empty = engine.translate("scan", &english, false, |_| Ok(())).await;
    assert!(matches!(empty, Err(Error::Parse(_))), "{empty:?}");
}

/// A desktop app runs it on another thread.
#[tokio::test]
async fn the_work_can_be_spawned() {
    let dir = tempfile::tempdir().unwrap();
    let engine = std::sync::Arc::new(open(dir.path(), true).await);
    let work = tokio::spawn(async move {
        let language = Language::new("fr").unwrap();
        engine
            .translate("nowhere", &language, false, |_| Ok(()))
            .await
    });
    assert_eq!(work.await.unwrap().unwrap(), TranslateOutcome::NotFound);
}

#[tokio::test]
async fn a_document_in_the_language_already_is_not_copied() {
    let dir = tempfile::tempdir().unwrap();
    let engine = open(dir.path(), true).await;
    let [english, british, spanish] =
        ["en", "en-GB", "es"].map(|code| Language::new(code).unwrap());
    let lease = "The notice period for the lease is three months to the end of a month.";
    for (id, content) in [("lease", lease), ("numbers", "2024-01-03;149.90;12")] {
        engine.index(&record(id, content)).await.unwrap();
    }

    for language in [&english, &british] {
        let mut shown = String::new();
        let outcome = engine.translate("lease", language, false, |text| {
            shown.push_str(text);
            Ok(())
        });
        assert_eq!(outcome.await.unwrap(), TranslateOutcome::SameLanguage);
        assert_eq!(shown, lease);
        let added = engine.add_translation("lease", language).await.unwrap();
        assert_eq!(added, TranslateOutcome::SameLanguage);
        let saved = engine.store().translation("lease", language.code());
        assert!(saved.unwrap().is_none());
    }

    let made = engine.add_translation("lease", &spanish).await.unwrap();
    assert!(matches!(made, TranslateOutcome::Made(_)), "{made:?}");
    let saved = engine.add_translation("lease", &spanish).await.unwrap();
    assert!(matches!(saved, TranslateOutcome::Saved(_)), "{saved:?}");
    for (id, outcome) in [
        ("numbers", TranslateOutcome::UnknownLanguage),
        ("nowhere", TranslateOutcome::NotFound),
    ] {
        assert_eq!(engine.add_translation(id, &spanish).await.unwrap(), outcome);
    }

    // The way out when the language was taken for the wrong one.
    let forced = engine.translate("lease", &english, true, |_| Ok(())).await;
    assert!(
        matches!(forced, Ok(TranslateOutcome::Made(_))),
        "{forced:?}"
    );
}
