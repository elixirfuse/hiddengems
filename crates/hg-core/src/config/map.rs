//! The `[map]` configuration section (IDX-16, document map).
//!
//! The map places each document by the mean of its passages' embeddings, links similar ones
//! and groups them (see `crate::map`). The numbers that steer it live here. Read regardless
//! of build features, like the `[indexing]` keys: they only take effect under the `docmap`
//! feature. No `HG_*` env variables (matches the other section-scoped keys).

use serde::{Deserialize, Serialize};

#[cfg(test)]
use crate::config::Config;
use crate::error::{Error, Result};

/// The `[map]` section.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MapConfig {
    /// Cosine floor for links between documents. On L2-normalized embeddings 0.5 keeps "same
    /// topic" pairs and
    /// drops unrelated ones. Real libraries are often alike throughout, so each document
    /// also links to its ten nearest ones at most.
    pub edge_min_similarity: f32,
    /// Smallest number of clusters k-means may produce (cluster k bounds).
    pub k_min: u32,
    /// Largest number of clusters k-means may produce; the selection picks the k in
    /// `[k_min, k_max]` with the best mean silhouette score (ties to the smaller k).
    pub k_max: u32,
    /// Seed for the deterministic k-means initialization (splitmix64). Any value is
    /// allowed; equal seeds reproduce the same clusters bit for bit.
    pub seed: u64,
}

/// The edge-similarity default (see the field docs for the reconstruction note).
pub const DEFAULT_EDGE_MIN_SIMILARITY: f32 = 0.5;
/// Cluster-count bounds defaults.
pub const DEFAULT_K_MIN: u32 = 2;
pub const DEFAULT_K_MAX: u32 = 8;
/// Deterministic k-means seed default.
pub const DEFAULT_SEED: u64 = 0;

impl Default for MapConfig {
    fn default() -> Self {
        Self {
            edge_min_similarity: DEFAULT_EDGE_MIN_SIMILARITY,
            k_min: DEFAULT_K_MIN,
            k_max: DEFAULT_K_MAX,
            seed: DEFAULT_SEED,
        }
    }
}

impl MapConfig {
    /// Structural sanity checks, independent of which layer supplied a value.
    pub fn validate(&self) -> Result<()> {
        let check = |key: &str, ok: bool, message: &str| {
            if ok {
                Ok(())
            } else {
                Err(Error::config(key, message))
            }
        };
        check(
            "map.edge_min_similarity",
            (-1.0..=1.0).contains(&self.edge_min_similarity),
            "must be between -1.0 and 1.0",
        )?;
        check("map.k_min", self.k_min >= 1, "must be at least 1")?;
        check(
            "map.k_max",
            self.k_max >= self.k_min,
            "must be at least map.k_min",
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_deserialization_agree() {
        let from_empty: MapConfig = toml::from_str("").unwrap();
        assert_eq!(from_empty, MapConfig::default());
        assert_eq!(from_empty.edge_min_similarity, 0.5);
        assert_eq!(from_empty.k_min, 2);
        assert_eq!(from_empty.k_max, 8);
        assert_eq!(from_empty.seed, 0);
        from_empty.validate().unwrap();
    }

    #[test]
    fn validation_names_the_offending_key() {
        let config = MapConfig {
            edge_min_similarity: 1.5,
            ..MapConfig::default()
        };
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config { ref key, .. } if key == "map.edge_min_similarity"
        ));

        let config = MapConfig {
            k_min: 0,
            ..MapConfig::default()
        };
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config { ref key, .. } if key == "map.k_min"
        ));

        let config = MapConfig {
            k_min: 2,
            k_max: 1,
            ..MapConfig::default()
        };
        assert!(matches!(
            config.validate().unwrap_err(),
            Error::Config { ref key, .. } if key == "map.k_max"
        ));
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let error = toml::from_str::<MapConfig>("[map]\nnonsense = 1\n").unwrap_err();
        assert!(error.to_string().contains("unknown field"), "{error}");
    }

    #[test]
    fn the_section_layers_into_the_full_config() {
        // A file layer's `[map]` overrides only the keys it names; the rest keep the
        // defaults (the serde-default layering contract the config module owns).
        let config: Config =
            toml::from_str("[map]\nedge_min_similarity = 0.8\nseed = 42\n").unwrap();
        assert_eq!(config.map.edge_min_similarity, 0.8);
        assert_eq!(config.map.seed, 42);
        assert_eq!(config.map.k_min, 2);
        assert_eq!(config.map.k_max, 8);
        config.validate().unwrap();

        // Unknown keys are rejected at the full-config level too.
        let error = toml::from_str::<crate::config::Config>("[map]\nnonsense = 1\n").unwrap_err();
        assert!(error.to_string().contains("unknown field"), "{error}");
    }
}
