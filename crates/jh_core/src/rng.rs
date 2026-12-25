//! Seeded, reproducible RNG (spec §3: Run Seed for debug/replay).
//!
//! A run is fully determined by its [`RunSeed`]: wave composition, drop rolls,
//! and AI jitter all draw from a ChaCha8 stream derived deterministically, so
//! a seed can be replayed frame-for-frame during debugging.

use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;

/// A deterministic run seed. Same seed ⇒ same run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RunSeed(pub u64);

impl RunSeed {
    pub const fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// Derive a child seed for a sub-system or replay fork.
    ///
    /// Uses a SplitMix64-style finalizer so sibling streams (e.g. drops vs AI)
    /// decorrelate instead of sharing the low bits of the parent seed.
    pub fn derive(&self, tag: u64) -> Self {
        let mut z = self.0 ^ tag.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Self(z ^ (z >> 31))
    }
}

/// The canonical per-run RNG: ChaCha8 seeded from a [`RunSeed`].
#[must_use]
pub fn rng_from_seed(seed: RunSeed) -> ChaCha8Rng {
    ChaCha8Rng::seed_from_u64(seed.0)
}

/// Convenience: build an RNG directly from a `u64` seed.
#[must_use]
pub fn rng_from_u64(seed: u64) -> ChaCha8Rng {
    rng_from_seed(RunSeed(seed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::Rng;

    #[test]
    fn same_seed_same_sequence() {
        let mut a = rng_from_u64(0xDEAD_BEEF);
        let mut b = rng_from_u64(0xDEAD_BEEF);
        for _ in 0..64 {
            assert_eq!(a.random::<u64>(), b.random::<u64>());
        }
    }

    #[test]
    fn different_seed_different_sequence() {
        let mut a = rng_from_u64(1);
        let mut b = rng_from_u64(2);
        let (x, y) = (a.random::<u64>(), b.random::<u64>());
        assert_ne!(x, y);
    }

    #[test]
    fn derive_is_deterministic_and_decorrelated() {
        let parent = RunSeed::new(42);
        let d1 = parent.derive(1);
        let d2 = parent.derive(1);
        let d3 = parent.derive(2);
        assert_eq!(d1, d2, "derive must be deterministic");
        assert_ne!(d1, d3, "different tags must diverge");
        // Child streams should not share the parent's low bits.
        assert_ne!(d1.0, parent.0);
    }

    #[test]
    fn random_range_within_bounds() {
        let mut rng = rng_from_u64(7);
        for _ in 0..256 {
            let v = rng.random_range(0i32..10);
            assert!((0..10).contains(&v));
        }
    }
}
