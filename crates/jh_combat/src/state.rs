//! Fighter action state machine (spec §5.1): attack startup/active/recovery,
//! the 10-frame parry window (7 perfect + 3 damage-reduced tail), 12-frame
//! dodge i-frames, and hitstun. The window may be extended per-fighter by
//! `parry_bonus_frames` (weapon trait `parry_window_plus_2f`: +2, so 12 frames
//! with 9 perfect).
//!
//! The sim drives this per entity: it calls [`FighterState::tick`] once per
//! fixed step and queries the predicates to resolve hits, cancels, and
//! invulnerability.

use jh_core::constants::{DODGE_IFRAME_FRAMES, PARRY_PERFECT_FRAMES, PARRY_WINDOW_FRAMES};

use crate::frame_data::FrameData;

/// Parry result quality at the current elapsed frame (spec §5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParryQuality {
    /// Within the leading `PARRY_PERFECT_FRAMES` — 彈劍破勢 perfect parry.
    Perfect,
    /// Inside the window but past the perfect frames — 70% damage reduction.
    Tail,
    /// Window elapsed (or not parrying) — no defensive benefit.
    Expired,
}

/// The action a fighter is currently committed to.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Idle,
    Attack {
        frame_data: FrameData,
        elapsed: u16,
        hit_confirmed: bool,
    },
    Dodge {
        elapsed: u16,
    },
    Parry {
        elapsed: u16,
    },
    Hitstun {
        remaining: u16,
    },
    Dead,
}

/// Per-fighter combat state.
#[derive(Debug, Clone)]
pub struct FighterState {
    pub action: Action,
    /// Extra frames added to the parry window and its perfect sub-window
    /// (weapon trait `parry_window_plus_2f`; `0` = base spec §5.1 timing).
    pub parry_bonus_frames: u16,
}

impl Default for FighterState {
    fn default() -> Self {
        Self::new()
    }
}

impl FighterState {
    /// New idle fighter.
    #[must_use]
    pub fn new() -> Self {
        Self {
            action: Action::Idle,
            parry_bonus_frames: 0,
        }
    }

    // -- cancel rules ------------------------------------------------------

    /// True when the current swing has hit-confirmed and is past its cancel
    /// window, so it may be canceled into a follow-up / dodge / parry.
    #[must_use]
    pub fn can_cancel_current(&self) -> bool {
        match &self.action {
            Action::Attack {
                frame_data,
                elapsed,
                hit_confirmed,
            } => frame_data.can_cancel(*elapsed, *hit_confirmed),
            _ => false,
        }
    }

    /// True when a new committed action may start: idle, or canceling out of a
    /// hit-confirmed swing.
    fn can_start(&self) -> bool {
        matches!(self.action, Action::Idle) || self.can_cancel_current()
    }

    /// True when an attack may be started now.
    #[must_use]
    pub fn can_begin_attack(&self) -> bool {
        self.can_start()
    }

    /// True when a dodge may be started now (idle or hit-confirm cancel).
    #[must_use]
    pub fn can_dodge(&self) -> bool {
        self.can_start()
    }

    /// True when a parry may be started now (idle or hit-confirm cancel).
    #[must_use]
    pub fn can_parry(&self) -> bool {
        self.can_start()
    }

    // -- action starts -----------------------------------------------------

    /// Begin a swing; returns false if not cancelable from the current action.
    pub fn begin_attack(&mut self, frame_data: FrameData) -> bool {
        if self.can_begin_attack() {
            self.action = Action::Attack {
                frame_data,
                elapsed: 0,
                hit_confirmed: false,
            };
            true
        } else {
            false
        }
    }

    /// Begin a dodge (grants i-frames); returns false if not cancelable.
    pub fn begin_dodge(&mut self) -> bool {
        if self.can_dodge() {
            self.action = Action::Dodge { elapsed: 0 };
            true
        } else {
            false
        }
    }

    /// Begin a parry (opens the 10-frame window); returns false if not
    /// cancelable.
    pub fn begin_parry(&mut self) -> bool {
        if self.can_parry() {
            self.action = Action::Parry { elapsed: 0 };
            true
        } else {
            false
        }
    }

    /// Mark the current swing as having connected, opening its cancel window.
    pub fn confirm_hit(&mut self) {
        if let Action::Attack { hit_confirmed, .. } = &mut self.action {
            *hit_confirmed = true;
        }
    }

    /// Enter hitstun for `frames`, interrupting whatever was committed
    /// (unless already dead).
    pub fn enter_hitstun(&mut self, frames: u16) {
        if !matches!(self.action, Action::Dead) {
            self.action = Action::Hitstun { remaining: frames };
        }
    }

    /// Transition to dead (no further actions).
    pub fn kill(&mut self) {
        self.action = Action::Dead;
    }

    // -- per-frame advance -------------------------------------------------

    /// Advance one fixed simulation frame, applying phase transitions.
    pub fn tick(&mut self) {
        let mut next: Option<Action> = None;
        match &mut self.action {
            Action::Attack {
                frame_data,
                elapsed,
                ..
            } => {
                *elapsed = elapsed.saturating_add(1);
                if *elapsed >= frame_data.total_frames() {
                    next = Some(Action::Idle);
                }
            }
            Action::Dodge { elapsed } => {
                *elapsed = elapsed.saturating_add(1);
                if *elapsed >= DODGE_IFRAME_FRAMES {
                    next = Some(Action::Idle);
                }
            }
            Action::Parry { elapsed } => {
                *elapsed = elapsed.saturating_add(1);
                if *elapsed >= PARRY_WINDOW_FRAMES + self.parry_bonus_frames {
                    next = Some(Action::Idle);
                }
            }
            Action::Hitstun { remaining } => {
                if *remaining > 0 {
                    *remaining -= 1;
                    if *remaining == 0 {
                        next = Some(Action::Idle);
                    }
                }
            }
            Action::Idle | Action::Dead => {}
        }
        if let Some(a) = next {
            self.action = a;
        }
    }

    // -- queries -----------------------------------------------------------

    /// True while dodging within the i-frame window (spec §5.1: first 12).
    #[must_use]
    pub fn is_invulnerable(&self) -> bool {
        matches!(&self.action, Action::Dodge { elapsed } if *elapsed < DODGE_IFRAME_FRAMES)
    }

    /// True while the current swing's hitbox is live.
    #[must_use]
    pub fn attack_is_active(&self) -> bool {
        match &self.action {
            Action::Attack {
                frame_data,
                elapsed,
                ..
            } => frame_data.is_active(*elapsed),
            _ => false,
        }
    }

    /// Parry quality at the current elapsed frame.
    #[must_use]
    pub fn parry_quality(&self) -> ParryQuality {
        match &self.action {
            Action::Parry { elapsed } => {
                if *elapsed < PARRY_PERFECT_FRAMES + self.parry_bonus_frames {
                    ParryQuality::Perfect
                } else if *elapsed < PARRY_WINDOW_FRAMES + self.parry_bonus_frames {
                    ParryQuality::Tail
                } else {
                    ParryQuality::Expired
                }
            }
            _ => ParryQuality::Expired,
        }
    }

    /// True while in hitstun (cannot act).
    #[must_use]
    pub fn in_hitstun(&self) -> bool {
        matches!(self.action, Action::Hitstun { .. })
    }

    /// True when dead.
    #[must_use]
    pub fn is_dead(&self) -> bool {
        matches!(self.action, Action::Dead)
    }

    /// The active swing's [`FrameData`], if any.
    #[must_use]
    pub fn current_frame_data(&self) -> Option<&FrameData> {
        match &self.action {
            Action::Attack { frame_data, .. } => Some(frame_data),
            _ => None,
        }
    }

    /// Elapsed frames of the current attack, if any.
    #[must_use]
    pub fn attack_elapsed(&self) -> Option<u16> {
        match &self.action {
            Action::Attack { elapsed, .. } => Some(*elapsed),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jh_core::constants::{DODGE_IFRAME_FRAMES, PARRY_PERFECT_FRAMES, PARRY_WINDOW_FRAMES};

    fn swing() -> FrameData {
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
            hitbox_extent: glam::Vec2::new(62.5, 40.0),
        }
    }

    #[test]
    fn attack_phases_run_startup_active_recovery() {
        let mut fs = FighterState::new();
        assert!(fs.begin_attack(swing()));
        // startup (frames 0..4): not active
        for f in 0..5 {
            assert!(!fs.attack_is_active(), "frame {f} should be startup");
            fs.tick();
        }
        // active (frames 5..7)
        for f in 5..8 {
            assert!(fs.attack_is_active(), "frame {f} should be active");
            fs.tick();
        }
        // recovery then idle
        assert!(!fs.attack_is_active());
        for _ in 0..8 {
            fs.tick();
        }
        assert_eq!(fs.action, Action::Idle);
    }

    #[test]
    fn cancel_requires_hit_confirmation() {
        let mut fs = FighterState::new();
        fs.begin_attack(swing());
        for _ in 0..5 {
            fs.tick();
        } // now elapsed == 5, cancel_window_start reached
        assert!(!fs.can_cancel_current(), "no hit confirmed yet");
        assert!(!fs.can_begin_attack(), "cannot chain without a hit");
        fs.confirm_hit();
        assert!(fs.can_cancel_current());
        assert!(fs.can_begin_attack(), "hit-confirm opens the combo chain");
    }

    #[test]
    fn dodge_is_invulnerable_for_twelve_frames() {
        let mut fs = FighterState::new();
        assert!(fs.begin_dodge());
        let mut invuln_frames = 0;
        for _ in 0..(DODGE_IFRAME_FRAMES + 4) {
            if fs.is_invulnerable() {
                invuln_frames += 1;
            }
            fs.tick();
        }
        assert_eq!(
            invuln_frames,
            usize::from(DODGE_IFRAME_FRAMES),
            "exactly the i-frame window is invulnerable"
        );
    }

    #[test]
    fn parry_window_is_seven_perfect_then_three_tail() {
        let mut fs = FighterState::new();
        assert!(fs.begin_parry());
        // Leading frames: perfect.
        for e in 0..PARRY_PERFECT_FRAMES {
            assert_eq!(fs.parry_quality(), ParryQuality::Perfect, "elapsed {e}");
            fs.tick();
        }
        // Tail frames: reduced damage.
        for e in PARRY_PERFECT_FRAMES..PARRY_WINDOW_FRAMES {
            assert_eq!(fs.parry_quality(), ParryQuality::Tail, "elapsed {e}");
            fs.tick();
        }
        // Window elapsed -> back to idle.
        assert_eq!(fs.action, Action::Idle);
        assert_eq!(fs.parry_quality(), ParryQuality::Expired);
    }

    #[test]
    fn hitstun_interrupts_and_recovers() {
        let mut fs = FighterState::new();
        fs.begin_attack(swing());
        fs.enter_hitstun(4);
        assert!(fs.in_hitstun());
        assert!(!fs.attack_is_active(), "hitstun canceled the swing");
        for _ in 0..4 {
            fs.tick();
        }
        assert!(!fs.in_hitstun());
        assert_eq!(fs.action, Action::Idle);
    }

    #[test]
    fn dead_fighter_stays_dead() {
        let mut fs = FighterState::new();
        fs.kill();
        assert!(fs.is_dead());
        fs.tick();
        fs.enter_hitstun(10);
        assert!(fs.is_dead(), "hitstun must not resurrect");
        assert!(!fs.begin_attack(swing()));
    }
}
