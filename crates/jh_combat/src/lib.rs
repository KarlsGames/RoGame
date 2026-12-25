//! jh_combat — fighting-game frame data, input buffering, hit resolution,
//! hitstop, the fighter action state machine, and combo tracking.
//!
//! This crate is the deterministic combat core. It carries no rendering or
//! scheduling dependencies; the simulation (`jh_sim`) drives it one fixed step
//! at a time. All timing is expressed in 60 FPS frames so the frame-accurate
//! acceptance criteria (8-frame input buffer, 10-frame parry window, 12-frame
//! dodge i-frames) are directly testable.

pub mod combo;
pub mod frame_data;
pub mod hitstop;
pub mod input;
pub mod resolution;
pub mod state;

pub use combo::{COMBO_TIMEOUT_FRAMES, ComboTracker};
pub use frame_data::FrameData;
pub use hitstop::Hitstop;
pub use input::{Button, InputBuffer, InputEvent};
pub use resolution::{HitResult, compute_damage, knockback_magnitude, resolve_hit};
pub use state::{Action, FighterState, ParryQuality};
