//! Searching photos and scanned pages by what they show, with a model that is an optional
//! addition to the local search model.

use std::path::Path;
use std::sync::Arc;

use hiddengems_core::config::Config;
use hiddengems_core::models::{self, VISION_MODEL_NAME};
use hiddengems_providers::embed::VisionEncoder;
use hiddengems_providers::embed::local_vision::budget;

/// The tokens each picture gets, or `None` when pictures are only searchable by their names.
/// Loads nothing, so a check of a watched folder can ask.
pub(crate) fn tokens(config: &Config) -> Option<u32> {
    let entry = models::catalog_entry(VISION_MODEL_NAME)?;
    let models_dir = config.models_dir();
    // The downloader renames a file into place only once it is complete and verified.
    let present = |file| models::local_path(&models_dir, &entry.id, file).is_file();
    // Other search models have their own vector space, which these vectors do not fit.
    let local = config.embedding_provider.trim() == "local-onnx";
    (local && entry.files.iter().all(present))
        .then(|| budget(config.indexing.vision_tokens_per_image))
}

/// The encoder for the local search model, when it is installed.
pub(crate) fn encoder(config: &Config, dylib: Option<&Path>) -> Option<Arc<VisionEncoder>> {
    let tokens = tokens(config)?;
    let models_dir = config.models_dir();
    if let Err(error) = models::reserve(&models_dir, VISION_MODEL_NAME, "index") {
        tracing::warn!("could not register the model reference: {error}");
    }
    let model_dir = models_dir.join(VISION_MODEL_NAME);
    Some(Arc::new(VisionEncoder::new(&model_dir, dylib, tokens)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_need_every_file_and_the_local_search_model() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config {
            data_dir: dir.path().to_owned(),
            ..Config::default()
        };
        assert_eq!(tokens(&config), None);
        let reader = crate::ingest::expected_reader(&config);

        let set = config.models_dir().join(VISION_MODEL_NAME);
        std::fs::create_dir_all(&set).unwrap();
        let entry = models::catalog_entry(VISION_MODEL_NAME).unwrap();
        for (index, file) in entry.files.iter().enumerate() {
            assert_eq!(tokens(&config), None, "{index} files are not enough");
            std::fs::write(set.join(file.local), "x").unwrap();
        }
        assert_eq!(tokens(&config), Some(280));
        let now = crate::ingest::expected_reader(&config);
        assert_ne!(reader, now, "watched folders look at their pictures again");
        config.indexing.vision_tokens_per_image = 150;
        assert_eq!(tokens(&config), Some(140));

        config.embedding_provider = "openai".into();
        assert_eq!(tokens(&config), None);
    }
}
