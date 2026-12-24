use hiddengems::embedder::core_ml_supported;
use hiddengems_core::models::{ANSWER_MODEL_NAME, COREML_MODEL_NAME};

use super::*;

#[test]
fn the_models_land_where_the_recorder_looks() {
    assert!(answer_model(&Config::default()).is_some());
    let dir = tempfile::tempdir().unwrap();
    let speech = speech_models(&Config {
        models_dir_override: Some(dir.path().to_owned()),
        ..Config::default()
    });
    assert_eq!(speech.len(), 2);
    for entry in &speech {
        let path = models::local_path(dir.path(), &entry.id, &entry.files[0]);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"stub").unwrap();
    }
    assert!(hiddengems_audio::silero::SileroVad::discover(dir.path()).is_ok());
    assert_eq!(speech[1].id, PARAKEET_MODEL_NAME);
    for file in &speech[1].files {
        std::fs::write(
            models::local_path(dir.path(), PARAKEET_MODEL_NAME, file),
            b"stub",
        )
        .unwrap();
    }
    assert!(hiddengems_audio::asr::parakeet::ParakeetAsr::installed(
        dir.path()
    ));
}

#[cfg(feature = "whisper")]
#[test]
fn whisper_stays_where_it_is_installed_or_needed() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config {
        models_dir_override: Some(dir.path().to_owned()),
        ..Config::default()
    };
    let download = |config: &Config| speech_models(config).pop().unwrap().id;
    assert_eq!(download(&config), PARAKEET_MODEL_NAME, "a new install");
    config.audio.asr.language = "ja".into();
    assert_eq!(download(&config), WHISPER_MODEL_NAME, "unknown to Parakeet");
    config.audio.asr.language = "de".into();

    let install = |id: &str| {
        for file in &models::catalog_entry(id).unwrap().files {
            let path = models::local_path(dir.path(), id, file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"stub").unwrap();
        }
    };
    install(WHISPER_MODEL_NAME);
    assert_eq!(transcriber::local(&config), Local::Whisper);
    assert!(transcriber::available(&config), "goes on as before");
    install(PARAKEET_MODEL_NAME);
    assert_eq!(transcriber::local(&config), Local::Parakeet);
    config.audio.asr.provider = "whisper".into();
    assert_eq!(transcriber::local(&config), Local::Whisper);
}

#[test]
fn the_search_download_includes_core_ml_exactly_where_it_can_run() {
    let ids: Vec<String> = search_models().into_iter().map(|entry| entry.id).collect();
    let mut expected = vec![LOCAL_MODEL_NAME];
    if core_ml_supported() {
        expected.push(COREML_MODEL_NAME);
    }
    assert_eq!(ids, expected);
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        assert!(!core_ml_supported());
    }
}

#[test]
fn scans_are_offered_only_where_they_can_be_searched() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config {
        models_dir_override: Some(dir.path().to_owned()),
        ..Config::default()
    };
    let offered = scans(&config).unwrap();
    assert!(!offered.ready && offered.bytes > 100_000_000);
    config.embedding_provider = EXTERNAL_PROVIDER.into();
    assert!(scans(&config).is_none(), "another search model");
}

#[test]
fn a_partial_file_does_not_count_as_installed() {
    let dir = tempfile::tempdir().unwrap();
    let entry = answer_model(&Config::default()).unwrap();
    assert!(!installed(dir.path(), &entry));
    let path = models::local_path(dir.path(), &entry.id, &entry.files[0]);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"too short").unwrap();
    assert!(!installed(dir.path(), &entry));
}

#[test]
fn model_cleanup_keeps_the_speech_models() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config {
        models_dir_override: Some(dir.path().to_owned()),
        ..Config::default()
    };
    // A model that is asked for by name, as its files are not in this folder.
    config.audio.asr.provider = "whisper".into();
    // As a download leaves them; the third shows that cleanup does delete here.
    let mut manifest = models::ModelManifest::load(dir.path()).unwrap();
    for id in ["silero-vad", "whisper", "unused"] {
        std::fs::create_dir(dir.path().join(id)).unwrap();
        manifest.models.entry(id.into()).or_default().revision = "pinned".into();
    }
    manifest.save(dir.path()).unwrap();

    hold_speech_models(&config);
    assert_eq!(models::gc(dir.path()).unwrap().models, ["unused"]);
    assert!(dir.path().join("whisper").is_dir());
    assert!(dir.path().join("silero-vad").is_dir());
}

#[test]
fn cloud_providers_are_named_unless_offline() {
    let mut config = Config {
        generation_provider: "openai".into(),
        ..Config::default()
    };
    let options = EngineOptions::default();
    assert_eq!(services(&config, &options), ["OpenAI"]);
    config.offline = true;
    assert!(services(&config, &options).is_empty());
    assert!(services(&Config::default(), &options).is_empty());
}

#[test]
fn external_servers_are_named_unless_they_are_this_computer() {
    let options = EngineOptions::default();
    let mut config = Config {
        embedding_provider: EXTERNAL_PROVIDER.into(),
        generation_provider: EXTERNAL_PROVIDER.into(),
        ..Config::default()
    };
    config.audio.asr.provider = EXTERNAL_PROVIDER.into();
    let ids = |config: &Config| -> Vec<String> {
        speech_models(config).into_iter().map(|m| m.id).collect()
    };
    assert_eq!(ids(&config), [VAD_MODEL_NAME], "no transcriber to download");
    for (url, named) in [
        ("http://192.168.1.4:8080/v1", Some("192.168.1.4")),
        ("http://localhost:1234/v1", None),
    ] {
        config.providers.external_embedding.base_url = Some(url.into());
        config.providers.external_answers.base_url = Some(url.into());
        config.providers.external_speech.base_url = Some(url.into());
        let named = named.map(str::to_owned);
        assert_eq!(speech_service(&config), named);
        assert_eq!(services(&config, &options), Vec::from_iter(named));
    }
    config.providers.external_speech.base_url = Some("http://host".into());
    config.audio.asr.provider = "whisper".into();
    assert_eq!(speech_service(&config), None, "configured but not used");
}

/// A pinned size is not replaced by a smaller one, so only its own file counts.
#[cfg(feature = "local-llama")]
#[test]
fn a_pinned_answer_model_needs_its_own_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config {
        models_dir_override: Some(dir.path().to_owned()),
        ..Config::default()
    };
    let installed = dir.path().join(ANSWER_MODEL_NAME);
    std::fs::create_dir(&installed).unwrap();
    std::fs::write(installed.join("model.gguf"), b"stub").unwrap();
    let options = EngineOptions::default();
    for (tier, ready) in [("auto", true), ("4b", true), ("12b", false), ("1b", false)] {
        config.providers.local_llama.tier = tier.into();
        assert_eq!(answers_ready(&config, &options), ready, "{tier}");
    }
}
