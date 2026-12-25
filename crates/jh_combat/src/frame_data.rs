//! Fighting-game frame data (spec §8.2).
//!
//! [`FrameData`] is the runtime per-swing envelope consumed by the combat
//! resolver. It is built from a weapon's [`AttackProfile`] plus a hitbox
//! extent, then advanced frame-by-frame by the simulation.

use glam::Vec2;
use serde::{Deserialize, Serialize};

use jh_core::model::AttackProfile;

/// Per-swing frame + physics envelope (spec §8.2).
///
/// Invariant: `is_active(f)` is true exactly for the half-open interval
/// `[startup, startup + active)`; `can_cancel` only opens after a confirmed
/// hit and only from `cancel_window_start` onward.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FrameData {
    /// 前搖 startup frames (60 FPS, 1 frame = 16.67 ms).
    pub startup_frames: u16,
    /// 有效 active (hitbox live) frames.
    pub active_frames: u16,
    /// 後搖 recovery frames.
    pub recovery_frames: u16,
    /// First elapsed frame at which a confirmed hit may cancel into the next
    /// action (combo / dodge / parry).
    pub cancel_window_start: u16,
    /// 頓幀 hitstop applied to both parties on a confirmed hit.
    pub hitstop_frames: u8,
    /// Base damage before multipliers.
    pub damage: i32,
    /// Base horizontal knockback impulse (mass-scaled at resolve time).
    pub knockback_xy: f32,
    /// Upward Z velocity applied on hit (launch / 挑飛), px/s.
    pub launch_z: f32,
    /// Poise (韌性) damage; breaks guard/super-armor at threshold.
    pub poise_damage: f32,
    /// Hitbox half-extent in the X-Y play plane.
    pub hitbox_extent: Vec2,
}

impl FrameData {
    /// Build runtime [`FrameData`] from a weapon [`AttackProfile`].
    ///
    /// The cancel window opens at the first active frame: a swing may only be
    /// cancelled after it has committed and (via hit-confirm) connected.
    #[must_use]
    pub fn from_profile(profile: &AttackProfile, hitbox_extent: Vec2) -> Self {
        Self {
            startup_frames: profile.startup_frames,
            active_frames: profile.active_frames,
            recovery_frames: profile.recovery_frames,
            cancel_window_start: profile.startup_frames,
            hitstop_frames: profile.hitstop_frames,
            damage: profile.damage,
            knockback_xy: profile.knockback_impulse,
            launch_z: profile.launch_z,
            poise_damage: profile.poise_damage,
            hitbox_extent,
        }
    }

    /// True while the hitbox is live at `elapsed_frame` (frames since swing
    /// start). Half-open interval `[startup, startup + active)`.
    #[must_use]
    pub const fn is_active(&self, elapsed_frame: u16) -> bool {
        elapsed_frame >= self.startup_frames
            && elapsed_frame < self.startup_frames + self.active_frames
    }

    /// True when a confirmed hit at `elapsed_frame` may cancel into a follow-up.
    #[must_use]
    pub const fn can_cancel(&self, elapsed_frame: u16, hit_confirmed: bool) -> bool {
        hit_confirmed && elapsed_frame >= self.cancel_window_start
    }

    /// Total commitment length (startup + active + recovery), in frames.
    #[must_use]
    pub const fn total_frames(&self) -> u16 {
        self.startup_frames + self.active_frames + self.recovery_frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> FrameData {
        FrameData {
            startup_frames: 5,
            active_frames: 3,
            recovery_frames: 8,
            cancel_window_start: 5,
            hitstop_frames: 3,
            damage: 18,
            knockback_xy: 280.0,
            launch_z: 0.0,
            poise_damage: 0.0,
            hitbox_extent: Vec2::new(62.5, 40.0),
        }
    }

    #[test]
    fn is_active_spans_exactly_active_window() {
        let fd = sample(); // startup 5, active 3 -> active frames 5,6,7
        assert!(!fd.is_active(0));
        assert!(!fd.is_active(4), "still in startup");
        assert!(fd.is_active(5), "first active frame");
        assert!(fd.is_active(7), "last active frame");
        assert!(!fd.is_active(8), "rolled into recovery");
    }

    #[test]
    fn can_cancel_requires_hit_and_window() {
        let fd = sample();
        assert!(!fd.can_cancel(0, false), "no hit -> no cancel");
        assert!(!fd.can_cancel(0, true), "before cancel window");
        assert!(fd.can_cancel(5, true), "hit + window open");
        assert!(fd.can_cancel(20, true));
    }

    #[test]
    fn total_frames_sums_phases() {
        assert_eq!(sample().total_frames(), 5 + 3 + 8);
    }

    #[test]
    fn from_profile_copies_and_opens_cancel_at_startup() {
        let profile = AttackProfile {
            startup_frames: 11,
            active_frames: 4,
            recovery_frames: 15,
            damage: 34,
            range_px: 125.0,
            knockback_impulse: 280.0,
            hitstop_frames: 6,
            poise_damage: 12.0,
            launch_z: 0.0,
        };
        let fd = FrameData::from_profile(&profile, Vec2::new(62.5, 40.0));
        assert_eq!(fd.startup_frames, 11);
        assert_eq!(fd.active_frames, 4);
        assert_eq!(fd.recovery_frames, 15);
        assert_eq!(fd.hitstop_frames, 6);
        assert_eq!(fd.damage, 34);
        assert_eq!(fd.poise_damage, 12.0);
        assert_eq!(
            fd.cancel_window_start, 11,
            "cancel opens at first active frame"
        );
        assert!(fd.is_active(11));
        assert!(!fd.is_active(10));
    }
}
