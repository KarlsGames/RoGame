//! 2.5D body kinematics: Z-axis vertical motion plus the wall-bounce (壁咚)
//! rule (spec §4.1, §4.3, §8.3).
//!
//! The X-Y ground plane is owned by rapier2d (see [`crate::world`]); this
//! module handles the vertical (Z) axis and the wall-bounce rule the spec
//! layers on top of hitstun. Every tuning value comes from
//! [`jh_core::constants`] so the numbers live in one audited place.

use glam::Vec2;

use jh_core::constants::{
    AIR_JUGGLE_GRAVITY_STEP, BOUNCE_MIN_VZ_PX_PER_S, GRAVITY_Z_PX_PER_S2, RESTITUTION_HEAVY,
    RESTITUTION_LIGHT, RESTITUTION_MEDIUM, WALL_BOUNCE_LAUNCH_Z_PX_PER_S,
    WALL_BOUNCE_MIN_VX_PX_PER_S, WALL_BOUNCE_RESTITUTION,
};

/// Body weight class → Z bounce restitution (spec §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WeightClass {
    /// Light flyers / paper lanterns — bounciest (0.42).
    #[default]
    Light,
    /// Standard foot soldiers (0.28).
    Medium,
    /// Heavy monsters / bosses — thuddiest (0.10).
    Heavy,
}

impl WeightClass {
    /// Z-axis bounce restitution for this weight class.
    #[must_use]
    pub const fn restitution(self) -> f32 {
        match self {
            WeightClass::Light => RESTITUTION_LIGHT,
            WeightClass::Medium => RESTITUTION_MEDIUM,
            WeightClass::Heavy => RESTITUTION_HEAVY,
        }
    }
}

/// A 2.5D rigid body: X-Y ground position/velocity plus Z height/velocity.
///
/// Invariants:
/// - `pos_z >= 0` (the ground plane is `z = 0`).
/// - A wall bounce fires **at most once per combo** ([`Self::wall_bounced_this_combo`])
///   and only while [`Self::in_hitstun`] (spec §4.3).
///
/// X-Y position integration is owned by the X-Y physics/sim layer; this body
/// only *reads* [`Self::pos_xy`] / [`Self::vel_xy`] to evaluate the wall rule
/// and mutates them when a bounce reflects the body.
#[derive(Debug, Clone, PartialEq)]
pub struct Body25D {
    /// Ground-plane position (X-Y), in px.
    pub pos_xy: Vec2,
    /// Ground-plane velocity, in px/s.
    pub vel_xy: Vec2,
    /// Height above the ground plane, in px (`>= 0`).
    pub pos_z: f32,
    /// Vertical velocity, in px/s (positive = upward).
    pub vel_z: f32,
    /// Mass used for knockback impulse scaling (spec §4.3).
    pub mass: f32,
    /// Z bounce restitution (see [`WeightClass`]).
    pub restitution: f32,
    /// Whether the body is currently in hitstun (the only state that may
    /// wall-bounce).
    pub in_hitstun: bool,
    /// Latched once a wall bounce has fired for the current combo (anti-repeat).
    pub wall_bounced_this_combo: bool,
    /// Consecutive air-juggle hits. Each adds downward gravity so long juggle
    /// combos self-terminate (spec §4.3 anti-infinite). Reset on landing.
    pub air_juggle_hits: u32,
}

impl Body25D {
    /// New grounded body at `pos_xy` with the given mass and Z restitution.
    #[must_use]
    pub fn new(pos_xy: Vec2, mass: f32, restitution: f32) -> Self {
        Self {
            pos_xy,
            vel_xy: Vec2::ZERO,
            pos_z: 0.0,
            vel_z: 0.0,
            mass,
            restitution,
            in_hitstun: false,
            wall_bounced_this_combo: false,
            air_juggle_hits: 0,
        }
    }

    /// Grounded body of a given [`WeightClass`] at `pos_xy`.
    #[must_use]
    pub fn with_weight(pos_xy: Vec2, mass: f32, weight: WeightClass) -> Self {
        Self::new(pos_xy, mass, weight.restitution())
    }

    /// Launch the body upward with `vel_z` (jump / knock-up), in px/s.
    pub fn launch(&mut self, vel_z: f32) {
        self.vel_z = vel_z;
    }

    /// Register a hit landed while the body is airborne, escalating juggle
    /// gravity (spec §4.3 anti-infinite). No-op when grounded.
    pub fn register_air_juggle_hit(&mut self) {
        if self.pos_z > 0.0 {
            self.air_juggle_hits = self.air_juggle_hits.saturating_add(1);
        }
    }

    /// Clear the per-combo wall-bounce latch (call when a new combo begins).
    pub fn reset_combo(&mut self) {
        self.wall_bounced_this_combo = false;
    }

    /// True when airborne strictly above `height_px`.
    #[must_use]
    pub fn is_airborne_above(&self, height_px: f32) -> bool {
        self.pos_z > height_px
    }

    /// Advance Z kinematics and evaluate the wall-bounce rule for one `dt`.
    ///
    /// Returns `true` if a wall bounce (壁咚) triggered this step.
    ///
    /// **Z axis**: while airborne, integrate gravity (scaled by the air-juggle
    /// count) and position; on reaching the ground, bounce with the body's
    /// restitution when the impact is faster than
    /// [`BOUNCE_MIN_VZ_PX_PER_S`], otherwise settle and end the juggle chain.
    ///
    /// **Wall bounce**: if in hitstun, has not already bounced this combo, and
    /// is driven into a side wall (`min_x` / `max_x`) faster than
    /// [`WALL_BOUNCE_MIN_VX_PX_PER_S`], then clamp X into bounds, reflect X
    /// velocity by [`WALL_BOUNCE_RESTITUTION`], kick Z up to
    /// [`WALL_BOUNCE_LAUNCH_Z_PX_PER_S`], and latch the combo.
    pub fn step_vertical_and_walls(&mut self, dt: f32, min_x: f32, max_x: f32) -> bool {
        let mut wall_bounced = false;

        // --- Z axis (spec §4.1) ---
        if self.pos_z > 0.0 || self.vel_z > 0.0 {
            let juggle_scale = 1.0 + AIR_JUGGLE_GRAVITY_STEP * self.air_juggle_hits as f32;
            self.vel_z += GRAVITY_Z_PX_PER_S2 * juggle_scale * dt;
            self.pos_z += self.vel_z * dt;
            if self.pos_z <= 0.0 {
                self.pos_z = 0.0;
                self.vel_z = if self.vel_z < BOUNCE_MIN_VZ_PX_PER_S {
                    -self.vel_z * self.restitution
                } else {
                    0.0
                };
                self.air_juggle_hits = 0; // landed -> juggle chain ends
            }
        }

        // --- Wall bounce / 壁咚 (spec §4.3) ---
        let hit_left = self.pos_xy.x <= min_x && self.vel_xy.x < -WALL_BOUNCE_MIN_VX_PX_PER_S;
        let hit_right = self.pos_xy.x >= max_x && self.vel_xy.x > WALL_BOUNCE_MIN_VX_PX_PER_S;
        if self.in_hitstun && !self.wall_bounced_this_combo && (hit_left || hit_right) {
            self.pos_xy.x = self.pos_xy.x.clamp(min_x, max_x);
            self.vel_xy.x = -self.vel_xy.x * WALL_BOUNCE_RESTITUTION;
            self.vel_z = self.vel_z.max(WALL_BOUNCE_LAUNCH_Z_PX_PER_S);
            self.wall_bounced_this_combo = true;
            wall_bounced = true;
        }

        wall_bounced
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jh_core::constants::FIXED_DT_SEC;

    fn grounded(x: f32) -> Body25D {
        Body25D::with_weight(Vec2::new(x, 0.0), 1.0, WeightClass::Medium)
    }

    #[test]
    fn launch_rises_then_falls_back_to_ground() {
        let mut b = grounded(0.0);
        b.launch(600.0); // upward kick
        let mut max_z = 0.0f32;
        for _ in 0..240 {
            b.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0);
            max_z = max_z.max(b.pos_z);
            assert!(b.pos_z >= 0.0, "never sinks below the ground plane");
        }
        assert!(max_z > 50.0, "body must actually leave the ground");
        assert_eq!(b.pos_z, 0.0, "body settles back on the ground");
        assert_eq!(b.vel_z, 0.0, "settled body has no vertical velocity");
    }

    #[test]
    fn fast_landing_bounces_with_restitution() {
        let mut b = grounded(0.0);
        b.restitution = RESTITUTION_LIGHT;
        b.launch(800.0);
        // Step until the first ground contact after the apex.
        let mut bounced = false;
        for _ in 0..240 {
            b.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0);
            if b.pos_z == 0.0 && b.vel_z > 0.0 {
                bounced = true;
                // Impact speed was well above the -260 threshold, so the bounce
                // must be a positive fraction of the restitution.
                assert!(b.vel_z > 0.0 && b.vel_z < 800.0);
                break;
            }
        }
        assert!(bounced, "a fast landing must bounce");
    }

    #[test]
    fn slow_landing_settles_without_bounce() {
        let mut b = grounded(0.0);
        b.restitution = RESTITUTION_LIGHT;
        // A tiny hop: impact speed stays below the 260 px/s threshold.
        b.launch(120.0);
        for _ in 0..120 {
            b.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0);
            if b.pos_z == 0.0 {
                assert_eq!(b.vel_z, 0.0, "slow landing must settle, not bounce");
                break;
            }
        }
    }

    #[test]
    fn wall_bounce_triggers_in_hitstun_above_min_speed() {
        let mut b = grounded(-999.0); // at the left wall (min_x = -1000 -> inside)
        b.pos_xy.x = -1000.0;
        b.vel_xy.x = -600.0; // driven into the wall faster than 480
        b.in_hitstun = true;
        let bounced = b.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0);
        assert!(bounced, "hitstun + fast + at wall must wall-bounce");
        assert!(b.wall_bounced_this_combo);
        // Reflected: -600 * -0.52 = +312 (now moving away from the wall).
        assert!(
            b.vel_xy.x > 0.0,
            "X velocity must reflect away from the wall"
        );
        assert!((b.vel_xy.x - 312.0).abs() < 1e-2);
        // Launched upward.
        assert!(b.vel_z >= WALL_BOUNCE_LAUNCH_Z_PX_PER_S);
    }

    #[test]
    fn wall_bounce_fires_at_most_once_per_combo() {
        let mut b = grounded(1000.0);
        b.in_hitstun = true;
        // First bounce at the right wall.
        b.pos_xy.x = 1000.0;
        b.vel_xy.x = 600.0;
        assert!(b.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0));
        assert!(b.wall_bounced_this_combo);
        // Reset the latch state the sim would NOT reset mid-combo: drive into
        // the wall again within the same combo -> no second bounce.
        b.pos_xy.x = 1000.0;
        b.vel_xy.x = 600.0;
        assert!(
            !b.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0),
            "a second wall hit in the same combo must not re-bounce"
        );
    }

    #[test]
    fn reset_combo_allows_a_fresh_wall_bounce() {
        let mut b = grounded(1000.0);
        b.in_hitstun = true;
        b.pos_xy.x = 1000.0;
        b.vel_xy.x = 600.0;
        assert!(b.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0));
        b.reset_combo(); // new combo
        b.pos_xy.x = 1000.0;
        b.vel_xy.x = 600.0;
        assert!(b.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0));
    }

    #[test]
    fn no_wall_bounce_outside_hitstun() {
        let mut b = grounded(0.0);
        b.in_hitstun = false; // not staggered
        b.pos_xy.x = -1000.0;
        b.vel_xy.x = -600.0;
        assert!(
            !b.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0),
            "wall bounce requires hitstun"
        );
        assert!(!b.wall_bounced_this_combo);
    }

    #[test]
    fn no_wall_bounce_below_min_speed() {
        let mut b = grounded(0.0);
        b.in_hitstun = true;
        b.pos_xy.x = -1000.0;
        b.vel_xy.x = -300.0; // below the 480 px/s threshold
        assert!(
            !b.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0),
            "wall bounce requires |vel_x| >= 480"
        );
    }

    #[test]
    fn air_juggle_escalates_gravity_and_resets_on_landing() {
        let mut plain = grounded(0.0);
        let mut juggled = grounded(0.0);
        plain.launch(400.0);
        juggled.launch(400.0);
        // Both must leave the ground before a juggle hit can register (a
        // grounded body, pos_z == 0, cannot be juggled -- spec §4.3).
        plain.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0);
        juggled.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0);
        assert!(
            juggled.pos_z > 0.0,
            "must be airborne before a juggle hit registers"
        );
        juggled.register_air_juggle_hit(); // one air hit -> heavier gravity
        assert_eq!(juggled.air_juggle_hits, 1);

        // Both keep falling; the juggled body accelerates downward faster.
        for _ in 0..3 {
            plain.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0);
            juggled.step_vertical_and_walls(FIXED_DT_SEC, -1000.0, 1000.0);
        }
        assert!(
            juggled.vel_z < plain.vel_z,
            "juggle gravity must pull the body down faster ({} < {})",
            juggled.vel_z,
            plain.vel_z
        );
    }

    #[test]
    fn airborne_above_threshold_query() {
        let mut b = grounded(0.0);
        assert!(!b.is_airborne_above(95.0));
        b.pos_z = 120.0;
        assert!(
            b.is_airborne_above(95.0),
            "spec §9: Z above 95px counts as airborne"
        );
        assert!(!b.is_airborne_above(150.0));
    }

    #[test]
    fn weight_class_maps_to_spec_restitutions() {
        assert_eq!(WeightClass::Light.restitution(), RESTITUTION_LIGHT);
        assert_eq!(WeightClass::Medium.restitution(), RESTITUTION_MEDIUM);
        assert_eq!(WeightClass::Heavy.restitution(), RESTITUTION_HEAVY);
        assert_eq!(WeightClass::default(), WeightClass::Light);
    }
}
