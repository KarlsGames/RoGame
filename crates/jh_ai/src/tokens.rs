//! Attack-token siege quota (spec §5.1, §9): at most `ATTACK_TOKEN_MELEE_MAX`
//! melee plus `ATTACK_TOKEN_RANGED_MAX` ranged enemies may hold an attack token
//! (and therefore attack) at the same time. This is what keeps a swarm from
//! ganking the player — the acceptance criterion "同時進攻近戰兵 ≤ 2 隻".
//!
//! The pool is shared siege state: every enemy brain draws from it before it
//! telegraphs and returns to it after recovering.

use jh_core::constants::{ATTACK_TOKEN_MELEE_MAX, ATTACK_TOKEN_RANGED_MAX};

/// The shared attack-token quota. `jh_sim` owns exactly one; every enemy brain
/// acquires/releases through it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttackTokens {
    melee_max: usize,
    ranged_max: usize,
    melee_held: usize,
    ranged_held: usize,
}

impl Default for AttackTokens {
    fn default() -> Self {
        Self::new()
    }
}

impl AttackTokens {
    /// New quota at the spec's limits (2 melee, 1 ranged), all free.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            melee_max: ATTACK_TOKEN_MELEE_MAX,
            ranged_max: ATTACK_TOKEN_RANGED_MAX,
            melee_held: 0,
            ranged_held: 0,
        }
    }

    /// Try to take a token for a unit. Returns `false` (and takes nothing) when
    /// the relevant quota is already full, so the caller holds position.
    pub fn try_acquire(&mut self, is_ranged: bool) -> bool {
        if is_ranged {
            if self.ranged_held < self.ranged_max {
                self.ranged_held += 1;
                true
            } else {
                false
            }
        } else if self.melee_held < self.melee_max {
            self.melee_held += 1;
            true
        } else {
            false
        }
    }

    /// Return a token. Clamps at zero so a double-release is harmless.
    pub fn release(&mut self, is_ranged: bool) {
        if is_ranged {
            self.ranged_held = self.ranged_held.saturating_sub(1);
        } else {
            self.melee_held = self.melee_held.saturating_sub(1);
        }
    }

    /// Melee tokens currently held.
    #[must_use]
    pub const fn melee_held(&self) -> usize {
        self.melee_held
    }

    /// Ranged tokens currently held.
    #[must_use]
    pub const fn ranged_held(&self) -> usize {
        self.ranged_held
    }

    /// True when no melee or ranged token is outstanding.
    #[must_use]
    pub const fn is_free(&self) -> bool {
        self.melee_held == 0 && self.ranged_held == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn melee_quota_caps_at_two() {
        let mut t = AttackTokens::new();
        assert!(t.try_acquire(false));
        assert!(t.try_acquire(false));
        assert!(!t.try_acquire(false), "third melee attacker must be denied");
        assert_eq!(t.melee_held(), 2);
    }

    #[test]
    fn ranged_quota_is_independent_of_melee() {
        let mut t = AttackTokens::new();
        assert!(t.try_acquire(false));
        assert!(t.try_acquire(false));
        assert!(t.try_acquire(true), "ranged pool is separate, still free");
        assert!(!t.try_acquire(true), "second ranged attacker denied");
        assert_eq!(t.melee_held(), 2);
        assert_eq!(t.ranged_held(), 1);
    }

    #[test]
    fn release_frees_a_slot() {
        let mut t = AttackTokens::new();
        assert!(t.try_acquire(false));
        assert!(t.try_acquire(false));
        assert!(!t.try_acquire(false));
        t.release(false);
        assert!(t.try_acquire(false), "a released token can be re-taken");
    }

    #[test]
    fn release_clamps_at_zero() {
        let mut t = AttackTokens::new();
        t.release(false); // spurious release
        t.release(true);
        assert_eq!(t.melee_held(), 0);
        assert_eq!(t.ranged_held(), 0);
        assert!(t.is_free());
    }
}
