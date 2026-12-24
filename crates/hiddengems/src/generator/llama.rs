//! The local GGUF generators (feature `local-llama`): which installed tier to use, and
//! the RAM preflight with its step-down.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hiddengems_core::config::Config;
use hiddengems_core::contract::GenerationProvider;
use hiddengems_core::error::{Error, ProviderError, Result};
use hiddengems_core::models;
use hiddengems_providers::generation::local_llama::LocalLlamaProvider;
use hiddengems_providers::generation::preflight::{self, Decision, TIERS, Tier};

/// Who holds the model reservation while it generates.
const HOLDER: &str = "generate";

/// A tier whose GGUF is on disk.
struct Installed {
    tier: &'static Tier,
    path: PathBuf,
    bytes: u64,
}

/// The GGUF chosen for this run.
struct Chosen {
    path: PathBuf,
    /// The models folder and tier, when this run added the reservation. One that an
    /// earlier run registered is not ours to give up.
    newly_reserved: Option<(PathBuf, &'static str)>,
}

impl Chosen {
    /// Gives up a reservation this run added, because the model could not be used.
    fn release(&self) {
        if let Some((models_dir, slug)) = &self.newly_reserved {
            let _ = models::release(models_dir, slug, HOLDER);
        }
    }
}

/// The in-process GGUF runtime.
pub(super) fn local_llama(
    config: &Config,
    file: Option<&Path>,
) -> Result<Arc<dyn GenerationProvider>> {
    let llama = &config.providers.local_llama;
    // The program's choice wins, then an explicit configured path.
    let explicit = file.or(llama.model_path.as_deref());
    let chosen = choose(config, explicit, preflight::available_ram())?;
    let provider =
        LocalLlamaProvider::load(&chosen.path, llama).inspect_err(|_| chosen.release())?;
    Ok(Arc::new(provider))
}

/// The model file to use: an `explicit` path as is, otherwise the largest installed tier
/// that fits. Refuses when there is not enough free memory.
fn choose(config: &Config, explicit: Option<&Path>, free_ram: Option<u64>) -> Result<Chosen> {
    let Some(path) = explicit else {
        return choose_tier(config, free_ram, &installed_tiers(config)?);
    };
    match preflight::decide(free_ram, file_size(path), &[]) {
        Decision::Refuse { message } => Err(llama_error(message)),
        _ => Ok(Chosen {
            path: path.to_owned(),
            newly_reserved: None,
        }),
    }
}

/// The largest of `tiers` (largest first) that fits `free_ram`, reserved. Only the chosen
/// tier is reserved (IDX-17 refcounting): a reservation left on the one that did not fit
/// would keep `hgem models gc` from ever reclaiming it.
fn choose_tier(config: &Config, free_ram: Option<u64>, mut tiers: &[Installed]) -> Result<Chosen> {
    let models_dir = config.models_dir();
    while let Some((wanted, smaller)) = tiers.split_first() {
        let sizes: Vec<_> = smaller
            .iter()
            .map(|candidate| (candidate.tier.name, candidate.bytes))
            .collect();
        let index = match preflight::decide(free_ram, wanted.bytes, &sizes) {
            Decision::Proceed => 0,
            Decision::Downgrade { tier, message } => {
                tracing::warn!("{message}");
                tiers
                    .iter()
                    .position(|candidate| candidate.tier.name == tier)
                    .unwrap_or(0)
            }
            Decision::Refuse { message } => return Err(llama_error(message)),
        };
        let chosen = &tiers[index];
        // Reserved before the load, so an interleaved `hgem models gc` cannot collect the
        // file under it.
        match models::reserve(&models_dir, chosen.tier.slug, HOLDER) {
            Ok(newly_reserved) => {
                return Ok(Chosen {
                    path: chosen.path.clone(),
                    newly_reserved: newly_reserved.then_some((models_dir, chosen.tier.slug)),
                });
            }
            // Collected since the scan: the tiers below it are still candidates.
            Err(error) => {
                tracing::warn!("skipping the `{}` tier: {error}", chosen.tier.name);
                tiers = &tiers[index + 1..];
            }
        }
    }
    Err(no_gguf_model(config))
}

/// The installed tiers from the configured one down, largest first and never empty. An
/// explicit tier has to be installed itself: the smaller ones only serve the RAM
/// step-down.
fn installed_tiers(config: &Config) -> Result<Vec<Installed>> {
    let wanted = config.providers.local_llama.tier.as_str();
    let start = TIERS
        .iter()
        .position(|tier| tier.name == wanted)
        .unwrap_or(0);
    let installed: Vec<Installed> = TIERS[start..]
        .iter()
        .map(|tier| (tier, config.models_dir().join(tier.slug).join("model.gguf")))
        .filter(|(_, path)| path.is_file())
        .map(|(tier, path)| Installed {
            tier,
            bytes: file_size(&path),
            path,
        })
        .collect();
    match installed.first() {
        Some(first) if wanted == "auto" || first.tier.name == wanted => Ok(installed),
        _ => Err(no_gguf_model(config)),
    }
}

/// 0 when unreadable: the preflight then lets the load itself report the problem.
fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
}

fn llama_error(message: impl Into<String>) -> Error {
    Error::Provider(ProviderError::new("local-llama", message))
}

fn no_gguf_model(config: &Config) -> Error {
    llama_error(format!(
        "no GGUF model under {} for tier `{}` - run `hgem setup` to download one, or \
         set providers.local_llama.model_path",
        config.models_dir().display(),
        config.providers.local_llama.tier
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// File sizes standing in for GGUFs; the preflight only compares numbers.
    const BIG: u64 = 4000;
    const MID: u64 = 2000;
    const SMALL: u64 = 800;

    /// A models dir holding `tiers` as (name, size).
    fn setup(tier: &str, tiers: &[(&str, u64)]) -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config {
            data_dir: dir.path().to_path_buf(),
            ..Config::default()
        };
        config.providers.local_llama.tier = tier.to_owned();
        for (name, bytes) in tiers {
            let slug = slug(name);
            let model_dir = config.models_dir().join(slug);
            std::fs::create_dir_all(&model_dir).unwrap();
            std::fs::write(model_dir.join("model.gguf"), vec![0; *bytes as usize]).unwrap();
        }
        (dir, config)
    }

    fn slug(name: &str) -> &'static str {
        TIERS.iter().find(|tier| tier.name == name).unwrap().slug
    }

    /// The tier picked with this much memory.
    fn choose_with(config: &Config, free_ram: u64) -> Result<String> {
        let chosen = choose(config, None, Some(free_ram))?;
        let slug = chosen.path.parent().unwrap().file_name().unwrap();
        Ok(slug.to_string_lossy().into_owned())
    }

    fn is_held(config: &Config, name: &str) -> bool {
        models::manifest::ModelManifest::load(&config.models_dir())
            .unwrap()
            .model(slug(name))
            .is_some_and(|record| record.references.iter().any(|holder| holder == HOLDER))
    }

    #[test]
    fn an_explicit_file_must_fit_too_and_is_never_reserved() {
        let (dir, config) = setup("auto", &[("1b", SMALL)]);
        let file = dir.path().join("mine.gguf");
        std::fs::write(&file, vec![0; BIG as usize]).unwrap();
        assert!(choose(&config, Some(&file), Some(BIG)).is_err());
        let chosen = choose(&config, Some(&file), Some(BIG * 2)).unwrap();
        assert_eq!(chosen.path, file);
        assert!(!is_held(&config, "1b"));
    }

    #[test]
    fn a_missing_model_is_reported() {
        for (tier, installed) in [("auto", vec![]), ("4b", vec![("1b", SMALL)])] {
            let (_dir, config) = setup(tier, &installed);
            let error = choose_with(&config, u64::MAX).unwrap_err().to_string();
            assert!(error.contains("no GGUF model"), "{error}");
        }
    }

    #[test]
    fn the_preflight_walks_past_tiers_that_do_not_fit_or_are_missing() {
        // Fits only the 1b file (800 * 1.25), two steps down.
        let (_dir, config) = setup("auto", &[("12b", BIG), ("4b", MID), ("1b", SMALL)]);
        assert_eq!(choose_with(&config, 1000).unwrap(), slug("1b"));
        assert!(
            is_held(&config, "1b"),
            "the loaded tier is protected from gc"
        );
        assert!(!is_held(&config, "12b") && !is_held(&config, "4b"));

        // The tier in between is not installed.
        let (_dir, config) = setup("auto", &[("12b", BIG), ("1b", SMALL)]);
        assert_eq!(choose_with(&config, 1000).unwrap(), slug("1b"));
    }

    #[test]
    fn a_failed_load_releases_only_a_reservation_it_added() {
        let (_dir, config) = setup("auto", &[("12b", BIG), ("4b", MID)]);
        let chosen = choose(&config, None, Some(2500)).unwrap();
        assert!(is_held(&config, "4b"));
        chosen.release();
        assert!(!is_held(&config, "12b") && !is_held(&config, "4b"));

        models::reserve(&config.models_dir(), slug("4b"), HOLDER).unwrap();
        choose(&config, None, Some(2500)).unwrap().release();
        assert!(is_held(&config, "4b"), "an earlier run's reservation stays");
    }

    #[test]
    fn a_refusal_reserves_nothing_and_names_the_keys_hg_reads() {
        let (_dir, config) = setup("auto", &[("12b", BIG), ("1b", SMALL)]);
        let error = choose_with(&config, 999).unwrap_err().to_string();
        assert!(error.contains("HG_OPENAI_API_KEY"), "{error}");
        assert!(error.contains("HG_GEMINI_API_KEY"), "{error}");
        assert!(!is_held(&config, "12b") && !is_held(&config, "1b"));
    }
}
