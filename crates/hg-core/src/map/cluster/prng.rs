//! The deterministic PRNG behind seeded k-means (IDX-16, feature `docmap`).
//!
//! splitmix64 is a pure-integer recursion — no platform randomness and no external
//! crate — so a given seed always produces the same center initialization on every
//! OS, which is what the map determinism acceptance leans on.

/// A splitmix64 PRNG (pure integer recursion; deterministic on every platform).
pub(crate) struct SplitMix64(u64);

impl SplitMix64 {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)` at 53-bit resolution.
    pub(crate) fn next_unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prng_is_a_pure_function_of_the_seed() {
        let mut a = SplitMix64::new(42);
        let mut b = SplitMix64::new(42);
        for _ in 0..8 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let mut c = SplitMix64::new(43);
        assert_ne!(a.next_u64(), c.next_u64());
        let unit = SplitMix64::new(0).next_unit();
        assert!((0.0..1.0).contains(&unit));
    }
}
