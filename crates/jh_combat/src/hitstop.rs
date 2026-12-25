//! Hitstop / 顿帧 (spec §5.2): on a confirmed hit both attacker and victim
//! freeze for N frames so the impact "connects". While frozen an entity does
//! not advance its own logic; the sim still ticks the world around it.

/// A per-entity freeze countdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Hitstop {
    frames_remaining: u8,
}

impl Hitstop {
    /// New, unfrozen hitstop.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            frames_remaining: 0,
        }
    }

    /// True while the entity is frozen and must not advance.
    #[must_use]
    pub const fn is_frozen(&self) -> bool {
        self.frames_remaining > 0
    }

    /// Frames of freeze still pending.
    #[must_use]
    pub const fn frames_remaining(&self) -> u8 {
        self.frames_remaining
    }

    /// Freeze for `frames`. If already frozen for longer, the longer freeze
    /// wins (a heavy hit during a light hit's hitstop is not shortened).
    pub fn apply(&mut self, frames: u8) {
        if frames > self.frames_remaining {
            self.frames_remaining = frames;
        }
    }

    /// Advance one simulation tick.
    ///
    /// Returns `true` if the entity was frozen *this* tick (the sim should
    /// skip its logic); `false` once the freeze has fully elapsed.
    pub fn tick(&mut self) -> bool {
        if self.frames_remaining > 0 {
            self.frames_remaining -= 1;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jh_core::constants::{HITSTOP_HEAVY_FRAMES, HITSTOP_LIGHT_FRAMES};

    #[test]
    fn fresh_hitstop_is_not_frozen() {
        let mut hs = Hitstop::new();
        assert!(!hs.is_frozen());
        assert!(!hs.tick(), "first tick of an unfrozen entity advances");
    }

    #[test]
    fn light_hit_freezes_exactly_three_frames() {
        let mut hs = Hitstop::new();
        hs.apply(HITSTOP_LIGHT_FRAMES); // 3
        assert_eq!(hs.frames_remaining(), 3);
        // Three frozen ticks, then it releases.
        assert!(hs.tick());
        assert!(hs.tick());
        assert!(hs.tick());
        assert!(!hs.is_frozen());
        assert!(!hs.tick());
    }

    #[test]
    fn longer_hitstop_is_not_shortened_by_a_lighter_one() {
        let mut hs = Hitstop::new();
        hs.apply(HITSTOP_HEAVY_FRAMES); // 6
        hs.apply(HITSTOP_LIGHT_FRAMES); // 3 -> should NOT reduce to 3
        assert_eq!(hs.frames_remaining(), 6);
    }

    #[test]
    fn heavier_hitstop_extends() {
        let mut hs = Hitstop::new();
        hs.apply(HITSTOP_LIGHT_FRAMES); // 3
        hs.apply(HITSTOP_HEAVY_FRAMES); // 6 -> extends
        assert_eq!(hs.frames_remaining(), 6);
    }
}
