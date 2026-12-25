//! Hit resolution (spec §4.3, §5): knockback impulse, damage computation with
//! parry reduction and wall-bounce bonus, and the resulting [`HitResult`].

use glam::Vec2;

use jh_core::constants::{PARRY_TAIL_DAMAGE_REDUCTION, WALL_BOUNCE_DAMAGE_BONUS};

use crate::frame_data::FrameData;
use crate::state::{FighterState, ParryQuality};

/// Spec §4.3 knockback impulse magnitude.
///
/// `J = base_impulse / max(0.5, target_mass^0.85) * combo_decay`
///
/// Heavier targets are pushed less; `combo_decay` (`<= 1.0`) tapers the
/// impulse on long juggling combos. The caller applies direction.
#[must_use]
pub fn knockback_magnitude(base_impulse: f32, target_mass: f32, combo_decay: f32) -> f32 {
    let mass_divisor = target_mass.powf(0.85).max(0.5);
    (base_impulse / mass_divisor) * combo_decay
}

/// Final damage after parry reduction and an optional wall-bounce bonus.
///
/// - Perfect parry negates the hit entirely.
/// - Tail parry keeps only `1 - 0.70` of the damage.
/// - A wall bounce adds `+18%` collision damage (spec §4.3).
#[must_use]
pub fn compute_damage(base_damage: i32, parry: ParryQuality, wall_bounce_bonus: bool) -> i32 {
    match parry {
        ParryQuality::Perfect => 0,
        ParryQuality::Tail | ParryQuality::Expired => {
            let mut dmg = base_damage as f32;
            if parry == ParryQuality::Tail {
                dmg *= 1.0 - PARRY_TAIL_DAMAGE_REDUCTION;
            }
            if wall_bounce_bonus {
                dmg *= 1.0 + WALL_BOUNCE_DAMAGE_BONUS;
            }
            dmg.round() as i32
        }
    }
}

/// The outcome of resolving one attacker swing against one defender.
#[derive(Debug, Clone, PartialEq)]
pub struct HitResult {
    /// Damage actually applied to the defender.
    pub damage: i32,
    /// Knockback vector (direction × mass-scaled magnitude); zero on a
    /// perfect parry (the hit is negated and the attacker is staggered).
    pub knockback: Vec2,
    /// Upward Z velocity applied on hit (launch / 挑飛).
    pub launch_z: f32,
    /// Hitstop frames applied to both parties.
    pub hitstop_frames: u8,
    /// Poise (韌性) damage dealt.
    pub poise_damage: f32,
    /// How the defender's parry (if any) resolved.
    pub parry: ParryQuality,
}

/// Resolve an active swing (`frame_data`) against `defender`.
///
/// `hit_dir` is the normalized direction from attacker to defender;
/// `target_mass` scales knockback; `combo_decay` tapers it on long combos.
#[must_use]
pub fn resolve_hit(
    frame_data: &FrameData,
    hit_dir: Vec2,
    defender: &FighterState,
    target_mass: f32,
    combo_decay: f32,
) -> HitResult {
    let parry = defender.parry_quality();
    let damage = compute_damage(frame_data.damage, parry, false);
    let knockback = if parry == ParryQuality::Perfect {
        Vec2::ZERO
    } else {
        hit_dir * knockback_magnitude(frame_data.knockback_xy, target_mass, combo_decay)
    };
    HitResult {
        damage,
        knockback,
        launch_z: frame_data.launch_z,
        hitstop_frames: frame_data.hitstop_frames,
        poise_damage: frame_data.poise_damage,
        parry,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::FighterState;

    fn fd() -> FrameData {
        FrameData {
            startup_frames: 5,
            active_frames: 3,
            recovery_frames: 8,
            cancel_window_start: 5,
            hitstop_frames: 6,
            damage: 18,
            knockback_xy: 280.0,
            launch_z: 120.0,
            poise_damage: 10.0,
            hitbox_extent: Vec2::new(62.5, 40.0),
        }
    }

    #[test]
    fn heavier_targets_are_pushed_less() {
        let light = knockback_magnitude(280.0, 1.0, 1.0);
        let heavy = knockback_magnitude(280.0, 3.0, 1.0);
        assert!(light > heavy, "mass must reduce knockback");
        assert!(light > 0.0 && heavy > 0.0);
    }

    #[test]
    fn mass_divisor_is_floored_at_half() {
        // mass^0.85 <= 0.5 for mass <= ~0.44; both clamp to the same impulse.
        let a = knockback_magnitude(280.0, 0.1, 1.0);
        let b = knockback_magnitude(280.0, 0.4, 1.0);
        assert!((a - b).abs() < 1e-3, "very light masses clamp identically");
        // 280 / 0.5 == 560
        assert!((a - 560.0).abs() < 1e-2);
    }

    #[test]
    fn combo_decay_scales_linearly() {
        let full = knockback_magnitude(280.0, 1.0, 1.0);
        let half = knockback_magnitude(280.0, 1.0, 0.5);
        assert!((half - full * 0.5).abs() < 1e-3);
    }

    #[test]
    fn perfect_parry_negates_damage() {
        assert_eq!(compute_damage(18, ParryQuality::Perfect, false), 0);
    }

    #[test]
    fn tail_parry_keeps_thirty_percent() {
        // 18 * (1 - 0.70) = 5.4 -> 5
        assert_eq!(compute_damage(18, ParryQuality::Tail, false), 5);
    }

    #[test]
    fn expired_parry_takes_full_damage() {
        assert_eq!(compute_damage(18, ParryQuality::Expired, false), 18);
    }

    #[test]
    fn wall_bounce_adds_eighteen_percent() {
        // 18 * 1.18 = 21.24 -> 21
        assert_eq!(compute_damage(18, ParryQuality::Expired, true), 21);
    }

    #[test]
    fn resolve_hit_against_idle_defender_is_full() {
        let defender = FighterState::new();
        let result = resolve_hit(&fd(), Vec2::X, &defender, 1.0, 1.0);
        assert_eq!(result.damage, 18);
        assert_eq!(result.parry, ParryQuality::Expired);
        assert!((result.knockback.length() - 280.0).abs() < 1e-2);
        assert_eq!(result.hitstop_frames, 6);
        assert_eq!(result.launch_z, 120.0);
    }

    #[test]
    fn resolve_hit_against_perfect_parry_is_negated() {
        let mut defender = FighterState::new();
        defender.begin_parry(); // elapsed 0 -> perfect
        let result = resolve_hit(&fd(), Vec2::X, &defender, 1.0, 1.0);
        assert_eq!(result.damage, 0);
        assert_eq!(result.knockback, Vec2::ZERO);
        assert_eq!(result.parry, ParryQuality::Perfect);
    }

    #[test]
    fn resolve_hit_against_tail_parry_is_reduced() {
        let mut defender = FighterState::new();
        defender.begin_parry();
        for _ in 0..7 {
            defender.tick();
        } // elapsed 7 -> tail
        let result = resolve_hit(&fd(), Vec2::X, &defender, 1.0, 1.0);
        assert_eq!(result.damage, 5, "tail keeps 30%");
        assert_eq!(result.parry, ParryQuality::Tail);
        assert!(
            result.knockback.length() > 0.0,
            "tail still applies knockback"
        );
    }
}
