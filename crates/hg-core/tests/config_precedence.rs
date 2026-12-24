//! Config layering, end to end through the public loader
//! (spec 20 "Config precedence": CLI flags > `HG_*` > project file > user file > defaults).

use std::path::{Path, PathBuf};

use hiddengems_core::config::{
    CONFIG_FILENAME, Config, ConfigSources, ENV_CHUNK_OVERLAP, ENV_CHUNK_TOKENS, ENV_DATA_DIR,
    ENV_DIMENSIONS, ENV_EMBEDDING_PROVIDER, ENV_GENERATION_PROVIDER, ENV_MIN_SIMILARITY,
    ENV_MODELS_DIR, ENV_OFFLINE, ENV_TOP_K, Overrides,
};
use hiddengems_core::{Error, Result};

type Env<'a> = &'a [(&'a str, &'a str)];

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// A user-level file inside the fixture, so the real platform config dir is never read.
    fn user_file(&self, body: &str) -> PathBuf {
        self.write("user/hiddengems.toml", body)
    }

    fn project_file(&self, body: &str) -> PathBuf {
        self.write(CONFIG_FILENAME, body)
    }

    fn write(&self, relative: &str, body: &str) -> PathBuf {
        let path = self.path().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    fn load(&self, env: Env<'_>) -> Result<Config> {
        self.load_from(self.path(), env)
    }

    fn load_from(&self, cwd: &Path, env: Env<'_>) -> Result<Config> {
        // An explicit (absent) user file keeps the test off the real platform config dir.
        let user_file = self.path().join("user/hiddengems.toml");
        Config::load_from(&ConfigSources {
            cwd,
            project_file: None,
            user_file: Some(&user_file),
            env: &|key| {
                env.iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| (*value).to_owned())
            },
        })
    }
}

#[test]
fn no_sources_yields_the_defaults() {
    let fx = Fixture::new();
    let config = fx.load(&[]).unwrap();
    assert_eq!(config, Config::default());
    assert_eq!(config.retrieval.top_k, 5);
    assert_eq!(config.retrieval.min_similarity, 0.0);
    assert_eq!(config.chunking.max_tokens_per_chunk, 480);
    assert_eq!(config.chunking.chunk_overlap, 5);
    assert_eq!(config.dimensions, 768);
    assert_eq!(config.embedding_provider, "local-onnx");
    assert_eq!(config.generation_provider, "local-llama");
    assert!(!config.offline);
}

#[test]
fn user_file_overrides_defaults_and_project_file_overrides_user_file() {
    let fx = Fixture::new();
    fx.user_file("[retrieval]\ntop_k = 4\n\n[chunking]\nchunk_overlap = 2\n");

    // User file alone.
    let config = fx.load(&[]).unwrap();
    assert_eq!(config.retrieval.top_k, 4);
    assert_eq!(config.chunking.chunk_overlap, 2);
    assert_eq!(config.chunking.max_tokens_per_chunk, 480);

    fx.project_file("[retrieval]\ntop_k = 8\n");

    // The project file wins where it speaks, and stays silent elsewhere: its sparse
    // `[retrieval]` table must not reset the user layer's `chunk_overlap`.
    let config = fx.load(&[]).unwrap();
    assert_eq!(config.retrieval.top_k, 8);
    assert_eq!(config.retrieval.min_similarity, 0.0);
    assert_eq!(config.chunking.chunk_overlap, 2);
    assert_eq!(config.chunking.max_tokens_per_chunk, 480);
}

#[test]
fn nearest_project_file_wins() {
    let fx = Fixture::new();
    fx.write("root/hiddengems.toml", "[retrieval]\ntop_k = 2\n");
    fx.write("root/sub/hiddengems.toml", "[retrieval]\ntop_k = 7\n");
    let nested = fx.write("root/sub/deeper/note.txt", "");
    let sibling = fx.write("root/other/note.txt", "");

    let config = fx.load_from(nested.parent().unwrap(), &[]).unwrap();
    assert_eq!(config.retrieval.top_k, 7);
    let config = fx.load_from(sibling.parent().unwrap(), &[]).unwrap();
    assert_eq!(config.retrieval.top_k, 2);
}

#[test]
fn env_overrides_files_and_cli_flags_override_env() {
    let fx = Fixture::new();
    fx.project_file("[retrieval]\ntop_k = 8\n\n[chunking]\nchunk_overlap = 3\n");
    let env = &[(ENV_TOP_K, "3"), (ENV_CHUNK_OVERLAP, "1")];

    let config = fx.load(env).unwrap();
    assert_eq!(config.retrieval.top_k, 3);
    assert_eq!(config.chunking.chunk_overlap, 1);

    let mut config = fx.load(env).unwrap();
    Overrides {
        top_k: Some(1),
        ..Overrides::default()
    }
    .apply(&mut config)
    .unwrap();
    assert_eq!(config.retrieval.top_k, 1);
    // A flag that was not passed leaves the env layer in place.
    assert_eq!(config.chunking.chunk_overlap, 1);
}

#[test]
fn every_env_key_maps_to_its_setting() {
    let fx = Fixture::new();
    let config = fx
        .load(&[
            (ENV_DATA_DIR, "/tmp/hg-data"),
            (ENV_MODELS_DIR, "/tmp/hg-models"),
            (ENV_DIMENSIONS, "1536"),
            (ENV_EMBEDDING_PROVIDER, "openai"),
            (ENV_GENERATION_PROVIDER, "gemini"),
            (ENV_OFFLINE, "YES"),
            (ENV_TOP_K, "12"),
            (ENV_MIN_SIMILARITY, "0.25"),
            (ENV_CHUNK_TOKENS, "256"),
            (ENV_CHUNK_OVERLAP, "16"),
        ])
        .unwrap();

    assert_eq!(config.data_dir, PathBuf::from("/tmp/hg-data"));
    assert_eq!(config.models_dir(), PathBuf::from("/tmp/hg-models"));
    assert_eq!(
        config.db_path(),
        PathBuf::from("/tmp/hg-data/hiddengems.db")
    );
    assert_eq!(config.dimensions, 1536);
    assert_eq!(config.embedding_provider, "openai");
    assert_eq!(config.generation_provider, "gemini");
    assert!(config.offline);
    assert_eq!(config.retrieval.top_k, 12);
    assert_eq!(config.retrieval.min_similarity, 0.25);
    assert_eq!(config.chunking.max_tokens_per_chunk, 256);
    assert_eq!(config.chunking.chunk_overlap, 16);
}

#[test]
fn models_dir_follows_data_dir_unless_pinned() {
    let fx = Fixture::new();
    let config = fx.load(&[]).unwrap();
    assert_eq!(config.models_dir(), config.data_dir.join("models"));

    let config = fx.load(&[(ENV_DATA_DIR, "/tmp/hg-data")]).unwrap();
    assert_eq!(config.models_dir(), PathBuf::from("/tmp/hg-data/models"));

    let config = fx
        .load(&[
            (ENV_DATA_DIR, "/tmp/hg-data"),
            (ENV_MODELS_DIR, "/opt/models"),
        ])
        .unwrap();
    assert_eq!(config.models_dir(), PathBuf::from("/opt/models"));
}

#[test]
fn an_invalid_env_value_is_an_error_naming_the_key() {
    let fx = Fixture::new();
    let err = fx.load(&[(ENV_TOP_K, "many")]).unwrap_err();
    match &err {
        Error::Config { key, message } => {
            assert_eq!(key, ENV_TOP_K);
            assert!(message.contains(r#""many""#), "{message}");
            assert!(message.contains("positive integer"), "{message}");
        }
        other => panic!("expected a config error, got {other:?}"),
    }
    assert!(fx.load(&[(ENV_MIN_SIMILARITY, "high")]).is_err());
    assert!(fx.load(&[(ENV_OFFLINE, "maybe")]).is_err());
    assert!(fx.load(&[(ENV_CHUNK_OVERLAP, "-1")]).is_err());
}

#[test]
fn an_unknown_key_is_rejected_instead_of_silently_ignored() {
    let fx = Fixture::new();
    fx.project_file("[retrieval]\ntopk = 5\n");
    let err = fx.load(&[]).unwrap_err();
    match &err {
        Error::Config { key, message } => {
            assert_eq!(key, "hiddengems.toml");
            assert!(message.contains("unknown field"), "{message}");
            assert!(message.contains("topk"), "{message}");
        }
        other => panic!("expected a config error, got {other:?}"),
    }
}

#[test]
fn an_unparsable_file_is_an_error_naming_the_file() {
    let fx = Fixture::new();
    let path = fx.project_file("[retrieval\ntop_k = 5\n");
    let err = fx.load(&[]).unwrap_err();
    assert!(
        matches!(&err, Error::Config { key, .. } if key == &path.display().to_string()),
        "{err:?}"
    );
}

#[test]
fn an_explicit_project_file_replaces_the_upward_search() {
    let fx = Fixture::new();
    fx.project_file("[retrieval]\ntop_k = 2\n");
    let explicit = fx.write("elsewhere/hiddengems.toml", "[retrieval]\ntop_k = 9\n");

    let config = Config::load_from(&ConfigSources {
        cwd: fx.path(),
        project_file: Some(&explicit),
        user_file: None,
        env: &|_| None,
    })
    .unwrap();
    assert_eq!(config.retrieval.top_k, 9);
}

#[test]
fn a_setting_that_breaks_a_structural_rule_is_rejected_at_every_layer() {
    let fx = Fixture::new();
    let key = "chunking.chunk_overlap";

    // CLI layer, on a valid config.
    let mut config = fx.load(&[]).unwrap();
    assert!(matches!(
        Overrides { chunk_overlap: Some(480), ..Overrides::default() }.apply(&mut config),
        Err(Error::Config { key: k, .. }) if k == key
    ));
    // The rejected flag did not leak into the live config.
    assert_eq!(config.chunking.chunk_overlap, 5);

    // File layer.
    fx.project_file("[chunking]\nchunk_overlap = 480\n");
    assert!(matches!(fx.load(&[]), Err(Error::Config { key: k, .. }) if k == key));

    // Env layer, on a fixture whose files are valid.
    let fx = Fixture::new();
    assert!(
        matches!(fx.load(&[(ENV_TOP_K, "0")]), Err(Error::Config { key: k, .. }) if k == ENV_TOP_K)
    );
    assert!(matches!(
        fx.load(&[(ENV_EMBEDDING_PROVIDER, "  ")]),
        Err(Error::Config { key: k, .. }) if k == ENV_EMBEDDING_PROVIDER
    ));
}

#[test]
fn an_env_value_that_breaks_a_rule_is_reported_against_its_variable() {
    let fx = Fixture::new();

    // The variable set the value that breaks the rule: name it.
    fx.project_file("[chunking]\nmax_tokens_per_chunk = 100\n");
    assert!(matches!(
        fx.load(&[(ENV_CHUNK_OVERLAP, "200")]),
        Err(Error::Config { key: k, .. }) if k == ENV_CHUNK_OVERLAP
    ));

    // The offending value came from the file and the variable only invalidated it: the
    // variable did not set that setting, so keep the setting's name.
    fx.project_file("[chunking]\nchunk_overlap = 50\n");
    assert!(matches!(
        fx.load(&[(ENV_CHUNK_TOKENS, "20")]),
        Err(Error::Config { key: k, .. }) if k == "chunking.chunk_overlap"
    ));
}

#[test]
fn explicit_missing_config_file_is_an_error() {
    let fx = Fixture::new();
    let missing = fx.path().join("does-not-exist.toml");
    let err = Config::load_from(&ConfigSources {
        cwd: fx.path(),
        project_file: Some(&missing),
        user_file: None,
        env: &|_| None,
    })
    .unwrap_err();
    assert!(
        matches!(&err, Error::Config { key, .. } if key == &missing.display().to_string()),
        "{err:?}"
    );
}

#[test]
fn empty_dir_env_vars_and_infinite_backoff_multiplier_are_rejected() {
    let fx = Fixture::new();
    assert!(matches!(
        fx.load(&[(ENV_DATA_DIR, "   ")]),
        Err(Error::Config { key: k, .. }) if k == ENV_DATA_DIR
    ));
    assert!(matches!(
        fx.load(&[(ENV_MODELS_DIR, "")]),
        Err(Error::Config { key: k, .. }) if k == ENV_MODELS_DIR
    ));

    let mut config = Config::default();
    config.providers.chain.backoff.multiplier = f64::INFINITY;
    assert!(matches!(
        config.validate().unwrap_err(),
        Error::Config { key, .. } if key == "providers.chain.backoff.multiplier"
    ));
}
