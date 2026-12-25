//! # jh_physics
//!
//! 2.5D physics primitives for 《燼城百鬼》 (spec §4, §8):
//!
//! - [`body::Body25D`] — the per-entity 2.5D state (X-Y position/velocity plus
//!   a vertical Z axis), Z kinematics, ground/wall bounce, and the 壁咚 wall-bounce
//!   combo rule (§4.3).
//! - [`world::PhysicsWorld`] — a thin rapier2d wrapper owning the zero-gravity
//!   X-Y ground plane: static arena walls, dynamic bodies, fixed 60 Hz stepping,
//!   and body state get/set/impulse.
//! - [`hit_test`] — deterministic swept ray/circle tests for bullet and melee
//!   resolution, guaranteeing the §9 "zero tunneling" (零穿模) criterion.
//!
//! The vertical axis is deliberately *not* a rapier concern: rapier2d models the
//! top-down X-Y plane, while Z (jump arcs, ground bounce, air juggle) is pure
//! deterministic math in [`body::Body25D`]. This keeps the 2.5D behaviour exactly
//! reproducible and unit-testable.

pub mod body;
pub mod hit_test;
pub mod world;

pub use body::{Body25D, WeightClass};
pub use hit_test::{
    circle_overlap, closest_point_on_segment, first_hit_along_ray, point_in_circle, ray_circle,
};
pub use world::{Arena, BodyHandle, PhysicsWorld};
