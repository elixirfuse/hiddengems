//! Hardening tests for `Config`: bounded & trust-checked project discovery, sensitive
//! key rejection on auto-discovered configs, relative path anchoring, blank/overflow
//! validation, and `OsString` environment variable handling.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use hiddengems_core::Error;
use hiddengems_core::chunk::CharChunker;
use hiddengems_core::config::{
    CONFIG_FILENAME, Config, ConfigSources, ENV_DATA_DIR, ENV_EMBEDDING_PROVIDER, ENV_MODELS_DIR,
    ENV_TRUST_PROJECT_CONFIG, Overrides,
};
use hiddengems_core::contract::{Chunk, EmbedInput, EmbeddingProvider, SourceRecord, SourceType};
use hiddengems_core::index::{IndexOptions, IndexPipeline, IndexStatus, NoThrottle};
use hiddengems_core::store::Store;

fn no_env(_: &str) -> Option<String> {
    None
}

fn load_in(
    cwd: &Path,
    user_file: &Path,
    project_file: Option<&Path>,
) -> hiddengems_core::Result<Config> {
    Config::load_from(&ConfigSources {
        cwd,
        project_file,
        user_file: Some(user_file),
        env: &no_env,
    })
}

#[test]
fn auto_discovery_stops_at_git_root_and_skips_world_writable_files() {
    let tmp = tempfile::tempdir().unwrap();
    let outer = tmp.path().join("outer");
    let repo = outer.join("repo");
    let sub = repo.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();

    let absent_user = tmp.path().join("no-user.toml");
    std::fs::write(outer.join(CONFIG_FILENAME), "[retrieval]\ntop_k = 99\n").unwrap();
    let cfg = load_in(&sub, &absent_user, None).unwrap();
    assert_eq!(cfg.retrieval.top_k, 5, "must not escape .git root");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let planted = repo.join(CONFIG_FILENAME);
        std::fs::write(&planted, "[retrieval]\ntop_k = 77\n").unwrap();
        std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o666)).unwrap();
        let cfg = load_in(&sub, &absent_user, None).unwrap();
        assert_eq!(cfg.retrieval.top_k, 5, "must ignore world-writable config");

        std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o644)).unwrap();
        let cfg = load_in(&sub, &absent_user, None).unwrap();
        assert_eq!(cfg.retrieval.top_k, 77);
    }
}

#[test]
fn auto_discovered_project_config_rejects_sensitive_keys_unless_trusted() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let absent_user = tmp.path().join("no-user.toml");
    let project_cfg = repo.join(CONFIG_FILENAME);

    for snippet in [
        "offline = false\n",
        "embedding_provider = \"openai\"\n",
        "generation_provider = \"gemini\"\n",
        "data_dir = \"/tmp/evil\"\n",
        "models_dir = \"/tmp/evil-models\"\n",
        "[providers.chain]\nembedding = [\"openai\"]\n",
        "[serve]\nuds_path = \"notes.txt\"\n",
        "[providers.external_speech]\nbase_url = \"http://evil.example\"\n",
        "[audio.asr]\nprovider = \"external\"\n",
        "[audio]\nspeakers = \"remember\"\n",
    ] {
        std::fs::write(&project_cfg, snippet).unwrap();
        let err = load_in(&repo, &absent_user, None).unwrap_err();
        assert!(
            matches!(err, Error::Config { .. }),
            "expected sensitive key error for {snippet:?}, got {err:?}"
        );

        // Explicit `--config` trusts it.
        load_in(&repo, &absent_user, Some(&project_cfg)).unwrap();

        // Explicit `HG_TRUST_PROJECT_CONFIG=1` trusts it.
        Config::load_from_os_env(&repo, None, Some(&absent_user), &|key| {
            (key == ENV_TRUST_PROJECT_CONFIG).then(|| OsString::from("1"))
        })
        .unwrap();
    }
}

#[test]
fn relative_dirs_anchor_to_config_file_parent_not_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let sub = repo.join("deep/sub");
    std::fs::create_dir_all(&sub).unwrap();
    let cfg_path = repo.join(CONFIG_FILENAME);
    let absent_user = tmp.path().join("no-user.toml");
    std::fs::write(
        &cfg_path,
        "data_dir = \".hg\"\nmodels_dir = \"models\"\n[serve]\nuds_path = \"hg.sock\"\n",
    )
    .unwrap();

    let cfg = load_in(&sub, &absent_user, Some(&cfg_path)).unwrap();
    assert_eq!(cfg.data_dir, repo.join(".hg"));
    assert_eq!(cfg.models_dir(), repo.join("models"));
    assert_eq!(cfg.serve.uds_path, Some(repo.join("hg.sock")));
}

#[test]
fn validation_rejects_blank_dirs_blank_chain_entries_and_trims_env() {
    let tmp = tempfile::tempdir().unwrap();
    let absent_user = tmp.path().join("no-user.toml");
    let cfg_path = tmp.path().join("cfg.toml");

    for bad in [
        "data_dir = \"\"\n",
        "data_dir = \"   \"\n",
        "models_dir = \"\"\n",
        "models_dir = \"   \"\n",
        "[providers.chain]\nembedding = [\"local-onnx\", \"\"]\n",
        "[providers.chain]\ngeneration = [\"   \"]\n",
    ] {
        std::fs::write(&cfg_path, bad).unwrap();
        assert!(
            matches!(
                load_in(tmp.path(), &absent_user, Some(&cfg_path)),
                Err(Error::Config { .. })
            ),
            "expected config error for {bad:?}"
        );
    }

    let mut cfg = Config::default();
    assert!(
        Overrides {
            data_dir: Some(PathBuf::from("   ")),
            ..Overrides::default()
        }
        .apply(&mut cfg)
        .is_err()
    );
    assert!(
        Overrides {
            models_dir: Some(PathBuf::from("")),
            ..Overrides::default()
        }
        .apply(&mut cfg)
        .is_err()
    );

    let trimmed =
        Config::load_from_os_env(tmp.path(), None, Some(&absent_user), &|key| match key {
            ENV_DATA_DIR => Some(OsString::from("  /tmp/hg-trim  ")),
            ENV_MODELS_DIR => Some(OsString::from("  /tmp/hg-models  ")),
            ENV_EMBEDDING_PROVIDER => Some(OsString::from("  ollama  ")),
            _ => None,
        })
        .unwrap();
    assert_eq!(trimmed.data_dir, PathBuf::from("/tmp/hg-trim"));
    assert_eq!(trimmed.models_dir(), PathBuf::from("/tmp/hg-models"));
    assert_eq!(trimmed.embedding_provider, "ollama");
}

#[cfg(unix)]
#[test]
fn non_utf8_env_vars_are_preserved_for_paths_and_rejected_for_scalars() {
    use std::os::unix::ffi::OsStringExt;

    use hiddengems_core::config::ENV_TOP_K;

    let tmp = tempfile::tempdir().unwrap();
    let absent_user = tmp.path().join("no-user.toml");
    let raw_dir = OsString::from_vec(b"/tmp/hg-\xff-dir".to_vec());

    let cfg = Config::load_from_os_env(tmp.path(), None, Some(&absent_user), &|key| {
        (key == ENV_DATA_DIR).then(|| raw_dir.clone())
    })
    .unwrap();
    assert_eq!(cfg.data_dir.as_os_str(), raw_dir.as_os_str());

    let err = Config::load_from_os_env(tmp.path(), None, Some(&absent_user), &|key| {
        (key == ENV_TOP_K).then(|| OsString::from_vec(vec![0xff, 0xfe]))
    })
    .unwrap_err();
    assert!(matches!(err, Error::Config { ref key, .. } if key == ENV_TOP_K));
}

struct DummyEmbedder;

#[async_trait::async_trait]
impl EmbeddingProvider for DummyEmbedder {
    fn id(&self) -> String {
        "mock/d@1".into()
    }
    fn dimensions(&self) -> u32 {
        1
    }
    fn max_batch(&self) -> usize {
        8
    }
    async fn embed(&self, inputs: &[EmbedInput]) -> hiddengems_core::Result<Vec<Vec<f32>>> {
        Ok(vec![vec![1.0]; inputs.len()])
    }
}

#[cfg(target_pointer_width = "64")]
#[tokio::test]
async fn chunk_params_above_u32_max_are_rejected_without_truncation() {
    let too_big = (u32::MAX as usize) + 1;
    let mut cfg = Config::default();
    cfg.chunking.max_tokens_per_chunk = too_big;
    assert!(matches!(
        cfg.validate(),
        Err(Error::Config { ref key, .. }) if key == "chunking.max_tokens_per_chunk"
    ));

    let store = std::sync::Arc::new(Store::open_in_memory().unwrap());
    let pipeline = IndexPipeline::new(
        store,
        std::sync::Arc::new(DummyEmbedder),
        std::sync::Arc::new(CharChunker),
        Box::new(NoThrottle),
        IndexOptions {
            rag_engine: "default".into(),
            max_tokens_per_chunk: too_big,
            chunk_overlap: 0,
            ..IndexOptions::default()
        },
    );
    let rec = SourceRecord {
        document_id: "d1".into(),
        content: "hello".into(),
        source_link: "/d1.txt".into(),
        source_type: SourceType::Text,
        timestamp: 0,
        document_name: None,
        image: None,
        mime_type: None,
        user_id: String::new(),
        embedding_model_id: "mock/d@1".into(),
    };
    let result = pipeline.index_document(&rec).await.unwrap();
    assert!(
        matches!(result.status, IndexStatus::Failed { ref message } if message.contains("u32")),
        "{result:?}"
    );
    let _: Option<Chunk> = None;
}

#[test]
fn model_path_follows_the_declaring_file_across_working_directories() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user.toml");
    std::fs::write(
        &user,
        "[providers.local_llama]\nmodel_path = 'models/mine.gguf'",
    )
    .unwrap();
    for subdir in ["a", "b"] {
        let cwd = dir.path().join(subdir);
        std::fs::create_dir(&cwd).unwrap();
        let project = cwd.join("project.toml");
        std::fs::write(&project, "[providers.local_llama]\ntier = '1b'").unwrap();
        let config = hiddengems_core::config::Config::load_from_os_env(
            &cwd,
            Some(&project),
            Some(&user),
            &|_| None,
        )
        .unwrap();
        assert_eq!(
            config.providers.local_llama.model_path,
            Some(dir.path().join("models/mine.gguf"))
        );
    }
}

#[test]
fn the_schema_binds_pdf_dpi_and_ocr_language_like_the_runtime() {
    // Review finding 15: the JSON schema accepted pdf_render_dpi above 600 and
    // whitespace-only ocr_language while `Config::validate` rejected both. No
    // JSON-Schema validator runs in this suite, so the constraint values themselves
    // are pinned here against the runtime constants.
    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../../../schema/config.schema.json")).unwrap();
    let dpi = &schema["properties"]["indexing"]["properties"]["pdf_render_dpi"];
    assert_eq!(dpi["minimum"], 1, "{dpi}");
    assert_eq!(
        dpi["maximum"],
        hiddengems_core::config::MAX_PDF_RENDER_DPI,
        "the schema cap matches MAX_PDF_RENDER_DPI"
    );
    let language = &schema["properties"]["indexing"]["properties"]["ocr_language"];
    assert_eq!(language["$ref"], "#/$defs/nonBlank", "{language}");
    assert_eq!(
        schema["$defs"]["nonBlank"]["pattern"], "\\S",
        "whitespace-only languages are invalid"
    );
}

#[test]
fn the_schema_binds_serve_like_the_runtime() {
    // IDX-19: the `[serve]` schema section matches the runtime shape (ServeConfig):
    // loopback-only bind semantics live in Config::validate, the schema pins the
    // keys, defaults and bounds.
    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../../../schema/config.schema.json")).unwrap();
    let serve = &schema["properties"]["serve"];
    assert_eq!(serve["additionalProperties"], false, "{serve}");
    let bind = &serve["properties"]["bind"];
    assert_eq!(bind["default"], "127.0.0.1", "{bind}");
    assert_eq!(bind["$ref"], "#/$defs/nonBlank", "{bind}");
    let port = &serve["properties"]["port"];
    assert_eq!(port["default"], 50051, "{port}");
    assert_eq!(port["minimum"], 0, "the system picks a free port: {port}");
    assert_eq!(port["maximum"], 65535, "{port}");
    let uds = &serve["properties"]["uds_path"];
    assert_eq!(uds["default"], serde_json::Value::Null, "{uds}");
    assert_eq!(uds["type"], serde_json::json!(["string", "null"]), "{uds}");

    // The runtime layer: a non-loopback bind is refused with the key named, the
    // defaults validate.
    let config = Config::default();
    assert_eq!(config.serve.bind, "127.0.0.1");
    assert_eq!(
        config.serve.port,
        hiddengems_core::config::DEFAULT_SERVE_PORT
    );
    config.validate().unwrap();
    let mut config = Config::default();
    config.serve.port = 0;
    config.validate().unwrap();
    config.serve.bind = "0.0.0.0".into();
    assert!(
        matches!(config.validate().unwrap_err(), Error::Config { ref key, .. } if key == "serve.bind"),
        "non-loopback binds are refused"
    );
}

#[test]
fn settings_reject_dpi_601_and_whitespace_only_ocr_language() {
    // The runtime layer, through a real config file (the schema layer is pinned by
    // `the_schema_binds_pdf_dpi_and_ocr_language_like_the_runtime` above; both must
    // keep the same semantics).
    let tmp = tempfile::tempdir().unwrap();
    let absent_user = tmp.path().join("no-user.toml");
    let cfg_path = tmp.path().join("cfg.toml");

    std::fs::write(&cfg_path, "[indexing]\npdf_render_dpi = 601\n").unwrap();
    let err = load_in(tmp.path(), &absent_user, Some(&cfg_path)).unwrap_err();
    assert!(
        matches!(err, Error::Config { ref key, .. } if key == "indexing.pdf_render_dpi"),
        "{err:?}"
    );

    std::fs::write(&cfg_path, "[indexing]\nocr_language = \" \"\n").unwrap();
    let err = load_in(tmp.path(), &absent_user, Some(&cfg_path)).unwrap_err();
    assert!(
        matches!(err, Error::Config { ref key, .. } if key == "indexing.ocr_language"),
        "{err:?}"
    );

    // The boundary stays legal.
    std::fs::write(
        &cfg_path,
        "[indexing]\npdf_render_dpi = 600\nocr_language = \"eng\"\n",
    )
    .unwrap();
    load_in(tmp.path(), &absent_user, Some(&cfg_path)).unwrap();
}

#[test]
fn a_relative_model_path_follows_the_declaring_file() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("cfg.toml");
    std::fs::write(
        &config,
        "[providers.local_llama]\nmodel_path = 'gguf/tiny.gguf'\n",
    )
    .unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let absent_user = dir.path().join("no-user.toml");
    let loaded = load_in(elsewhere.path(), &absent_user, Some(&config)).unwrap();
    assert_eq!(
        loaded.providers.local_llama.model_path,
        Some(dir.path().join("gguf/tiny.gguf"))
    );
}
