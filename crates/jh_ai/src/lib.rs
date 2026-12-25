//! # jh_ai
//!
//! Enemy / yokai decision logic for 《燼城百鬼》 (spec §5.1, §7). This crate is
//! **pure**: it turns a [`Perception`] snapshot into an [`AiDecision`] and owns
//! the [`AttackTokens`] siege quota. It has no physics, rendering, or storage
//! dependency, so the whole siege behaviour is deterministic and unit-testable
//! in isolation — `jh_sim` stores the [`Brain`]s and applies the decisions.
//!
//! - [`brain`] — the `Approach → Telegraph → Attack → Recover` state machine,
//!   with hitstun / dead overrides.
//! - [`tokens`] — the "≤ 2 melee + 1 ranged attacker at once" quota (spec §9).

pub mod brain;
pub mod tokens;

pub use brain::{
    AiDecision, AiState, Brain, COOLDOWN_FRAMES, Perception, RECOVER_FRAMES, step_brain,
};
pub use tokens::AttackTokens;
