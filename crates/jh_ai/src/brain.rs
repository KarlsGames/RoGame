//! Enemy / yokai AI state machine (spec §5.1, §7).
//!
//! Pure decision logic: it consumes a [`Perception`] snapshot (filled by
//! `jh_sim` from entity state) and mutates a [`Brain`], returning an
//! [`AiDecision`] for the frame. No physics, no storage, no rendering — so the
//! whole siege behaviour is unit-testable in isolation and fully deterministic
//! for a given seed.
//!
//! Lifecycle: `Approach` closes distance; in range it acquires an attack token
//! and winds up through `Telegraph` (the white-light / red-flash tell, whose
//! length is the enemy's `telegraph_frames`); then `Attack` fires; then
//! `Recover` releases the token and imposes a short cooldown. Hitstun forces
//! `Stunned`, dropping any held token.

use glam::Vec2;

use crate::tokens::AttackTokens;

/// Recovery frames after a swing before the token is released (design value).
pub const RECOVER_FRAMES: u32 = 12;
/// Cooldown frames before an enemy may start a new attack (design value).
pub const COOLDOWN_FRAMES: u32 = 24;

/// What the AI observes about one enemy and its target this frame.
///
/// `jh_sim` fills this from the entity's 2.5D body + combat state and the
/// enemy's [`jh_core::model::EnemyDef`]; `jh_ai` stays physics-free.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Perception {
    /// This enemy's X-Y ground position (px).
    pub self_pos: Vec2,
    /// The player's X-Y ground position (px).
    pub target_pos: Vec2,
    /// Preferred engagement range (px), from `EnemyBehavior::attack_range_px`.
    pub attack_range_px: f32,
    /// Telegraph length (frames), from `EnemyBehavior::telegraph_frames`.
    pub telegraph_frames: u16,
    /// Ranged units draw on the ranged token quota (spec §5.1).
    pub is_ranged: bool,
    /// True while the enemy is in hitstun (cannot act).
    pub in_hitstun: bool,
    /// True while the enemy is dead (no decisions).
    pub is_dead: bool,
    /// Below this distance the enemy retreats instead of besieging when it
    /// cannot wind up this frame (cooldown running or quota full); `0.0` =
    /// never retreat. `jh_sim` fills it from the enemy's special — the
    /// gunner keeps his distance (spec §7) — and every other enemy sees
    /// `0.0`.
    pub keep_distance_px: f32,
    /// True while the enemy's own swing is still running. The 僧兵's
    /// windmill sweep (spec §7, `windmill_sweep`) and the 鴉天狗's dive
    /// (spec §7, `dive_kick`) outlive [`RECOVER_FRAMES`], and their attack
    /// tokens may not be freed before the swings end — the Recover state
    /// holds the token while this is true. The 雪女's icicle rain (spec §7,
    /// `ice_zone_and_spikes`) reports it too until its last icicle is
    /// placed. `jh_sim` sets it only for those specials; every other enemy
    /// sees `false`.
    pub swing_running: bool,
}

impl Perception {
    /// Distance from this enemy to its target (px).
    #[must_use]
    pub fn distance_to_target(&self) -> f32 {
        self.self_pos.distance(self.target_pos)
    }

    /// True when within engagement range.
    #[must_use]
    pub fn in_range(&self) -> bool {
        self.distance_to_target() <= self.attack_range_px
    }
}

/// The AI's decision for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiDecision {
    /// Hold position / keep current motion (no new command).
    Hold,
    /// Close on the target (`jh_sim` applies velocity toward it).
    Advance,
    /// Back away from the target (spacing / reposition).
    Retreat,
    /// Begin the telegraph tell (an attack token was acquired).
    Telegraph,
    /// Execute the attack this frame (melee swing or projectile).
    Attack,
}

/// Per-enemy AI state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AiState {
    /// Not yet engaged (spawning or holding out of range).
    #[default]
    Idle,
    /// Closing distance to the target.
    Approach,
    /// Winding up (telegraph), holding an attack token.
    Telegraph,
    /// The attack fires this frame.
    Attack,
    /// Recovering after the swing; releases the token at the end.
    Recover,
    /// Staggered (hitstun); cannot act.
    Stunned,
}

/// Mutable per-enemy AI state. `jh_sim` stores one per enemy entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Brain {
    /// Current state.
    pub state: AiState,
    /// Frames elapsed in the current state.
    pub timer: u32,
    /// Whether this brain currently holds an attack token.
    pub holds_token: bool,
    /// Frames left before another attack may begin.
    pub cooldown: u32,
}

impl Default for Brain {
    fn default() -> Self {
        Self::new()
    }
}

impl Brain {
    /// New idle brain with no token.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: AiState::Idle,
            timer: 0,
            holds_token: false,
            cooldown: 0,
        }
    }

    fn transition(&mut self, state: AiState) {
        self.state = state;
        self.timer = 0;
    }

    fn drop_token(&mut self, tokens: &mut AttackTokens, is_ranged: bool) {
        if self.holds_token {
            tokens.release(is_ranged);
            self.holds_token = false;
        }
    }
}

/// Advance one enemy brain one frame and return its decision.
///
/// Deterministic and panic-free: every input (including a dead or stunned
/// enemy) yields a valid [`AiDecision`].
pub fn step_brain(
    brain: &mut Brain,
    perception: &Perception,
    tokens: &mut AttackTokens,
) -> AiDecision {
    // Dead: nothing to decide, and never keep a token.
    if perception.is_dead {
        brain.drop_token(tokens, perception.is_ranged);
        brain.transition(AiState::Idle);
        return AiDecision::Hold;
    }

    // Hitstun overrides everything: drop the token, freeze in Stunned.
    if perception.in_hitstun {
        brain.drop_token(tokens, perception.is_ranged);
        if brain.state != AiState::Stunned {
            brain.transition(AiState::Stunned);
        }
        return AiDecision::Hold;
    }

    // Recovering from stun.
    if brain.state == AiState::Stunned {
        brain.transition(AiState::Idle);
    }

    if brain.cooldown > 0 {
        brain.cooldown -= 1;
    }

    match brain.state {
        AiState::Idle | AiState::Approach => {
            if perception.in_range() {
                // In range: besiege, do not press in. Ready with a token free
                // → wind up; otherwise (cooldown running, timer busy, quota
                // full) hold at the pushbox distance instead of advancing
                // into the target (siege discipline, spec §5.1; spacing,
                // spec §4.2).
                if brain.cooldown == 0
                    && brain.timer == 0
                    && tokens.try_acquire(perception.is_ranged)
                {
                    brain.holds_token = true;
                    brain.transition(AiState::Telegraph);
                    return AiDecision::Telegraph;
                }
                // Too close and unable to wind up this frame: the gunner
                // (spec §7, `aimed_shot`) backs off instead of besieging at
                // pushbox range. `keep_distance_px` 0.0 = never retreat, so
                // every other enemy keeps the hold above; a wind-up that is
                // possible was taken first, so a cornered gunner still
                // shoots.
                if perception.keep_distance_px > 0.0
                    && perception.distance_to_target() < perception.keep_distance_px
                {
                    return AiDecision::Retreat;
                }
                brain.transition(AiState::Approach);
                return AiDecision::Hold;
            }
            if brain.state != AiState::Approach {
                brain.transition(AiState::Approach);
            }
            AiDecision::Advance
        }
        AiState::Telegraph => {
            brain.timer = brain.timer.saturating_add(1);
            if brain.timer >= u32::from(perception.telegraph_frames) {
                // Wind-up complete; the swing fires on the next frame (the
                // `Attack` state), so the attack decision is emitted exactly once.
                brain.transition(AiState::Attack);
                AiDecision::Hold
            } else {
                AiDecision::Telegraph
            }
        }
        AiState::Attack => {
            // The swing/projectile resolves exactly once this frame; then recover.
            brain.transition(AiState::Recover);
            AiDecision::Attack
        }
        AiState::Recover => {
            brain.timer = brain.timer.saturating_add(1);
            // The token is freed only once recovery is complete AND the
            // swing has ended: the 僧兵's windmill sweep (spec §7,
            // `windmill_sweep`) and the 鴉天狗's dive (spec §7,
            // `dive_kick`) outlive RECOVER_FRAMES, and the token may not be
            // free before the swing ends.
            if brain.timer >= RECOVER_FRAMES && !perception.swing_running {
                brain.drop_token(tokens, perception.is_ranged);
                brain.cooldown = COOLDOWN_FRAMES;
                brain.transition(AiState::Idle);
            }
            AiDecision::Hold
        }
        AiState::Stunned => AiDecision::Hold,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jh_core::constants::ATTACK_TOKEN_MELEE_MAX;

    fn melee_perception(dist: f32) -> Perception {
        Perception {
            self_pos: Vec2::ZERO,
            target_pos: Vec2::new(dist, 0.0),
            attack_range_px: 60.0,
            telegraph_frames: 4,
            is_ranged: false,
            in_hitstun: false,
            is_dead: false,
            keep_distance_px: 0.0,
            swing_running: false,
        }
    }

    /// Drive a brain to the first `AiDecision::Attack`, stepping at most
    /// `max` frames. Returns the decisions seen.
    fn run_until_attack(
        brain: &mut Brain,
        p: &Perception,
        tokens: &mut AttackTokens,
        max: u32,
    ) -> Vec<AiDecision> {
        let mut seen = Vec::new();
        for _ in 0..max {
            let d = step_brain(brain, p, tokens);
            if d == AiDecision::Attack {
                seen.push(d);
                return seen;
            }
            seen.push(d);
        }
        seen
    }

    #[test]
    fn out_of_range_enemy_advances() {
        let mut brain = Brain::new();
        let mut tokens = AttackTokens::new();
        let p = melee_perception(500.0); // far beyond 60px range
        let d = step_brain(&mut brain, &p, &mut tokens);
        assert_eq!(d, AiDecision::Advance);
        assert_eq!(brain.state, AiState::Approach);
        assert!(!brain.holds_token, "must not take a token out of range");
    }

    #[test]
    fn in_range_enemy_telegraphs_then_attacks() {
        let mut brain = Brain::new();
        let mut tokens = AttackTokens::new();
        let p = melee_perception(30.0); // within 60px range
        let decisions = run_until_attack(&mut brain, &p, &mut tokens, 64);
        assert!(
            decisions.contains(&AiDecision::Telegraph),
            "must telegraph before attacking (spec §9 clear telegraph)"
        );
        assert!(decisions.contains(&AiDecision::Attack));
        // Telegraph precedes the attack.
        let t = decisions
            .iter()
            .position(|d| *d == AiDecision::Telegraph)
            .unwrap();
        let a = decisions
            .iter()
            .position(|d| *d == AiDecision::Attack)
            .unwrap();
        assert!(t < a, "telegraph must come before the attack");
        assert!(brain.holds_token, "token held through the swing");
    }

    #[test]
    fn telegraph_lastes_configured_frames() {
        let mut brain = Brain::new();
        let mut tokens = AttackTokens::new();
        let mut p = melee_perception(30.0);
        p.telegraph_frames = 6;
        let decisions = run_until_attack(&mut brain, &p, &mut tokens, 64);
        let telegraphs = decisions
            .iter()
            .filter(|d| **d == AiDecision::Telegraph)
            .count();
        assert_eq!(
            telegraphs, 6,
            "exactly telegraph_frames tells before the swing"
        );
    }

    #[test]
    fn only_two_melee_enemies_may_attack_at_once() {
        // Spec §9: 同時進攻近戰兵 ≤ 2.
        let mut tokens = AttackTokens::new();
        let p = melee_perception(30.0);
        let mut brains = [Brain::new(), Brain::new(), Brain::new()];

        // Drive each brain until it either attacks or is clearly blocked.
        let mut attackers = 0;
        let mut blocked = 0;
        for brain in &mut brains {
            match run_until_attack(brain, &p, &mut tokens, 64).last() {
                Some(AiDecision::Attack) => attackers += 1,
                _ => blocked += 1,
            }
        }
        assert_eq!(
            attackers, ATTACK_TOKEN_MELEE_MAX,
            "exactly 2 melee attackers allowed"
        );
        assert_eq!(blocked, 1, "the third melee enemy is held by the quota");
        assert_eq!(tokens.melee_held(), ATTACK_TOKEN_MELEE_MAX);
    }

    #[test]
    fn hitstun_drops_token_and_freezes() {
        let mut brain = Brain::new();
        let mut tokens = AttackTokens::new();
        let mut p = melee_perception(30.0);
        // Get into Telegraph (holds a token).
        step_brain(&mut brain, &p, &mut tokens);
        assert_eq!(brain.state, AiState::Telegraph);
        assert!(brain.holds_token);

        p.in_hitstun = true;
        let d = step_brain(&mut brain, &p, &mut tokens);
        assert_eq!(d, AiDecision::Hold);
        assert_eq!(brain.state, AiState::Stunned);
        assert!(!brain.holds_token, "hitstun must release the token");
        assert_eq!(tokens.melee_held(), 0);
    }

    #[test]
    fn token_released_after_recovery() {
        let mut brain = Brain::new();
        let mut tokens = AttackTokens::new();
        let p = melee_perception(30.0);
        run_until_attack(&mut brain, &p, &mut tokens, 64);
        assert!(brain.holds_token);
        assert_eq!(tokens.melee_held(), 1);
        // Run through recovery.
        for _ in 0..(RECOVER_FRAMES + 2) {
            step_brain(&mut brain, &p, &mut tokens);
        }
        assert!(!brain.holds_token, "token released after recovery");
        assert_eq!(tokens.melee_held(), 0);
        assert!(brain.cooldown > 0 || brain.state == AiState::Idle);
    }

    /// 僧兵 (spec §7, `windmill_sweep`): the sweep outlives
    /// [`RECOVER_FRAMES`] — recovery alone must not free the attack token;
    /// only the end of the swing (`swing_running` false) may.
    #[test]
    fn recover_holds_the_token_while_the_swing_runs() {
        let mut brain = Brain::new();
        let mut tokens = AttackTokens::new();
        let mut p = melee_perception(30.0);
        let decisions = run_until_attack(&mut brain, &p, &mut tokens, 64);
        assert!(decisions.contains(&AiDecision::Attack));
        assert_eq!(tokens.melee_held(), 1);

        // Recovery elapses while the sweep is still running: the token stays.
        p.swing_running = true;
        for _ in 0..(RECOVER_FRAMES + 2) {
            assert_eq!(step_brain(&mut brain, &p, &mut tokens), AiDecision::Hold);
        }
        assert!(
            brain.holds_token,
            "the token may not be free before the sweep ends"
        );
        assert_eq!(tokens.melee_held(), 1);

        // The swing ends: recovery is long past, so the token frees at once.
        p.swing_running = false;
        assert_eq!(step_brain(&mut brain, &p, &mut tokens), AiDecision::Hold);
        assert!(!brain.holds_token);
        assert_eq!(tokens.melee_held(), 0);
    }

    #[test]
    fn dead_enemy_holds_nothing() {
        let mut brain = Brain::new();
        let mut tokens = AttackTokens::new();
        let mut p = melee_perception(30.0);
        step_brain(&mut brain, &p, &mut tokens); // take a token
        p.is_dead = true;
        let d = step_brain(&mut brain, &p, &mut tokens);
        assert_eq!(d, AiDecision::Hold);
        assert!(!brain.holds_token);
        assert_eq!(tokens.melee_held(), 0);
    }

    #[test]
    fn in_range_on_cooldown_holds_instead_of_advancing() {
        let mut brain = Brain::new();
        let mut tokens = AttackTokens::new();
        let p = melee_perception(30.0); // within 60px range
        // Attack once, then run out the recovery so the cooldown is live.
        run_until_attack(&mut brain, &p, &mut tokens, 64);
        for _ in 0..(RECOVER_FRAMES + 2) {
            step_brain(&mut brain, &p, &mut tokens);
        }
        assert!(brain.cooldown > 0, "the cooldown must still be running");
        let d = step_brain(&mut brain, &p, &mut tokens);
        assert_eq!(
            d,
            AiDecision::Hold,
            "in range but unable to attack now: hold, do not press in"
        );
        // Out of range the same brain still advances.
        let far = melee_perception(500.0);
        let d = step_brain(&mut brain, &far, &mut tokens);
        assert_eq!(d, AiDecision::Advance);
    }
}
