//! rapier2d X-Y ground-plane wrapper (spec §4.1, §4.2, §8).
//!
//! The X-Y plane is a **top-down** collision space with zero in-plane gravity
//! (vertical motion lives in [`crate::body::Body25D`]). This module owns a
//! rapier2d [`PhysicsWorld`], spawns static arena walls plus dynamic bodies for
//! characters / props / debris, steps the simulation at a fixed 60 Hz, and
//! reads/writes body state.
//!
//! Bullet and melee hit *detection* intentionally use the pure swept tests in
//! [`crate::hit_test`] rather than rapier scene queries: that keeps hit
//! resolution deterministic and unit-testable, and guarantees the spec §9
//! "zero tunneling" criterion regardless of projectile speed.

use glam::Vec2;
use rapier2d::prelude::{
    ColliderBuilder, PhysicsWorld as RapierPhysicsWorld, RigidBodyBuilder, RigidBodyHandle, Vector,
};

use jh_core::constants::FIXED_DT_SEC;

/// Wall thickness (px) for the auto-generated arena boundary.
const WALL_THICKNESS_PX: f32 = 64.0;

/// Opaque handle to a spawned body.
///
/// Wraps a stable slot index into [`PhysicsWorld::handles`]; the underlying
/// rapier handle never leaks, so downstream crates need not depend on rapier2d.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BodyHandle(usize);

impl BodyHandle {
    /// The stable slot index.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0
    }
}

/// Axis-aligned bounds of the X-Y ground plane, in px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Arena {
    /// Left boundary (px).
    pub min_x: f32,
    /// Right boundary (px).
    pub max_x: f32,
    /// Near (bottom) boundary (px).
    pub min_y: f32,
    /// Far (top) boundary (px).
    pub max_y: f32,
}

impl Arena {
    /// New arena from explicit bounds.
    #[must_use]
    pub const fn new(min_x: f32, max_x: f32, min_y: f32, max_y: f32) -> Self {
        Self {
            min_x,
            max_x,
            min_y,
            max_y,
        }
    }

    /// Logical 1920×1080 arena centered on the origin (spec §2.6).
    #[must_use]
    pub const fn centered_1080p() -> Self {
        Self {
            min_x: -960.0,
            max_x: 960.0,
            min_y: -540.0,
            max_y: 540.0,
        }
    }

    /// Arena center.
    #[must_use]
    pub const fn center(self) -> Vec2 {
        Vec2::new(
            (self.min_x + self.max_x) * 0.5,
            (self.min_y + self.max_y) * 0.5,
        )
    }

    /// Width in px.
    #[must_use]
    pub const fn width(self) -> f32 {
        self.max_x - self.min_x
    }

    /// Height in px.
    #[must_use]
    pub const fn height(self) -> f32 {
        self.max_y - self.min_y
    }
}

/// The X-Y physics world.
pub struct PhysicsWorld {
    rapier: RapierPhysicsWorld,
    arena: Arena,
    /// Slot → rapier handle. `None` is a tombstone (removed body); slot indices
    /// stay stable so [`BodyHandle`] remains valid across removals.
    handles: Vec<Option<RigidBodyHandle>>,
}

impl PhysicsWorld {
    /// New zero-gravity X-Y world with static walls around `arena`.
    #[must_use]
    pub fn new(arena: Arena) -> Self {
        let mut rapier = RapierPhysicsWorld::new();
        // Top-down plane: no in-plane gravity. Z is handled by Body25D.
        rapier.gravity = Vector::new(0.0, 0.0);
        rapier.integration_parameters.dt = FIXED_DT_SEC;
        let mut this = Self {
            rapier,
            arena,
            handles: Vec::new(),
        };
        this.spawn_walls();
        this
    }

    /// The arena bounds this world was built with.
    #[must_use]
    pub const fn arena(&self) -> Arena {
        self.arena
    }

    fn spawn_walls(&mut self) {
        let t = WALL_THICKNESS_PX;
        let cx = (self.arena.min_x + self.arena.max_x) * 0.5;
        let cy = (self.arena.min_y + self.arena.max_y) * 0.5;
        let half_w = (self.arena.max_x - self.arena.min_x) * 0.5 + t;
        let half_h = (self.arena.max_y - self.arena.min_y) * 0.5 + t;
        // Left / right walls.
        self.insert_static_cuboid(
            Vec2::new(self.arena.min_x - t * 0.5, cy),
            Vec2::new(t * 0.5, half_h),
        );
        self.insert_static_cuboid(
            Vec2::new(self.arena.max_x + t * 0.5, cy),
            Vec2::new(t * 0.5, half_h),
        );
        // Near / far walls.
        self.insert_static_cuboid(
            Vec2::new(cx, self.arena.min_y - t * 0.5),
            Vec2::new(half_w, t * 0.5),
        );
        self.insert_static_cuboid(
            Vec2::new(cx, self.arena.max_y + t * 0.5),
            Vec2::new(half_w, t * 0.5),
        );
    }

    fn insert_static_cuboid(&mut self, pos: Vec2, half_extents: Vec2) -> BodyHandle {
        let body = RigidBodyBuilder::fixed().translation(Vector::new(pos.x, pos.y));
        let collider = ColliderBuilder::cuboid(half_extents.x, half_extents.y);
        let (handle, _) = self.rapier.insert(body, collider);
        self.push_handle(handle)
    }

    fn push_handle(&mut self, handle: RigidBodyHandle) -> BodyHandle {
        if let Some(slot) = self.handles.iter().position(Option::is_none) {
            self.handles[slot] = Some(handle);
            BodyHandle(slot)
        } else {
            self.handles.push(Some(handle));
            BodyHandle(self.handles.len() - 1)
        }
    }

    fn rapier_handle(&self, h: BodyHandle) -> Option<RigidBodyHandle> {
        self.handles.get(h.0).copied().flatten()
    }

    /// Spawn a dynamic circular body (character, enemy, or prop) at `pos`.
    ///
    /// `mass` drives knockback impulse scaling (spec §4.3); `linear_damping`
    /// settles movement (use the `jh_core::constants::LINEAR_DAMPING_*` values).
    pub fn spawn_dynamic(
        &mut self,
        pos: Vec2,
        radius: f32,
        mass: f32,
        linear_damping: f32,
    ) -> BodyHandle {
        let body = RigidBodyBuilder::dynamic()
            .translation(Vector::new(pos.x, pos.y))
            .linear_damping(linear_damping);
        let collider = ColliderBuilder::ball(radius).mass(mass);
        let (handle, _) = self.rapier.insert(body, collider);
        self.push_handle(handle)
    }

    /// Advance the X-Y simulation by one fixed (60 Hz) step.
    pub fn step(&mut self) {
        self.rapier.step();
    }

    /// Current X-Y position, or `None` if the handle was removed.
    #[must_use]
    pub fn position(&self, h: BodyHandle) -> Option<Vec2> {
        let handle = self.rapier_handle(h)?;
        let body = self.rapier.bodies.get(handle)?;
        let t = body.translation();
        Some(Vec2::new(t.x, t.y))
    }

    /// Current X-Y velocity, or `None` if the handle was removed.
    #[must_use]
    pub fn velocity(&self, h: BodyHandle) -> Option<Vec2> {
        let handle = self.rapier_handle(h)?;
        let body = self.rapier.bodies.get(handle)?;
        let v = body.linvel();
        Some(Vec2::new(v.x, v.y))
    }

    /// Set a body's X-Y velocity directly (driven movement / knockback).
    pub fn set_velocity(&mut self, h: BodyHandle, vel: Vec2) {
        if let Some(handle) = self.rapier_handle(h) {
            if let Some(body) = self.rapier.bodies.get_mut(handle) {
                body.set_linvel(Vector::new(vel.x, vel.y), true);
            }
        }
    }

    /// Teleport a body to `pos` (respawn / reset), zeroing its velocity.
    pub fn set_position(&mut self, h: BodyHandle, pos: Vec2) {
        if let Some(handle) = self.rapier_handle(h) {
            if let Some(body) = self.rapier.bodies.get_mut(handle) {
                body.set_translation(Vector::new(pos.x, pos.y), true);
                body.set_linvel(Vector::new(0.0, 0.0), true);
            }
        }
    }

    /// Apply a knockback impulse (spec §4.3) to a body.
    pub fn apply_impulse(&mut self, h: BodyHandle, impulse: Vec2) {
        if let Some(handle) = self.rapier_handle(h) {
            if let Some(body) = self.rapier.bodies.get_mut(handle) {
                body.apply_impulse(Vector::new(impulse.x, impulse.y), true);
            }
        }
    }

    /// Remove a body, tombstoning its slot (other handles stay valid).
    pub fn remove(&mut self, h: BodyHandle) {
        if let Some(handle) = self.rapier_handle(h) {
            self.rapier.remove_body(handle);
            if let Some(slot) = self.handles.get_mut(h.0) {
                *slot = None;
            }
        }
    }

    /// True if the slot is still a live body.
    #[must_use]
    pub fn is_alive(&self, h: BodyHandle) -> bool {
        self.handles.get(h.0).is_some_and(Option::is_some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_world() -> PhysicsWorld {
        PhysicsWorld::new(Arena::centered_1080p())
    }

    #[test]
    fn body_moves_with_set_velocity() {
        let mut world = test_world();
        let b = world.spawn_dynamic(Vec2::ZERO, 16.0, 1.0, 0.0); // no damping
        world.set_velocity(b, Vec2::new(120.0, 0.0));
        let start = world.position(b).unwrap();
        world.step();
        let end = world.position(b).unwrap();
        // One 60 Hz step at 120 px/s advances ~2 px along +X.
        assert!(
            (end.x - start.x - 2.0).abs() < 0.5,
            "advanced ~2px, got {}",
            end.x - start.x
        );
        assert!((end.y - start.y).abs() < 0.5);
    }

    #[test]
    fn impulse_changes_velocity() {
        let mut world = test_world();
        let b = world.spawn_dynamic(Vec2::ZERO, 16.0, 2.0, 0.0);
        // Impulse J on mass m -> dv = J/m.
        world.apply_impulse(b, Vec2::new(20.0, 0.0));
        world.step();
        let vel = world.velocity(b).unwrap();
        assert!((vel.x - 10.0).abs() < 0.5, "dv = J/m = 10, got {}", vel.x);
    }

    #[test]
    fn position_and_velocity_round_trip() {
        let mut world = test_world();
        let b = world.spawn_dynamic(Vec2::new(100.0, -50.0), 16.0, 1.0, 0.0);
        let pos = world.position(b).unwrap();
        assert!((pos.x - 100.0).abs() < 1e-3 && (pos.y + 50.0).abs() < 1e-3);
        world.set_velocity(b, Vec2::new(5.0, 7.0));
        let vel = world.velocity(b).unwrap();
        assert!((vel.x - 5.0).abs() < 1e-3 && (vel.y - 7.0).abs() < 1e-3);
    }

    #[test]
    fn walls_contain_a_body_fired_at_one() {
        let mut world = test_world();
        // Fire a body hard at the right wall; it must not escape the arena.
        let b = world.spawn_dynamic(Vec2::new(900.0, 0.0), 16.0, 1.0, 0.0);
        world.set_velocity(b, Vec2::new(600.0, 0.0));
        for _ in 0..120 {
            world.step();
        }
        let pos = world.position(b).unwrap();
        assert!(
            pos.x <= world.arena().max_x + 1.0,
            "body tunneled through the wall to x={}",
            pos.x
        );
    }

    #[test]
    fn remove_tombstones_and_invalidates() {
        let mut world = test_world();
        let a = world.spawn_dynamic(Vec2::ZERO, 16.0, 1.0, 0.0);
        let b = world.spawn_dynamic(Vec2::new(50.0, 0.0), 16.0, 1.0, 0.0);
        assert!(world.is_alive(a) && world.is_alive(b));
        world.remove(a);
        assert!(!world.is_alive(a));
        assert!(world.is_alive(b), "removing one body keeps others valid");
        assert!(world.position(a).is_none());
        // A new spawn reuses the tombstoned slot.
        let c = world.spawn_dynamic(Vec2::new(10.0, 10.0), 16.0, 1.0, 0.0);
        assert_eq!(c.index(), a.index());
        assert!(world.is_alive(c));
    }
}
