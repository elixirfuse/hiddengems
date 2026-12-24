//! What an [`Engine`](crate::Engine) needs besides the configuration file: secrets, and
//! paths that depend on how a program is packaged.

use std::ffi::OsString;
use std::path::PathBuf;

/// The variables [`EngineOptions::from_env`] reads.
pub const ENV_DUMMY: &str = "HG_EMBED_DUMMY";
pub const ENV_GEN_DUMMY: &str = "HG_GEN_DUMMY";
pub const ENV_MODEL_DIR: &str = "HG_TEST_MODEL_DIR";
pub const ENV_LLAMA_MODEL: &str = "HG_TEST_LLAMA_MODEL";
pub const ENV_ORT_DYLIB: &str = "HG_ORT_DYLIB";
pub const ENV_OPENAI_KEY: &str = "HG_OPENAI_API_KEY";
pub const ENV_GEMINI_KEY: &str = "HG_GEMINI_API_KEY";
/// For the servers in `[providers.external_*]`, when the keyring has no key for them.
pub const ENV_EMBEDDING_KEY: &str = "HG_EMBEDDING_API_KEY";
pub const ENV_ANSWER_KEY: &str = "HG_ANSWER_API_KEY";
pub const ENV_SPEECH_KEY: &str = "HG_SPEECH_API_KEY";
pub const ENV_OPENAI_GEN_MODEL: &str = "HG_OPENAI_GEN_MODEL";
pub const ENV_GEMINI_GEN_MODEL: &str = "HG_GEMINI_GEN_MODEL";

/// Secrets and paths passed in by the program. The default is empty: no keys, ONNX Runtime
/// from the system, models from the configured folder.
///
/// A key alone never turns a cloud provider on; the configuration has to name it.
#[derive(Clone, Default)]
pub struct EngineOptions {
    /// The ONNX Runtime library. A process can load only one, so the first engine that
    /// needs it decides.
    pub onnx_runtime: Option<PathBuf>,
    pub openai_api_key: Option<String>,
    pub gemini_api_key: Option<String>,
    /// For `[providers.external_embedding]`, if the server wants a key. The OpenAI key is
    /// never used in its place: the address can be anyone's. With the `keyring` feature a
    /// key saved for the address comes first ([`crate::servers::key_for`]).
    pub embedding_api_key: Option<String>,
    /// The same for `[providers.external_answers]`.
    pub answer_api_key: Option<String>,
    /// For `[providers.external_speech]`. An engine does not record; this is here so that a
    /// program that does finds all its keys in one place.
    pub speech_api_key: Option<String>,
    /// Which cloud model answers, when it is not the default one.
    pub openai_answer_model: Option<String>,
    pub gemini_answer_model: Option<String>,
    /// A folder with `model.onnx` and `tokenizer.model` to use in place of the one in the
    /// models folder. It is not protected from, or touched by, `hgem models gc`. Passages are
    /// still measured with the tokenizer in the models folder, or in characters without one.
    pub search_model_dir: Option<PathBuf>,
    /// A GGUF file that wins over `providers.local_llama`.
    pub answer_model_file: Option<PathBuf>,
    /// The program ends soon, like a command. The Neural Engine is then used only once
    /// [`crate::setup::prepare_core_ml`] has run, and for more than a few passages. Otherwise an
    /// engine does that long setup on the side while it is open.
    pub short_lived: bool,
    /// Fake models, for tests. Never index real files with the first one.
    pub fake_search_model: bool,
    pub fake_answer_model: bool,
}

impl EngineOptions {
    /// The options `hgem` uses. An empty variable counts as not set.
    pub fn from_env() -> Self {
        Self::from_vars(&|name| std::env::var_os(name))
    }

    fn from_vars(var: &dyn Fn(&str) -> Option<OsString>) -> Self {
        let text = |name| {
            var(name)
                .and_then(|value| value.into_string().ok())
                .filter(|value| !value.trim().is_empty())
        };
        let path = |name| {
            var(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        let on = |name| var(name).is_some_and(|value| value == "1");
        Self {
            onnx_runtime: path(ENV_ORT_DYLIB),
            openai_api_key: text(ENV_OPENAI_KEY),
            gemini_api_key: text(ENV_GEMINI_KEY),
            embedding_api_key: text(ENV_EMBEDDING_KEY),
            answer_api_key: text(ENV_ANSWER_KEY),
            speech_api_key: text(ENV_SPEECH_KEY),
            openai_answer_model: text(ENV_OPENAI_GEN_MODEL),
            gemini_answer_model: text(ENV_GEMINI_GEN_MODEL),
            search_model_dir: path(ENV_MODEL_DIR),
            answer_model_file: path(ENV_LLAMA_MODEL),
            short_lived: false,
            fake_search_model: on(ENV_DUMMY),
            fake_answer_model: on(ENV_GEN_DUMMY),
        }
    }
}

/// Keys must not reach a log.
impl std::fmt::Debug for EngineOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let secret = |key: &Option<String>| key.as_ref().map(|_| "<redacted>");
        f.debug_struct("EngineOptions")
            .field("onnx_runtime", &self.onnx_runtime)
            .field("openai_api_key", &secret(&self.openai_api_key))
            .field("gemini_api_key", &secret(&self.gemini_api_key))
            .field("embedding_api_key", &secret(&self.embedding_api_key))
            .field("answer_api_key", &secret(&self.answer_api_key))
            .field("speech_api_key", &secret(&self.speech_api_key))
            .field("openai_answer_model", &self.openai_answer_model)
            .field("gemini_answer_model", &self.gemini_answer_model)
            .field("search_model_dir", &self.search_model_dir)
            .field("answer_model_file", &self.answer_model_file)
            .field("short_lived", &self.short_lived)
            .field("fake_search_model", &self.fake_search_model)
            .field("fake_answer_model", &self.fake_answer_model)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_variables_count_as_unset_and_keys_stay_out_of_debug() {
        let options = EngineOptions::from_vars(&|name| match name {
            ENV_OPENAI_KEY => Some("sk-secret".into()),
            ENV_EMBEDDING_KEY | ENV_ANSWER_KEY | ENV_SPEECH_KEY => Some("sk-secret".into()),
            ENV_GEMINI_KEY => Some("  ".into()),
            ENV_ORT_DYLIB => Some("".into()),
            ENV_MODEL_DIR => Some("/models/x".into()),
            ENV_DUMMY => Some("0".into()),
            ENV_GEN_DUMMY => Some("1".into()),
            _ => None,
        });
        assert_eq!(options.openai_api_key.as_deref(), Some("sk-secret"));
        assert_eq!(options.gemini_api_key, None);
        assert_eq!(options.onnx_runtime, None);
        assert_eq!(options.search_model_dir, Some("/models/x".into()));
        assert!(!options.fake_search_model && options.fake_answer_model);
        let shown = format!("{options:?}");
        assert!(!shown.contains("sk-secret"), "{shown}");
        assert!(shown.contains("<redacted>"), "{shown}");
    }

    #[cfg(feature = "local-llama")]
    #[test]
    fn the_llama_variable_is_the_one_the_provider_names() {
        use hiddengems_providers::generation::local_llama::ENV_MODEL_FILE;
        assert_eq!(ENV_LLAMA_MODEL, ENV_MODEL_FILE);
    }
}
