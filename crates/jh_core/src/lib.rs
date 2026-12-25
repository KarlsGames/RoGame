//! # jh_core
//!
//! Pure data types, seeded RNG, the Sengoku palette, and RON content schemas
//! for *Jinjō Hyakki* (燼城百鬼). This crate has **no** GPUI or rapier2d
//! dependency so it can be reasoned about, tested, and replayed in isolation.
//!
//! Layout (spec §3):
//! - [`constants`] — fixed-timestep, Z-kinematics, frame-window, and budget numbers.
//! - [`palette`] — Sengoku color palette (spec §2.2).
//! - [`rng`] — seeded, reproducible run RNG (spec §3).
//! - [`ids`] — generational [`EntityKey`] (slotmap).
//! - [`model`] — weapon/enemy/wave/upgrade definitions (spec §6–7).
//! - [`loader`] — RON loading + evolution-tree / reference validation.

pub mod constants;
pub mod ids;
pub mod loader;
pub mod model;
pub mod palette;
pub mod rng;

pub use ids::EntityKey;
pub use loader::{LoadError, load_content, load_list, validate};
pub use model::{
    ActDef, AttackProfile, BodyWeight, ComboGrade, DropKind, DropTable, Element, EnemyBehavior,
    EnemyCategory, EnemyDef, EvolutionMaterial, EvolutionRecipe, GameContent, ScrollKind,
    UpgradeDef, UpgradeKind, WaveDef, WaveSpawn, WeaponDef, WeaponTier,
};
pub use palette::Rgb8;
pub use rng::{RunSeed, rng_from_seed, rng_from_u64};
