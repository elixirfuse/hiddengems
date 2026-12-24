//! The CLI-flag layer (`hg-core/src/config`), on top of what [`super::layers`] loaded.

use std::path::PathBuf;

use super::settings::Config;
use crate::error::Result;

/// CLI flags, the highest-precedence layer. Field names match the config keys.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overrides {
    pub data_dir: Option<PathBuf>,
    pub db_path: Option<PathBuf>,
    pub models_dir: Option<PathBuf>,
    pub dimensions: Option<u32>,
    pub embedding_provider: Option<String>,
    pub generation_provider: Option<String>,
    pub offline: Option<bool>,
    pub top_k: Option<u32>,
    pub min_similarity: Option<f32>,
    pub chunk_tokens: Option<usize>,
    pub chunk_overlap: Option<usize>,
    /// Selects the `external` provider too, unless `embedding_provider` is also given.
    pub embedding_url: Option<String>,
    pub embedding_model: Option<String>,
    /// Selects the `external` provider too, unless `generation_provider` is also given.
    pub answer_url: Option<String>,
    pub answer_model: Option<String>,
}

fn trim_path(path: PathBuf) -> PathBuf {
    match path.into_os_string().into_string() {
        Ok(s) => PathBuf::from(s.trim()),
        Err(raw) => PathBuf::from(raw),
    }
}

impl Overrides {
    /// Applies these flags on top of `config` and re-validates. All or nothing.
    pub fn apply(self, config: &mut Config) -> Result<()> {
        let mut candidate = config.clone();
        self.assign_to(&mut candidate);
        candidate.validate()?;
        *config = candidate;
        Ok(())
    }

    fn assign_to(self, config: &mut Config) {
        if let Some(v) = self.data_dir {
            config.data_dir = trim_path(v);
        }
        if let Some(v) = self.db_path {
            config.db_path_override = Some(trim_path(v));
        }
        if let Some(v) = self.models_dir {
            config.models_dir_override = Some(trim_path(v));
        }
        if let Some(v) = self.dimensions {
            config.dimensions = v;
        }
        if let Some(v) = self.embedding_url {
            config.use_external_embedding(&v);
        }
        if let Some(v) = self.embedding_model {
            config.providers.external_embedding.set_model(&v);
        }
        if let Some(v) = self.embedding_provider {
            config.embedding_provider = v.trim().to_owned();
        }
        if let Some(v) = self.answer_url {
            config.use_external_answers(&v);
        }
        if let Some(v) = self.answer_model {
            config.providers.external_answers.model = Some(v.trim().to_owned());
        }
        if let Some(v) = self.generation_provider {
            config.generation_provider = v.trim().to_owned();
            config.use_generation_chain = false;
        }
        if let Some(v) = self.offline {
            config.offline = v;
        }
        if let Some(v) = self.top_k {
            config.retrieval.top_k = v;
        }
        if let Some(v) = self.min_similarity {
            config.retrieval.min_similarity = v;
        }
        if let Some(v) = self.chunk_tokens {
            config.chunking.max_tokens_per_chunk = v;
        }
        if let Some(v) = self.chunk_overlap {
            config.chunking.chunk_overlap = v;
        }
    }
}
