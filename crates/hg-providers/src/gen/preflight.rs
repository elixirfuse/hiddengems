//! RAM preflight for local GGUF loading (IDX-14, roadmap §1 "Hardware preflight" / §3):
//! query available RAM before loading a model; when free RAM is below
//! [`RAM_SAFETY_FACTOR`] times the model size, step down the installed tiers or
//! refuse with an actionable hint.
//!
//! [`decide`] is a pure function over injected values so tests never depend on the
//! ambient machine's RAM; [`available_ram`] is the only part that touches the system
//! (and only exists under the `local-llama` feature, where `sysinfo` is compiled).

/// Free RAM required relative to the model file size (roadmap: `1.25 * model_size`).
pub const RAM_SAFETY_FACTOR: f64 = 1.25;

/// One entry of the roadmap's generation-tier ladder: tier name, the model slug under
/// the models dir, and the approximate Q4_K_M disk size used for preflight sizing when
/// the actual file is not present yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tier {
    pub name: &'static str,
    pub slug: &'static str,
    pub approx_bytes: u64,
}

/// Largest-first, per the roadmap model catalog (§2 "Local Generation LLMs").
pub const TIERS: [Tier; 3] = [
    Tier {
        name: "12b",
        slug: "gemma-4-12b-it-gguf",
        approx_bytes: 7_300_000_000,
    },
    Tier {
        name: "4b",
        slug: "gemma-3-4b-it-gguf",
        approx_bytes: 2_500_000_000,
    },
    Tier {
        name: "1b",
        slug: "gemma-3-1b-it-gguf",
        approx_bytes: 800_000_000,
    },
];

/// The preflight verdict for one candidate model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Free RAM covers the model; load it.
    Proceed,
    /// The candidate does not fit, but `tier` (the largest smaller tier that fits) does; its
    /// `message` says why the step-down happened (logged, not silent).
    Downgrade { tier: &'static str, message: String },
    /// Nothing on the ladder fits; `message` carries the actionable hint.
    Refuse { message: String },
}

/// Pure preflight decision. `smaller` lists the tiers to fall back to, largest first;
/// pass only ones that can really be loaded. `free_ram` of `None` (unknown) proceeds: the load may still
/// fail with the OS allocator's error, which is surfaced either way.
pub fn decide(
    free_ram: Option<u64>,
    model_bytes: u64,
    smaller: &[(&'static str, u64)],
) -> Decision {
    let Some(free) = free_ram else {
        return Decision::Proceed;
    };
    let required = bytes_needed(model_bytes);
    if free >= required {
        return Decision::Proceed;
    }
    let fitting = smaller
        .iter()
        .find(|(_, bytes)| free >= bytes_needed(*bytes));
    if let Some(&(tier, _)) = fitting {
        return Decision::Downgrade {
            tier,
            message: format!(
                "free RAM ({}) is below the {} needed for a {} model; auto-selected the \
                 smaller `{tier}` tier",
                human_bytes(free),
                human_bytes(required),
                human_bytes(model_bytes),
            ),
        };
    }
    Decision::Refuse {
        message: format!(
            "free RAM ({}) is below the {} needed to load a {} GGUF model ({} safety \
             factor); close memory-heavy apps, configure a smaller model tier \
             ([providers.local_llama] tier = \"4b\" or \"1b\"), or use a cloud \
             generation provider instead (set HG_OPENAI_API_KEY or HG_GEMINI_API_KEY)",
            human_bytes(free),
            human_bytes(required),
            human_bytes(model_bytes),
            RAM_SAFETY_FACTOR,
        ),
    }
}

/// `factor * bytes` rounded up to whole bytes.
fn bytes_needed(model_bytes: u64) -> u64 {
    let factor = RAM_SAFETY_FACTOR;
    (model_bytes as f64 * factor).ceil() as u64
}

/// KiB / MiB / GiB rendering for preflight messages (small local helper; `hgem stats`
/// has its own display formatter).
fn human_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.1} GiB", value / GIB)
    } else if value >= MIB {
        format!("{:.0} MiB", value / MIB)
    } else {
        format!("{bytes} B")
    }
}

/// Free (available) RAM in bytes, `None` when the OS will not say. Only compiled under
/// `local-llama`: `sysinfo` is a preflight-only dependency.
#[cfg(feature = "local-llama")]
pub fn available_ram() -> Option<u64> {
    let mut system = sysinfo::System::new().ok()?;
    system.refresh_memory();
    let free = system.available_memory();
    (free > 0).then_some(free)
}

/// The memory of this computer in bytes, `None` when the OS will not say.
#[cfg(feature = "local-llama")]
pub fn total_ram() -> Option<u64> {
    let mut system = sysinfo::System::new().ok()?;
    system.refresh_memory();
    let total = system.total_memory();
    (total > 0).then_some(total)
}

/// Unknown without `sysinfo`.
#[cfg(not(feature = "local-llama"))]
pub fn total_ram() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    #[test]
    fn an_oversized_model_is_rejected_with_an_actionable_hint() {
        // 8 GB free: the 12b model needs 15 GB and even the 7 GB `4b` fallback needs
        // 8.75 GB — nothing on the ladder fits, so the call is refused.
        let decision = decide(Some(8 * GB), 12 * GB, &[("4b", 7 * GB)]);
        let Decision::Refuse { message } = decision else {
            panic!("expected refusal, got {decision:?}");
        };
        assert!(message.contains("free RAM"), "{message}");
        assert!(
            message.contains("1.25"),
            "the safety factor is named: {message}"
        );
        assert!(message.contains("[providers.local_llama]"), "{message}");
        assert!(message.contains("HG_OPENAI_API_KEY"), "{message}");
        assert!(message.contains("HG_GEMINI_API_KEY"), "{message}");
    }

    #[test]
    fn a_smaller_tier_is_auto_selected_when_it_fits() {
        // 12b needs 1.25 * 7.3 GB = 9.125 GB; 6 GB free refuses 12b but fits 4b.
        let decision = decide(
            Some(6 * GB),
            TIERS[0].approx_bytes,
            &[("4b", TIERS[1].approx_bytes)],
        );
        let Decision::Downgrade { tier, message } = decision else {
            panic!("expected downgrade, got {decision:?}");
        };
        assert_eq!(tier, "4b");
        assert!(message.contains("auto-selected"), "{message}");
        assert!(message.contains("free RAM"), "{message}");
    }

    #[test]
    fn the_walk_continues_to_the_first_tier_that_fits() {
        // 2 GB free: neither 12b nor 4b (needs 3.1 GB), but 1b needs only 1.0 GB.
        let smaller = [("4b", TIERS[1].approx_bytes), ("1b", TIERS[2].approx_bytes)];
        let decision = decide(Some(2 * GB), TIERS[0].approx_bytes, &smaller);
        assert!(matches!(decision, Decision::Downgrade { tier: "1b", .. }));
        // With room for both, the larger one wins.
        let decision = decide(Some(6 * GB), TIERS[0].approx_bytes, &smaller);
        assert!(matches!(decision, Decision::Downgrade { tier: "4b", .. }));
    }

    #[test]
    fn refusing_when_even_the_smallest_tier_does_not_fit() {
        // 1 GB free: the 1b tier needs 1.25 * 0.8 GB = 1.0 GB — exactly fits, so the
        // downgrade fires; one byte less refuses outright.
        let fits = decide(
            Some(GB),
            TIERS[0].approx_bytes,
            &[("1b", TIERS[2].approx_bytes)],
        );
        assert!(matches!(fits, Decision::Downgrade { tier: "1b", .. }));
        let refuses = decide(
            Some(GB - 1),
            TIERS[0].approx_bytes,
            &[("1b", TIERS[2].approx_bytes)],
        );
        assert!(matches!(refuses, Decision::Refuse { .. }));
    }

    #[test]
    fn the_boundary_exactly_at_the_required_ram_proceeds() {
        let needed = bytes_needed(TIERS[2].approx_bytes);
        assert_eq!(
            decide(Some(needed), TIERS[2].approx_bytes, &[]),
            Decision::Proceed
        );
        assert!(matches!(
            decide(Some(needed - 1), TIERS[2].approx_bytes, &[]),
            Decision::Refuse { .. }
        ));
    }

    #[test]
    fn unknown_ram_proceeds() {
        assert_eq!(decide(None, TIERS[0].approx_bytes, &[]), Decision::Proceed);
    }
}
