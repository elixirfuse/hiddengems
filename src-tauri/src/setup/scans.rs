//! Finding the scanned pages of PDFs by what they show: an addition to the search model.

use hiddengems_core::config::Config;
use hiddengems_core::models::{self, ModelEntry, VISION_MODEL_NAME};

use super::{LOCAL_PROVIDER, Part, installed, part};

pub(super) fn scan_models() -> Vec<ModelEntry> {
    models::catalog_entry(VISION_MODEL_NAME)
        .into_iter()
        .collect()
}

/// `None` for other search models, which have no part for pictures.
pub(super) fn scans(config: &Config) -> Option<Part> {
    let possible = config.embedding_provider.trim() == LOCAL_PROVIDER;
    let models = scan_models();
    let ready = |entry: &ModelEntry| installed(&config.models_dir(), entry);
    possible.then(|| part(models.iter().all(ready), &models))
}
