//! # jh_sim
//!
//! The fixed-step simulation for 《燼城百鬼》 (spec §3, §4, §5, §8): entity
//! storage, the 60 Hz `tick` loop, player/enemy movement, combat resolution,
//! the wave director, the drop economy, and the renderer-agnostic
//! [`render::RenderSnapshot`].
//!
//! ## Architecture
//!
//! - **One `SlotMap<EntityKey, Entity>`** holds player, enemies, projectiles,
//!   and drops (spec §3 / `jh_core::ids`).
//! - **[`jh_physics::Body25D`] is the authoritative per-combatant 2.5D state.**
//!   The sim integrates X-Y kinematically (velocity + linear damping + arena
//!   clamp) and steps Z + the 壁咚 wall-bounce rule through `Body25D`. This is
//!   the §8.3 reference design: deterministic, reproducible, and panic-free, so
//!   a seed replays frame-for-frame.
//! - **Combat is pure math** ([`jh_physics::hit_test`] + [`jh_combat`]): melee is
//!   a circle-overlap with a 95 px Z-gate; projectiles are swept rays
//!   (`first_hit_along_ray`) so the §9 "680 px zero-tunneling" holds.
//! - **Hot-path discipline (§8.1):** no `unwrap`/`expect`, no per-frame
//!   `Vec::new`/`String::format` — reusable buffers live on [`Sim`].
//!
//! The crate is renderer-agnostic: `jh_app`'s headless runner drives `tick`
//! and consumes [`Sim::snapshot`]; the GPUI renderer (follow-up) draws the same
//! struct.

use glam::Vec2;
use rand::Rng;
use rand_chacha::ChaCha8Rng;
use slotmap::SlotMap;

use jh_ai::{AiDecision, AttackTokens, Perception, step_brain};
use jh_combat::{Action, Button, ComboTracker, FighterState, FrameData, Hitstop, InputBuffer};
use jh_core::EntityKey;
use jh_core::constants::{
    BOUNCE_MIN_VZ_PX_PER_S, FIXED_DT_SEC, GRAVITY_Z_PX_PER_S2, HITSTOP_LIGHT_FRAMES,
    LINEAR_DAMPING_FLOATER, LINEAR_DAMPING_HEAVY, LINEAR_DAMPING_PLAYER, MAGNET_RADIUS_PX,
    PARRY_SLOWMO_SCALE, RESTITUTION_LIGHT, WALL_BOUNCE_DAMAGE_BONUS, WALL_BOUNCE_HITSTOP_FRAMES,
};
use jh_core::model::{BodyWeight, DropKind, GameContent, ScrollKind, WeaponDef};
use jh_core::rng::{RunSeed, rng_from_seed};
use jh_physics::{Arena, Body25D, WeightClass, circle_overlap};

pub mod combat;
pub mod economy;
pub mod effects;
pub mod entity;
pub mod forge;
mod precision;
mod props;
pub mod render;
mod review;
mod rift;
pub use props::{
    BARREL_BLAST_RADIUS_PX, PILLAR_HALF_WIDTH_PX, PILLAR_LENGTH_PX, PropKind, PropSnapshot,
    PropState,
};
pub use review::{Medal, RUN_WAVE_COUNT, WaveReview};
pub use rift::{Rift, RiftSnapshot};
pub mod specials;
pub mod wave;

#[cfg(test)]
mod acceptance;

pub use economy::Economy;
pub use entity::{
    Combatant, Drop, DropPayload, Entity, MAX_PIERCED, Projectile, ProjectileKind, Side, Zone,
    ZoneKind,
};
pub use forge::{Affixes, ForgeStep, Shrine, WeaponSlot};
pub use render::{
    ActionLabel, CameraSnapshot, CombatantSnapshot, DropLabel, DropSnapshot, EventKind,
    HudSnapshot, MapSnapshot, ProjectileSnapshot, RenderSnapshot, ShrineSnapshot, SimEvent,
    SwingSnapshot, TalismanSnapshot, WeaponSnapshot, ZoneLabel, ZoneSnapshot,
};
pub use specials::EnemySpecial;
pub use wave::{WaveDirector, WaveOutcome};

// ---------------------------------------------------------------------------
// Design constants (spec §4–5, §9). Tunables the spec fixes live in
// `jh_core::constants`; these are jh_sim-local design values.
// ---------------------------------------------------------------------------

/// Player max hit points.
pub const PLAYER_MAX_HP: i32 = 100;
/// Player hurtbox radius (px).
pub const PLAYER_RADIUS_PX: f32 = 22.0;
/// Player ground move speed (px/s).
pub const PLAYER_MOVE_SPEED_PX_S: f32 = 280.0;
/// Player dodge burst speed (px/s).
pub const PLAYER_DODGE_SPEED_PX_S: f32 = 640.0;

/// Generic enemy hurtbox radius (px); `EnemyDef` carries no radius.
pub const ENEMY_RADIUS_PX: f32 = 24.0;
/// Enemy melee swing startup — the AI telegraph *is* the wind-up, so 0.
pub const ENEMY_MELEE_STARTUP: u16 = 0;
/// Enemy melee active (hitbox-live) frames.
pub const ENEMY_MELEE_ACTIVE: u16 = 4;
/// Enemy melee recovery frames.
pub const ENEMY_MELEE_RECOVERY: u16 = 10;
/// Generic enemy melee base damage. `step_enemies` overrides it with each
/// unit's `EnemyBehavior.attack_damage` — every enemy hits with its own
/// damage from the data.
pub const ENEMY_MELEE_DAMAGE: i32 = 8;
/// Generic enemy melee reach (px).
pub const ENEMY_MELEE_RANGE_PX: f32 = 76.0;
/// Generic enemy melee knockback impulse.
pub const ENEMY_MELEE_KNOCKBACK: f32 = 340.0;

/// Hitstun frames from a normal melee hit.
pub const MELEE_HITSTUN_FRAMES: u16 = 18;
/// Extended hitstun on a poise (韌性) guard break.
pub const GUARD_BREAK_FRAMES: u16 = 30;
/// Attacker stagger on a successful (perfect/tail) parry — 彈劍破勢.
pub const PARRY_STAGGER_FRAMES: u16 = 34;

/// 燃焼 burn damage per tick (spec §6 "ignites"). The manual gives no
/// number; ours.
pub const BURN_DAMAGE: i32 = 4;
/// 燃焼 burn tick cadence (frames between damage ticks). The manual gives no
/// number; ours.
pub const BURN_TICK_FRAMES: u16 = 30;
/// 微型龍捲風 micro tornado pull speed (px/s) toward its centre. The manual
/// gives no number; ours.
pub const TORNADO_PULL_SPEED_PX_S: f32 = 300.0;

// -- super-weapon traits (spec §6.2) ---------------------------------------

/// Chain-lightning jump reach (px): the bolt leaps to the nearest not-yet-hit
/// enemy within this radius of the last struck target. The manual gives no
/// number; ours.
pub const CHAIN_JUMP_PX: f32 = 260.0;
/// Chain-lightning jump damage scale: each jump deals this fraction of the
/// swing's own damage. The manual gives no number; ours.
pub const CHAIN_DAMAGE_SCALE: f32 = 0.5;
/// Chain-lightning jumps per connecting hit (manual: 跳躍 3 敵).
pub const CHAIN_JUMP_COUNT: u8 = 3;
/// 麻痺 paralysis frames from chain lightning (manual: 18 幀麻痺硬直).
pub const PARALYSIS_FRAMES: u16 = 18;
/// `heat_wave_wall_slam` knockback scale: the fire fan's heavy pushes 1.5×
/// harder so the 壁咚 crash carries further. The manual gives no number;
/// ours.
pub const HEAT_WAVE_PUSH_SCALE: f32 = 1.5;
/// `ignites_boards_3s`: every connecting hit ignites the target for 3 seconds
/// (manual: 點燃木板 3 秒).
pub const IGNITE_FRAMES: u16 = 180;
/// `detonate_burn`: the burst deals this multiple of the pending burn damage
/// (炎刃引爆灼燒 — twice the damage the burn still has left).
pub const DETONATE_BURN_SCALE: i32 = 2;
/// Wall-ignition Fire zone radius (px) left by an `ignites_boards_3s` bounce.
/// The manual gives no number; ours.
pub const BOARD_FIRE_RADIUS_PX: f32 = 70.0;
/// Wall-ignition Fire zone damage per tick. The manual gives no number; ours.
pub const BOARD_FIRE_DAMAGE: i32 = 5;
/// Wall-ignition Fire zone tick cadence (frames). The manual gives no number;
/// ours.
pub const BOARD_FIRE_TICK_FRAMES: u16 = 30;
/// Wall-ignition Fire zone life (frames) — 3 seconds, matching the manual's
/// 點燃木板 3 秒.
pub const BOARD_FIRE_LIFE_FRAMES: u16 = 180;
/// `dual_wield` second-hit delay (frames): the jade duals land the tail of a
/// connecting swing this many frames later (manual: 19×2). The manual gives
/// no number; ours.
pub const DUAL_WIELD_SECOND_HIT_FRAMES: u32 = 4;
/// `micro_tornado_pull_140px` pull radius (px) (manual: 吸聚 140 px).
pub const TORNADO_RADIUS_PX: f32 = 140.0;
/// Micro tornado life (frames). The manual gives no number; ours.
pub const TORNADO_LIFE_FRAMES: u16 = 40;
/// `void_gravity_black_hole` (spec §6, 紫電虛空金碎棒): the void hole's
/// radius (px). The manual gives no number; ours.
pub const VOID_HOLE_RADIUS_PX: f32 = 220.0;
/// `void_gravity_black_hole`: the void hole lives this many frames — 1.6 s
/// at 60 Hz. The manual gives no number; ours.
pub const VOID_HOLE_LIFE_FRAMES: u16 = 96;
/// `electrocute_1.6s`: enemies within this radius of the hole's centre are
/// kept shocked. The manual gives no number; ours.
pub const VOID_HOLE_SHOCK_RADIUS_PX: f32 = 90.0;
/// `electrocute_1.6s`: `shock_frames` never drops below this while an enemy
/// is inside the shock radius, so the shock lasts the hole's life and ends
/// when the hole does (spec: 感電 1.6 秒).
pub const VOID_HOLE_SHOCK_FRAMES: u16 = 2;
/// `ultimate_yellow_dragon_5hit_iai` (spec §6, 黃龍斬墨): the five iai burst
/// zones deal their single hit this many frames after the finisher plants
/// them — zone `i` fires `IAI_DELAY_FRAMES[i]` frames past placement. The
/// manual gives no numbers; ours.
pub const IAI_DELAY_FRAMES: [u16; 5] = [20, 28, 36, 44, 52];
/// `ultimate_yellow_dragon_5hit_iai`: an iai burst zone's radius (px). The
/// manual gives no number; ours.
pub const IAI_RADIUS_PX: f32 = 80.0;
/// `ultimate_yellow_dragon_5hit_iai`: the finisher plants its zones on the
/// nearest living enemies within this range of the player (px); fewer
/// enemies than zones cycle the list. The manual gives no number; ours.
pub const IAI_RANGE_PX: f32 = 600.0;
/// `ultimate_yellow_dragon_5hit_iai`: each iai zone deals this fraction of
/// the heavy damage, exactly once. The manual gives no number; ours.
pub const IAI_DAMAGE_SCALE: f32 = 0.6;
/// `ultimate_yellow_dragon_5hit_iai`: an iai zone lives one frame past its
/// single hit. The manual gives no post-hit life; ours.
pub const IAI_ZONE_LIFE_FRAMES: u16 = 1;

// --- `six_talismans_block_barrage` (spec §6, 天照日輪戟) ----------------------

/// The six talismans orbit the player at this radius (px) while the halberd
/// is the active weapon. The manual gives no number; ours.
pub const TALISMAN_ORBIT_PX: f32 = 85.0;
/// Each talisman advances this many degrees per frame along its orbit; the
/// ring derives from the frame counter and the angle is never stored. The
/// manual gives no number; ours.
pub const TALISMAN_SPIN_DEG_PER_FRAME: f32 = 3.0;
/// An enemy shot is stopped when its swept path passes within this radius
/// (px) of a ready talisman. The manual gives no number; ours.
pub const TALISMAN_BLOCK_RADIUS_PX: f32 = 24.0;
/// A talisman that stopped a shot rests this many frames before it is ready
/// again. The manual gives no number; ours.
pub const TALISMAN_COOLDOWN_FRAMES: u16 = 300;

/// Spec §9: a target whose Z exceeds this evades ground-hugging (melee) slashes.
/// Applied defensively — enemy attacks miss an airborne player.
pub const MELEE_Z_GATE_PX: f32 = 95.0;

/// Soft pushbox (spec §4.2) half-extents: a pair overlaps when
/// `|dx| < box.x && |dy| < box.y`, and is pushed apart along the axis of
/// smaller overlap. Enemy–enemy pairs use [`PUSHBOX_ENEMY`]; player–enemy
/// pairs use [`PUSHBOX_PLAYER`] — wider in x than y so the player shoves an
/// enemy sideways instead of through them. The manual gives no numbers; ours.
pub const PUSHBOX_ENEMY: Vec2 = Vec2::new(90.0, 40.0);
pub const PUSHBOX_PLAYER: Vec2 = Vec2::new(84.0, 90.0);
/// Soft pushbox: the fan-out step (px) for a *coincident* pair — one
/// spawned exactly on another body, so it has no overlap axis to push
/// along — which fans out by golden angle instead (see
/// [`PUSHBOX_GOLDEN_ANGLE_RAD`]). Not a movement cap: every other
/// overlapping pair pushes its full overlap in one frame, and the per-frame
/// movement limit lives in [`PUSHBOX_STEP_PX`] — an earlier cap that
/// clamped every push to this step let two stacks press against each other
/// by equal amounts, cancel exactly, and pin. The manual gives no number;
/// ours.
pub const PUSHBOX_PUSH_PX: f32 = 4.0;
/// Soft pushbox: the maximum total distance (px) each enemy may be moved
/// per frame by the two push passes. The passes resolve a pair's full
/// overlap in one frame, so an enemy caught by several pushes at once — one
/// that just left hitstun beside the player, say — could otherwise be
/// teleported a whole pushbox width in a single frame; this cap keeps the
/// ejection a walk. The manual gives no number; ours.
pub const PUSHBOX_STEP_PX: f32 = 6.0;
/// Coincident-stack fan-out angle (radians): a pair spawned on one spot has
/// no overlap axis, so pair *k* of the frame's coincident pairs is pushed
/// along `k * this` — the golden angle — instead of always X. The stack
/// fans out in every direction and cannot pin against the player. The
/// manual gives no number; ours.
pub const PUSHBOX_GOLDEN_ANGLE_RAD: f32 = 2.399_963;

/// Melee hitbox: centre offset = `facing * reach * HITBOX_FORWARD_SCALE`.
pub const HITBOX_FORWARD_SCALE: f32 = 0.5;
/// Melee hitbox radius = `reach * HITBOX_RADIUS_SCALE`.
pub const HITBOX_RADIUS_SCALE: f32 = 0.6;
/// The reach a melee swing actually covers (px): the hitbox centre sits
/// `HITBOX_FORWARD_SCALE` of the reach ahead of the attacker and its radius
/// is `HITBOX_RADIUS_SCALE` of the reach plus half the attacker's radius,
/// so the farthest victim centre a swing can touch is that sum plus the
/// victim's radius. The brain sees `min(data range, this)` for melee units,
/// so a wanyudo (300 px data range, ~118 px swing) closes in and lands
/// instead of holding at 300 px and swinging at air. The 10 px margin keeps
/// the cap just inside true geometric reach. The manual gives no number; ours.
pub const ENEMY_SWING_REACH_PX: f32 = ENEMY_MELEE_RANGE_PX
    * (HITBOX_FORWARD_SCALE + HITBOX_RADIUS_SCALE)
    + ENEMY_RADIUS_PX * 0.5
    + PLAYER_RADIUS_PX
    - 10.0;

/// `parry_window_plus_2f` (spec §6.1, katana): extra frames on the perfect
/// parry window; the tail widens with it. The manual fixes the number at 2.
pub const PARRY_WINDOW_BONUS_FRAMES: u16 = 2;
/// `third_light_pierces` (spec §6, katana): the dash latches on the Nth
/// light of a chain — the manual says 第3段 (the third light).
pub const THIRD_LIGHT_PIERCES_STEP: u8 = 3;
/// `third_light_pierces`: a follow-up light within this many frames of the
/// previous natural end keeps the chain. The manual gives no number; ours.
pub const THIRD_LIGHT_CHAIN_WINDOW_FRAMES: u32 = 30;
/// `third_light_pierces`: the third light's dash speed along the facing
/// (px/s) — ~140 px across the 3 active frames, far enough to carry the
/// player past an enemy standing at the 84 px pushbox edge. The manual
/// gives no number; ours.
pub const THIRD_LIGHT_DASH_SPEED_PX_S: f32 = 2800.0;
/// `ultra_wide_arc` (spec §6, odachi): the player's melee hitbox radius
/// multiplier. The manual gives no number; ours.
pub const ULTRA_WIDE_ARC_SCALE: f32 = 1.25;
/// `heavy_forces_wall_bounce` (spec §6, odachi): the horizontal throw speed
/// a heavy guarantees. The manual gives no number; ours.
pub const HEAVY_WALL_BOUNCE_SPEED_PX_S: f32 = 620.0;

/// Matchlock projectile speed (px/s).
pub const PROJECTILE_SPEED_PX_S: f32 = 760.0;
/// Spec §9: musket zero-tunneling range (px).
pub const PROJECTILE_RANGE_PX: f32 = 680.0;
/// Projectile damage on hit.
pub const PROJECTILE_DAMAGE: i32 = 10;
/// Projectile lifetime (frames); ≥ range / speed × 60.
pub const PROJECTILE_LIFE_FRAMES: u16 = 60;
/// Projectile hurtbox radius (px).
pub const PROJECTILE_RADIUS_PX: f32 = 6.0;
/// `third_hit_golden_dragon_pierce` (spec §6, 金墨龍神太刀): the golden
/// dragon bolt's speed (px/s). The manual gives no number; ours.
pub const DRAGON_PROJECTILE_SPEED_PX_S: f32 = 900.0;
/// `third_hit_golden_dragon_pierce`: the dragon bolt's travel envelope (px)
/// — it despawns after this much ground distance. The manual gives no
/// number; ours.
pub const DRAGON_PROJECTILE_REACH_PX: f32 = 700.0;
/// `third_hit_golden_dragon_pierce`: the dragon bolt's hurt radius (px) —
/// the swept hit test extends the flight segment by this instead of the
/// ball radius. The manual gives no number; ours.
pub const DRAGON_PROJECTILE_RADIUS_PX: f32 = 40.0;
/// Matchlock recoil (spec §6.1): light-shot push-back speed (px/s) opposite
/// the facing; the push fades under the player's linear damping while the
/// swing recovers.
pub const RECOIL_LIGHT_PX_S: f32 = 180.0;
/// Matchlock heavy-shot recoil push-back speed (px/s).
pub const RECOIL_HEAVY_PX_S: f32 = 320.0;

/// Drop hurtbox / pickup radius (px).
pub const DROP_RADIUS_PX: f32 = 10.0;
/// Magnet flight speed (px/s) once a drop locks on.
pub const MAGNET_SPEED_PX_S: f32 = 1000.0;
/// Upward scatter velocity when a drop spawns (px/s).
pub const DROP_SCATTER_VZ: f32 = 220.0;
/// Horizontal scatter speed when a drop spawns (px/s).
pub const DROP_SCATTER_VXY: f32 = 130.0;
/// Fraction of max HP an 飯糰 onigiri restores on pickup.
pub const ONIGIRI_HEAL_FRACTION: f32 = 0.2;

/// `heavy_soul_to_golden_fire_heal` (spec §6, 天照日輪戟): an enemy hit by
/// the weapon's heavy that survives at or below this fraction of max hp dies
/// at once (the execution). The manual gives no number; ours.
pub const GOLDEN_FIRE_EXECUTE_HP_FRACTION: f32 = 0.15;
/// `heavy_soul_to_golden_fire_heal`: enemies with max hp above this are never
/// executed (ours — the boss line); the heavy's damage still kills them.
pub const GOLDEN_FIRE_EXECUTE_MAX_HP: i32 = 1000;
/// `heavy_soul_to_golden_fire_heal`: the golden-fire pickup heals this much
/// hp (ours), never above max.
pub const GOLDEN_FIRE_HEAL_HP: i32 = 5;

/// 奧義 special gauge gained per connecting melee hit.
pub const SPECIAL_GAIN_PER_HIT: f32 = 0.02;
/// 奧義 finisher (spec §1): the gauge-spending heavy swing's hits deal this
/// multiple of the damage they would otherwise deal. The manual gives no
/// number; ours.
pub const FINISHER_DAMAGE_SCALE: f32 = 2.0;
/// 奧義 finisher hitstop frames applied to the struck target (spec §1). The
/// manual gives no number; ours.
pub const FINISHER_HITSTOP_FRAMES: u8 = 12;
/// 奧義 finisher camera shake impulse (px, spec §1). The manual gives no
/// number; ours — the heavy row's decay, a stronger impulse than the heavy
/// or crit rows (`add_shake` keeps the strongest).
pub const FINISHER_SHAKE_PX: f32 = 15.0;
/// Knockback taper per combo hit (long juggle combos push less).
pub const COMBO_DECAY_PER_HIT: f32 = 0.02;

/// Frames between a room clearing and the next wave spawning.
pub const WAVE_CLEAR_DELAY_FRAMES: u32 = 72;

/// Camera follow lerp factor (per frame).
pub const CAMERA_LERP: f32 = 0.12;
/// Spec §5.2: camera shake impulse of a light hit (px).
pub const SHAKE_LIGHT_HIT_PX: f32 = 3.5;
/// Spec §5.2: decay multiplier of the light-hit shake (per frame).
pub const SHAKE_LIGHT_HIT_DECAY: f32 = 0.78;
/// Spec §5.2: camera shake impulse of a heavy hit / 壁咚 wall bounce (px).
pub const SHAKE_HEAVY_HIT_PX: f32 = 8.5;
/// Spec §5.2: decay multiplier of the heavy-hit shake (per frame).
pub const SHAKE_HEAVY_HIT_DECAY: f32 = 0.72;
/// Spec §5.2: camera shake impulse of a perfect parry (px).
pub const SHAKE_PARRY_PX: f32 = 12.0;
/// Spec §5.2: decay multiplier of the perfect-parry shake (per frame).
pub const SHAKE_PARRY_DECAY: f32 = 0.72;
/// Spec §6.1 yari `tip_30pct_crit_plus_35`: a connecting hit landing at
/// least this fraction of the weapon's reach counts as the far tip.
pub const TIP_CRIT_RANGE_FRACTION: f32 = 0.70;
/// Spec §6.1 yari `tip_30pct_crit_plus_35`: tip hits deal +35% damage.
pub const TIP_CRIT_DAMAGE_SCALE: f32 = 1.35;
/// Spec §5.2 crit/parry row: camera shake impulse of a tip crit (px).
pub const SHAKE_CRIT_PX: f32 = 12.0;
/// Spec §5.2 gives the crit row no decay of its own; ours — the same
/// falloff as the parry row.
pub const SHAKE_CRIT_DECAY: f32 = 0.72;
/// Spec §6 kusarigama `drags_airborne_enemies`: a heavy slams a target at
/// least this high (px) to the ground. The manual gives no number; ours.
pub const DRAG_SLAM_MIN_Z_PX: f32 = 40.0;
/// Spec §7 floaters (crow tengu 110 px, lantern spirit 90 px) hold their rest
/// hover height; the climb speed back toward it is not in the manual — ours.
pub const HOVER_CLIMB_SPEED_PX_S: f32 = 220.0;
/// Internal: shake direction step (radians) per frame — the golden angle
/// π(3 − √5). Deriving the angle from `self.frame` keeps `self.rng`'s stream
/// untouched for drops and spawns (spec §8.3 seed determinism).
const SHAKE_ANGLE_STEP_RAD: f32 = 2.399_963;

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

/// One frame of player intent.
///
/// `move_dir` is analog (WASD / left stick, applied directly); the action
/// buttons are edge-triggered into the 8-frame [`InputBuffer`] so a press made
/// during hitstun or hitstop still fires (spec §5.1).
#[derive(Debug, Clone)]
pub struct PlayerInput {
    /// Analog move intent (px/s direction, magnitude ≤ 1).
    pub move_dir: Vec2,
    /// 輕攻擊.
    pub light: bool,
    /// 重攻擊 / 奧義.
    pub heavy: bool,
    /// 閃避.
    pub dodge: bool,
    /// 彈反.
    pub parry: bool,
    /// 互動拾取.
    pub interact: bool,
    /// 切換武器 — swap the active arsenal slot (spec §1, rising edge).
    pub swap: bool,
}

impl Default for PlayerInput {
    fn default() -> Self {
        Self {
            move_dir: Vec2::ZERO,
            light: false,
            heavy: false,
            dodge: false,
            parry: false,
            interact: false,
            swap: false,
        }
    }
}

impl PlayerInput {
    /// A neutral (no-input) frame.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }
}

/// Previous frame's action buttons, for rising-edge detection.
#[derive(Debug, Clone, Copy, Default)]
struct PrevButtons {
    light: bool,
    heavy: bool,
    dodge: bool,
    parry: bool,
    interact: bool,
    swap: bool,
}

// ---------------------------------------------------------------------------
// Simulation
// ---------------------------------------------------------------------------

/// The equipped weapon's trait flags (spec §6): one bool per trait string in
/// `assets/data/weapons.ron`, parsed once at equip / run start by
/// [`parse_weapon_traits`]; unknown trait strings are ignored. No behaviour
/// is wired yet — this is the shared base later weapon effects read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WeaponTraits {
    /// The `balanced` trait.
    pub balanced: bool,
    /// The `parry_window_plus_2f` trait.
    pub parry_window_plus_2f: bool,
    /// The `third_light_pierces` trait.
    pub third_light_pierces: bool,
    /// The `ultra_wide_arc` trait.
    pub ultra_wide_arc: bool,
    /// The `high_poise_damage` trait.
    pub high_poise_damage: bool,
    /// The `heavy_forces_wall_bounce` trait.
    pub heavy_forces_wall_bounce: bool,
    /// The `breaks_super_armor` trait.
    pub breaks_super_armor: bool,
    /// The `tip_30pct_crit_plus_35` trait.
    pub tip_30pct_crit_plus_35: bool,
    /// The `heavy_launches` trait.
    pub heavy_launches: bool,
    /// The `chain_hammer_pulls` trait.
    pub chain_hammer_pulls: bool,
    /// The `drags_airborne_enemies` trait.
    pub drags_airborne_enemies: bool,
    /// The `piercing_projectile_no_tunneling` trait.
    pub piercing_projectile_no_tunneling: bool,
    /// The `real_recoil` trait.
    pub real_recoil: bool,
    /// The `parry_instant_reload` trait.
    pub parry_instant_reload: bool,
    /// The `chain_lightning_3_targets` trait.
    pub chain_lightning_3_targets: bool,
    /// The `paralysis_18f` trait.
    pub paralysis_18f: bool,
    /// The `heat_wave_wall_slam` trait.
    pub heat_wave_wall_slam: bool,
    /// The `ignites_boards_3s` trait.
    pub ignites_boards_3s: bool,
    /// The `detonate_burn` trait.
    pub detonate_burn: bool,
    /// The `dual_wield` trait.
    pub dual_wield: bool,
    /// The `micro_tornado_pull_140px` trait.
    pub micro_tornado_pull_140px: bool,
    /// The `third_hit_golden_dragon_pierce` trait.
    pub third_hit_golden_dragon_pierce: bool,
    /// The `ultimate_yellow_dragon_5hit_iai` trait.
    pub ultimate_yellow_dragon_5hit_iai: bool,
    /// The `ground_slam_z_launch` trait.
    pub ground_slam_z_launch: bool,
    /// The `void_gravity_black_hole` trait.
    pub void_gravity_black_hole: bool,
    /// The `electrocute_1.6s` trait.
    pub electrocute_1_6s: bool,
    /// The `six_talismans_block_barrage` trait.
    pub six_talismans_block_barrage: bool,
    /// The `heavy_soul_to_golden_fire_heal` trait.
    pub heavy_soul_to_golden_fire_heal: bool,
}

/// The whole-run simulation state.
#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub struct Sim {
    /// Loaded weapon/enemy/act/upgrade content.
    pub content: GameContent,
    /// Arena bounds (1920×1080 centered).
    pub arena: Arena,
    /// All entities (player, enemies, projectiles, drops).
    pub entities: SlotMap<EntityKey, Entity>,
    /// The player's entity key (singleton).
    pub player_key: EntityKey,
    /// Shared siege quota (≤2 melee + 1 ranged attacker).
    pub tokens: AttackTokens,
    /// Banked currency + items.
    pub economy: Economy,
    /// Combo hit counter → grade.
    pub combo: ComboTracker,
    review: WaveReview,
    map: MapSnapshot,
    starting_act: usize,
    rift: rift::RiftRun,
    pub shards: u32,
    run_medals: [Option<Medal>; RUN_WAVE_COUNT],
    medal: Option<Medal>,
    act_medal: Option<Medal>,
    saved_light: bool,
    resumed_light: bool,
    /// Act/wave progression.
    pub wave: WaveDirector,
    /// Deterministic run RNG.
    pub rng: ChaCha8Rng,
    /// Monotonic 60 Hz frame counter.
    pub frame: u32,
    /// 8-frame action buffer.
    pub input: InputBuffer,

    /// 武器庫 arsenal: two weapon slots with forge level + affixes (spec §1).
    pub arsenal: [WeaponSlot; 2],
    /// Which arsenal slot is active (`0..=1`).
    pub active: usize,
    /// Repeated swap presses queue one switch at the next idle tick.
    pub swap_pending: bool,
    /// The open three-choice forging shrine, if any (spec §5.3).
    pub shrine: Option<Shrine>,
    /// Last shrine-frame cursor direction sign — nudges are edge-triggered
    /// per direction so holding a direction moves the cursor once.
    shrine_move_prev_x: i32,

    /// Player light-attack frame data (from the equipped weapon).
    pub weapon_light: FrameData,
    /// Player heavy-attack frame data.
    pub weapon_heavy: FrameData,
    /// The equipped weapon's trait flags (spec §6), parsed once at equip /
    /// run start; no behaviour is wired yet.
    pub weapon_traits: WeaponTraits,
    /// `six_talismans_block_barrage` (spec §6): one rest counter per
    /// talisman (`0` = ready). The ring positions derive from the frame
    /// counter; only the rests are stored.
    pub talismans: [u16; 6],
    /// True when the equipped weapon fires piercing projectiles (the
    /// matchlock, spec §6.1): its attacks launch balls instead of melee
    /// swings. Derived once from the weapon traits at equip / run start.
    player_gun: bool,
    /// Per-swing gun latch (spec §6.1): true once the current swing's ball
    /// has left the barrel. Kept apart from the fighter's `hit_confirmed`,
    /// which would also open the hit-confirm cancel and let the next shot
    /// cut the recovery frames.
    gun_fired: bool,
    /// `third_light_pierces` chain bookkeeping: how many lights deep the
    /// current chain is (0 = no chain yet).
    light_chain: u8,
    /// Last light-chain handoff (natural end, chain cancel or dodge cancel).
    /// 0 = never ended
    /// (`tick` advances the frame counter before `step_player` runs).
    light_swing_end: u32,
    /// `third_light_pierces` latch: the in-flight light is the third of its
    /// chain and dashes; set at light start, cleared at heavy start.
    third_light_dash: bool,
    /// `dual_wield` (spec §6.2, jade) pending second hits: `(target, damage
    /// dealt, due frame, hit tier)` recorded on every connecting target of a
    /// swing. Each entry carries its own due frame, so a second swing landing
    /// before the first tail never loses a pending hit. Empty when nothing
    /// is pending.
    dual_wield_hits: Vec<(EntityKey, i32, u32, EventKind)>,
    /// The first target this swing connected with — anchors the swing's single
    /// chain-lightning bolt and micro tornado (one per swing, not one per
    /// target). `None` between hit volleys.
    swing_first_target: Option<EntityKey>,

    /// 奧義 special gauge, `0.0..=1.0`.
    pub special_gauge: f32,
    /// 奧義 latch (spec §1): true while the current swing is the
    /// gauge-spending finisher. Set when a heavy starts on a full gauge;
    /// cleared when any other swing starts, and when the swing ends or is
    /// interrupted.
    finisher: bool,
    /// True once the run ends (victory or death).
    pub run_over: bool,
    /// True when the player has died.
    pub player_dead: bool,
    /// True when all acts are cleared.
    pub victory: bool,

    /// Remaining parry slow-motion frames (spec §5.3).
    pub slowmo_frames: u32,
    /// Enemy-only quarter speed (斷層時間) after narrowly evading a live hit.
    pub precision_frames: u16,
    props: Vec<props::Prop>,
    prop_act: Option<usize>,
    swing_props_hit: u8,
    prop_shot_hits: Vec<(usize, i32, Vec2)>,
    /// Camera world position (follows the player).
    pub camera: Vec2,
    /// Decaying camera shake offset (px).
    pub shake: Vec2,
    /// Decay multiplier of the shake currently playing (spec §5.2 tier).
    shake_decay: f32,

    // -- internals: reusable buffers (spec §8.1 — no per-frame allocation) --
    prev_buttons: PrevButtons,
    player_dodge_dir: Vec2,
    wave_delay: u32,
    cursed: bool,
    fox_reward: bool,
    pub crest_level: u8,
    pub asura: bool,
    pub asura_unlocked: bool,
    drop_buffer: Vec<DropPayload>,
    melee_attackers: Vec<EntityKey>,
    key_buffer: Vec<EntityKey>,
    /// Chain-lightning exclusion buffer (spec §6.2): the swing's targets plus
    /// every enemy a bolt already jumped to, reused per swing so the jump
    /// scan needs no per-frame allocation.
    chain_excluded: Vec<EntityKey>,
    /// Soft pushbox pair buffer (spec §4.2), rebuilt and reused per frame.
    pushbox_keys: Vec<EntityKey>,
    /// Soft pushbox pre-pass positions (spec §4.2): `(entity, position)` for
    /// every living enemy before the two passes run, reused per frame so the
    /// [`PUSHBOX_STEP_PX`] movement cap needs no allocation.
    pushbox_before: Vec<(EntityKey, Vec2)>,
    drop_spawn_buffer: Vec<(Vec2, DropPayload)>,
    proj_targets: Vec<(EntityKey, Vec2, f32, Side)>,
    proj_events: Vec<(EntityKey, EntityKey)>,
    /// Piercing sweep scratch: `(entry distance, target index)` crossings
    /// collected per ball, reused across frames (spec §8.1 — no alloc).
    proj_crossed: Vec<(f32, usize)>,
    /// Iai candidate buffer (spec §6 `ultimate_yellow_dragon_5hit_iai`):
    /// `(distance, enemy key)` within range, sorted nearest-first per
    /// finisher cast, reused so the zone scan needs no allocation
    /// (spec §8.1).
    iai_candidates: Vec<(f32, EntityKey)>,
    pending_projectiles: Vec<Projectile>,
    /// Pending 提燈小僧 bursts (spec §7, `self_destruct`): `(centre, damage)`
    /// recorded in the entity loop and dealt after it, so the blast never
    /// reads a body the loop is still mutating; reused per frame so the
    /// post-loop pass needs no allocation (spec §8.1).
    pending_explosions: Vec<(Vec2, i32)>,
    /// Pending 輪入道 fire trail (spec §7, `rolling_charge_wall_bounce_x2`):
    /// positions recorded in the entity loop — one per
    /// [`crate::specials::ROLLING_FIRE_SPACING_PX`] (ours) of roll — and
    /// spawned as Fire zones after it, so the trail insert never happens
    /// while the loop is still mutating bodies; reused per frame so the
    /// trail needs no allocation (spec §8.1).
    pending_roll_fire: Vec<Vec2>,
    /// Pending 雪女 ice fields (spec §7, `ice_zone_and_spikes`): player
    /// positions recorded in the entity loop — one per cast — and spawned
    /// as IceField zones after it, so the insert never happens while the
    /// loop is still mutating bodies; reused per frame so the casts need
    /// no allocation (spec §8.1).
    pending_ice_casts: Vec<Vec2>,
    /// Pending 雪女 icicles (spec §7, `ice_zone_and_spikes`): player
    /// positions recorded in the entity loop — one per icicle drop — and
    /// spawned as Icicle zones after it, so the insert never happens while
    /// the loop is still mutating bodies; reused per frame so the rain
    /// needs no allocation (spec §8.1).
    pending_icicles: Vec<Vec2>,
    /// 輪入道 parry tumble victims (spec §7, `rolling_charge_wall_bounce_x2`):
    /// `(tumbler, victim)` pairs a derailed wheel's body has already struck —
    /// each enemy is struck at most once per tumble. Reset per wheel when a
    /// new tumble starts and cleared once no wheel tumbles, so the list stays
    /// small with no per-frame allocation (spec §8.1).
    tumble_victims: Vec<(EntityKey, EntityKey)>,
    /// Events fired this tick (spec §2.6): cleared at the start of every
    /// tick, cloned into [`RenderSnapshot::events`].
    events: Vec<SimEvent>,
    /// Zones acting this frame, cloned in `step_zones` pass 1 (spec §8.1).
    zone_action_buffer: Vec<Zone>,
    snapshot_tx: Option<crossbeam_channel::Sender<RenderSnapshot>>,
}

impl Sim {
    /// Build a fresh run: player at arena centre, wave 0 armed, weapon from
    /// `katana_iron` (or the first content weapon).
    #[must_use]
    pub fn new(content: GameContent, seed: RunSeed) -> Self {
        if !content.acts.is_empty() {
            assert_eq!(
                content
                    .acts
                    .iter()
                    .map(|act| act.waves.len())
                    .sum::<usize>(),
                RUN_WAVE_COUNT
            );
        }
        let arena = Arena::centered_1080p();
        // Spec §1: a run starts with 刀 katana_iron (slot 0, active) and
        // 大太刀 odachi_heavy (slot 1); missing ids fall back defensively.
        let katana = forge::weapon_index(&content, "katana_iron").unwrap_or(0);
        let odachi = forge::weapon_index(&content, "odachi_heavy").unwrap_or(katana);
        let arsenal = [
            WeaponSlot {
                weapon: katana,
                level: 1,
                affixes: Affixes::default(),
            },
            WeaponSlot {
                weapon: odachi,
                level: 1,
                affixes: Affixes::default(),
            },
        ];
        let active = 0;
        let (weapon_light, weapon_heavy) = forge::slot_frame_pair(&content, &arsenal[active]);
        let weapon_traits = parse_weapon_traits(content.weapons.get(arsenal[active].weapon));
        let player_gun = content
            .weapons
            .get(arsenal[active].weapon)
            .is_some_and(weapon_is_gun);

        let mut entities: SlotMap<EntityKey, Entity> = SlotMap::with_key();
        let player_key = entities.insert(Entity::Combatant(make_player(Vec2::ZERO)));

        Self {
            content,
            arena,
            entities,
            player_key,
            tokens: AttackTokens::new(),
            economy: Economy::new(),
            combo: ComboTracker::new(),
            review: WaveReview::default(),
            map: MapSnapshot::default(),
            starting_act: 0,
            rift: rift::RiftRun::new(seed),
            shards: 0,
            run_medals: [None; RUN_WAVE_COUNT],
            medal: None,
            act_medal: None,
            saved_light: false,
            resumed_light: false,
            wave: WaveDirector::new(),
            rng: rng_from_seed(seed),
            frame: 0,
            input: InputBuffer::new(),
            arsenal,
            active,
            swap_pending: false,
            shrine: None,
            shrine_move_prev_x: 0,
            weapon_light,
            weapon_heavy,
            weapon_traits,
            talismans: [0; 6],
            player_gun,
            gun_fired: false,
            light_chain: 0,
            light_swing_end: 0,
            third_light_dash: false,
            dual_wield_hits: Vec::new(),
            swing_first_target: None,
            special_gauge: 0.0,
            finisher: false,
            run_over: false,
            player_dead: false,
            victory: false,
            slowmo_frames: 0,
            precision_frames: 0,
            props: Vec::new(),
            prop_act: None,
            swing_props_hit: 0,
            prop_shot_hits: Vec::new(),
            camera: Vec2::ZERO,
            shake: Vec2::ZERO,
            shake_decay: SHAKE_LIGHT_HIT_DECAY,
            prev_buttons: PrevButtons::default(),
            player_dodge_dir: Vec2::ZERO,
            wave_delay: 0,
            cursed: false,
            fox_reward: false,
            crest_level: 0,
            asura: false,
            asura_unlocked: false,
            drop_buffer: Vec::new(),
            melee_attackers: Vec::new(),
            key_buffer: Vec::new(),
            chain_excluded: Vec::new(),
            pushbox_keys: Vec::new(),
            pushbox_before: Vec::new(),
            drop_spawn_buffer: Vec::new(),
            proj_targets: Vec::new(),
            proj_events: Vec::new(),
            proj_crossed: Vec::new(),
            iai_candidates: Vec::new(),
            pending_projectiles: Vec::new(),
            pending_explosions: Vec::new(),
            pending_roll_fire: Vec::new(),
            pending_ice_casts: Vec::new(),
            pending_icicles: Vec::new(),
            tumble_victims: Vec::new(),
            events: Vec::new(),
            zone_action_buffer: Vec::new(),
            snapshot_tx: None,
        }
    }

    /// Attach a render-snapshot channel; when set, every `tick` pushes a
    /// [`RenderSnapshot`] (best-effort, non-blocking).
    pub fn set_snapshot_sender(&mut self, tx: crossbeam_channel::Sender<RenderSnapshot>) {
        self.snapshot_tx = Some(tx);
    }

    /// Equip the weapon with `weapon_id` into arsenal slot 0 at forge level 1
    /// with no affixes, and make it active (spec §1). The other slot can never
    /// hold the same weapon: it falls back to `katana_iron`. Returns false —
    /// changing nothing — for an unknown id.
    pub fn equip(&mut self, weapon_id: &str) -> bool {
        let Some(idx) = forge::weapon_index(&self.content, weapon_id) else {
            return false;
        };
        if self.arsenal[1].weapon == idx {
            let fallback = forge::weapon_index(&self.content, "katana_iron").unwrap_or(0);
            self.arsenal[1] = WeaponSlot {
                weapon: fallback,
                level: 1,
                affixes: Affixes::default(),
            };
        }
        self.arsenal[0] = WeaponSlot {
            weapon: idx,
            level: 1,
            affixes: Affixes::default(),
        };
        self.active = 0;
        self.refresh_weapon();
        true
    }

    /// Set the second starting weapon without changing the active slot.
    pub fn equip_secondary(&mut self, id: &str) -> bool {
        let Some(index) = forge::weapon_index(&self.content, id) else {
            return false;
        };
        if self.frame != 0 || self.active != 0 || index == self.arsenal[0].weapon {
            return false;
        }
        self.arsenal[1].weapon = index;
        true
    }

    fn swap_weapon(&mut self) {
        self.active ^= 1;
        self.refresh_weapon();
        let pos = self.player_pos();
        push_event(&mut self.events, EventKind::Swap, pos);
    }

    /// Recompute the active slot's frame data + gun flag from its forge
    /// level and affixes (spec §6.1). Called after equip, swap, card pick,
    /// and forge — never per frame.
    fn refresh_weapon(&mut self) {
        self.swap_pending = false;
        let slot = self.arsenal[self.active.min(self.arsenal.len() - 1)];
        let (light, heavy) = forge::slot_frame_pair(&self.content, &slot);
        let differ_before = self.weapon_light != self.weapon_heavy;
        self.weapon_light = light;
        self.weapon_heavy = heavy;
        // Keep the trait flags in sync with the equipped weapon (spec §6).
        self.weapon_traits = parse_weapon_traits(self.content.weapons.get(slot.weapon));
        self.player_gun = self
            .content
            .weapons
            .get(slot.weapon)
            .is_some_and(weapon_is_gun);
        // Gun-classification invariant (spec §6.1): a gun swing is heavy
        // iff `fd == weapon_heavy && fd != weapon_light`. If scaling ever
        // collapsed a gun's pair to identical data, nudge heavy by 1 so the
        // classification survives. Unreachable with shipped content.
        if self.player_gun && self.weapon_light == self.weapon_heavy && differ_before {
            self.weapon_heavy.damage += 1;
        }
        // A weapon change restarts the light chain and clears any dash latch.
        self.light_chain = 0;
        self.light_swing_end = 0;
        self.saved_light = false;
        self.resumed_light = false;
        self.third_light_dash = false;
        // Already landed jade strikes own their pending hits, even after a swap.
    }

    // -- entity accessors --------------------------------------------------

    pub fn set_map(&mut self, map: MapSnapshot) {
        if self.frame == 0 {
            self.map = map;
        }
    }

    pub fn start_at_act(&mut self, act: usize) -> bool {
        if self.frame != 0
            || (act != 0
                && self
                    .content
                    .acts
                    .get(act)
                    .is_none_or(|a| a.waves.is_empty()))
        {
            return false;
        }
        self.starting_act = act;
        self.wave = WaveDirector::new();
        self.wave.act_index = act;
        self.map.selected = act;
        self.economy.koban = [0, 60, 120].get(act).copied().unwrap_or(0);
        true
    }

    pub fn full_campaign_won(&self) -> bool {
        self.victory && !self.player_dead && self.starting_act == 0
    }

    /// The player combatant, if alive in the map.
    #[must_use]
    pub fn player(&self) -> Option<&Combatant> {
        match self.entities.get(self.player_key) {
            Some(Entity::Combatant(c)) if c.side == Side::Player => Some(c),
            _ => None,
        }
    }

    /// Mutable player combatant.
    pub fn player_mut(&mut self) -> Option<&mut Combatant> {
        match self.entities.get_mut(self.player_key) {
            Some(Entity::Combatant(c)) if c.side == Side::Player => Some(c),
            _ => None,
        }
    }

    /// The player's X-Y position (zero if absent).
    #[must_use]
    pub fn player_pos(&self) -> Vec2 {
        self.player().map_or(Vec2::ZERO, |p| p.body.pos_xy)
    }

    /// Number of living enemies.
    #[must_use]
    pub fn living_enemies(&self) -> usize {
        self.entities
            .iter()
            .filter(
                |(_, e)| matches!(e, Entity::Combatant(c) if c.side == Side::Enemy && c.is_alive()),
            )
            .count()
    }

    // -- spawning ----------------------------------------------------------

    /// Spawn an enemy of `def_index` at `pos`. Returns its key (or the player
    /// key if the index is invalid — callers should not spawn bad indices).
    pub fn spawn_enemy(&mut self, def_index: usize, pos: Vec2) -> EntityKey {
        let Some(def) = self.content.enemies.get(def_index) else {
            return self.player_key;
        };
        let weight = weight_class(def.weight);
        // Floaters (spec §7) spawn at their rest height; walkers start grounded.
        let hover_z = def.behavior.hover_z_px.max(0.0);
        let mut body = Body25D::with_weight(pos, def.mass, weight);
        body.pos_z = hover_z;
        let c = Combatant {
            wave_damage: 0,
            side: Side::Enemy,
            body,
            fighter: FighterState::new(),
            hitstop: Hitstop::new(),
            facing: Vec2::NEG_X,
            hp: def.hp,
            max_hp: def.hp,
            poise: def.poise,
            max_poise: def.poise,
            radius: ENEMY_RADIUS_PX,
            move_speed: def.move_speed_px_s,
            damping: enemy_damping(def.weight),
            def_index: Some(def_index),
            brain: Some(jh_ai::Brain::new()),
            attack_range_px: def.behavior.attack_range_px,
            telegraph_frames: def.behavior.telegraph_frames,
            is_ranged: def.behavior.ranged,
            special: def.behavior.special.as_deref().and_then(specials::parse),
            attack_damage: def.behavior.attack_damage,
            last_hit_damage: 0,
            wall_ignite: false,
            golden_fire: false,
            telegraphing: false,
            aim: None,
            teleport_ready: true,
            burn_frames: 0,
            burn_cd: 0,
            shock_frames: 0,
            armored: false,
            hover_z,
            dive_travel_px: 0.0,
            guard_frames: 0,
            roll_bounces: 0,
            roll_tail_frames: 0,
            roll_travel_px: 0.0,
            tumble_frames: 0,
            icicles_pending: 0,
            icicle_timer: 0,
            slashes_left: 0,
        };
        self.review.enemies += 1;
        self.entities.insert(Entity::Combatant(c))
    }

    /// Spawn a projectile owned by `side` from `pos` toward `dir`.
    pub fn spawn_projectile(&mut self, pos: Vec2, dir: Vec2, side: Side, damage: i32) {
        let vel = dir.normalize_or_zero() * PROJECTILE_SPEED_PX_S;
        self.entities.insert(Entity::Projectile(Projectile {
            pos_xy: pos,
            vel_xy: vel,
            pos_z: 24.0,
            side,
            damage,
            knockback: 0.0,
            poise_damage: 0.0,
            hitstop_frames: HITSTOP_LIGHT_FRAMES,
            heavy: false,
            finisher: false,
            rubble_damage: None,
            piercing: false,
            kind: ProjectileKind::Ball,
            radius_px: PROJECTILE_RADIUS_PX,
            travelled: 0.0,
            max_travel: f32::INFINITY,
            pierced: [u64::MAX; MAX_PIERCED],
            props_pierced: 0,
            life_frames: PROJECTILE_LIFE_FRAMES,
        }));
    }

    /// `third_hit_golden_dragon_pierce` (spec §6): build the golden dragon
    /// bolt of the third chain light — the light's own damage profile with
    /// the dragon's speed / reach / hit radius (all ours), piercing like
    /// the matchlock ball.
    fn golden_dragon_bolt(&self, pos: Vec2, pos_z: f32, facing: Vec2, radius: f32) -> Projectile {
        let fd = self.weapon_light;
        Projectile {
            pos_xy: pos + facing * (radius + DRAGON_PROJECTILE_RADIUS_PX),
            vel_xy: facing * DRAGON_PROJECTILE_SPEED_PX_S,
            pos_z: pos_z + 24.0,
            side: Side::Player,
            damage: fd.damage,
            knockback: fd.knockback_xy,
            poise_damage: fd.poise_damage,
            hitstop_frames: fd.hitstop_frames,
            heavy: false,
            finisher: false,
            rubble_damage: None,
            kind: ProjectileKind::Dragon,
            piercing: true,
            radius_px: DRAGON_PROJECTILE_RADIUS_PX,
            travelled: 0.0,
            max_travel: DRAGON_PROJECTILE_REACH_PX,
            pierced: [u64::MAX; MAX_PIERCED],
            props_pierced: 0,
            life_frames: PROJECTILE_LIFE_FRAMES,
        }
    }

    /// Spawn a random position inside the arena, at least 220 px from the
    /// player (so enemies do not materialise on top of them).
    fn random_spawn_pos(&mut self) -> Vec2 {
        let player = self.player_pos();
        let mut pos = Vec2::ZERO;
        for _ in 0..8 {
            let x = self
                .rng
                .random_range(self.arena.min_x + 80.0..self.arena.max_x - 80.0);
            let y = self
                .rng
                .random_range(self.arena.min_y + 80.0..self.arena.max_y - 80.0);
            pos = Vec2::new(x, y);
            if pos.distance(player) > 220.0 {
                break;
            }
        }
        pos
    }

    /// Spawn the current wave's enemies (resolving spawns to indices).
    fn spawn_current_wave(&mut self) {
        self.medal = None;
        self.act_medal = None;
        self.place_props();
        let spawns = self.wave.current_spawns(&self.content);
        for (def_index, count) in spawns {
            for _ in 0..count {
                let pos = self.random_spawn_pos();
                self.spawn_enemy(def_index, pos);
            }
        }
        if (self.cursed || self.asura)
            && let Some(i) = self.content.enemies.iter().position(|e| e.id == "red_oni")
        {
            let pos = self.random_spawn_pos();
            self.spawn_enemy(i, pos);
        }
        self.wave.mark_spawned();
    }

    /// Spawn a scattered [`Drop`] at `pos` with the given payload. A
    /// `magnetized` drop flies to the player from any distance (golden fire,
    /// spec §6, 天照日輪戟).
    fn spawn_drop(&mut self, pos: Vec2, payload: DropPayload, magnetized: bool) {
        let angle = self.rng.random_range(0.0..std::f32::consts::TAU);
        let dir = Vec2::new(angle.cos(), angle.sin());
        let vel = dir
            * self
                .rng
                .random_range(DROP_SCATTER_VXY * 0.4..DROP_SCATTER_VXY);
        self.entities.insert(Entity::Drop(Drop {
            payload,
            pos_xy: pos,
            vel_xy: vel,
            pos_z: 10.0,
            vel_z: DROP_SCATTER_VZ,
            magnetized,
            bounces: 0,
        }));
    }
}

// ---------------------------------------------------------------------------
// Fixed-step tick (spec §8.1: deterministic 60 Hz, panic-free, alloc-free)
// ---------------------------------------------------------------------------

impl Sim {
    /// Advance the simulation by one fixed 60 Hz step.
    ///
    /// Order: buffer input → combo decay → player → enemies → pushbox →
    /// melee resolve → projectiles → drops → reap dead → waves → camera →
    /// run state → snapshot.
    ///
    /// Parry slow-motion (spec §5.3) scales the world `dt` while keeping the
    /// step rate fixed, so a seed replays frame-for-frame identically.
    pub fn tick(&mut self, input: &PlayerInput) {
        if self.run_over {
            return;
        }
        self.frame += 1;
        // The event feed is per-tick (spec §2.6): cleared before anything can
        // emit, so shrine frames emit too.
        self.events.clear();

        // The shrine freezes the world entirely (spec §5.3): it reads the
        // raw input edges itself and nothing else ticks.
        if self.shrine.is_some() {
            self.step_shrine(input);
            if let Some(tx) = &self.snapshot_tx {
                let snap = self.snapshot();
                let _ = tx.try_send(snap);
            }
            return;
        }

        if self.wave.is_spawned() && self.living_enemies() > 0 {
            self.review.ticks += 1;
        }
        let dt = if self.slowmo_frames > 0 {
            self.slowmo_frames -= 1;
            FIXED_DT_SEC * PARRY_SLOWMO_SCALE
        } else {
            FIXED_DT_SEC
        };

        self.precision_frames = self.precision_frames.saturating_sub(1);
        let rift_interact = input.interact && !self.prev_buttons.interact;
        self.buffer_input(input);
        self.combo.tick(self.frame);
        // Statuses (burn/shock) tick before actions so a shocked unit is gated
        // this same frame (spec §6).
        self.step_statuses();

        self.step_player(input, dt);
        if !self.enemy_tick_paused() {
            self.step_enemies(dt);
        }
        self.step_pushbox();
        self.resolve_melee();
        // `dual_wield` (spec §6.2, jade): the 疾風双段斬 tail lands on its own
        // due frame — every tick, even while the player is frozen in hitstop.
        self.step_dual_wield();
        self.step_projectiles(dt);
        // Lingering fire zones / micro tornadoes (spec §6).
        self.step_zones(dt);
        self.step_props();
        self.step_drops(dt);
        if !self.step_rift(rift_interact) {
            self.reap_dead();
            self.update_waves();
        }
        self.update_camera();
        self.check_run_state();

        if let Some(tx) = &self.snapshot_tx {
            let snap = self.snapshot();
            let _ = tx.try_send(snap);
        }
    }

    /// Combat buttons have an eight-tick buffer. A swap can wait a full reload.
    fn buffer_input(&mut self, input: &PlayerInput) {
        let prev = self.prev_buttons;
        let f = self.frame;
        if input.light && !prev.light {
            self.input.push(f, Button::Light);
        }
        if input.heavy && !prev.heavy {
            self.input.push(f, Button::Heavy);
        }
        if input.dodge && !prev.dodge {
            self.input.push(f, Button::Dodge);
        }
        if input.parry && !prev.parry {
            self.input.push(f, Button::Parry);
        }
        if input.interact && !prev.interact {
            self.input.push(f, Button::Interact);
        }
        if input.swap && !prev.swap {
            self.swap_pending = true;
        }
        self.prev_buttons = PrevButtons {
            light: input.light,
            heavy: input.heavy,
            dodge: input.dodge,
            parry: input.parry,
            interact: input.interact,
            swap: input.swap,
        };
    }

    /// Player: hitstop gate → action state → buffered actions → move → gun
    /// fire / recoil → physics.
    ///
    /// Uses direct `self.entities` access (not `player_mut`) so other `Sim`
    /// fields (`input`, `arena`, `weapon_*`, `player_dodge_dir`) stay reachable
    /// under disjoint-field borrows.
    fn step_player(&mut self, input: &PlayerInput, dt: f32) {
        let player_key = self.player_key;
        let frozen = match self.entities.get_mut(player_key) {
            Some(Entity::Combatant(p)) => p.hitstop.tick(),
            _ => false,
        };
        if frozen {
            return;
        }
        // 雪女 (spec §7, `ice_zone_and_spikes`): the ice-field slow factor
        // is read before the body borrow, like the parry bonus — walk and
        // dodge run at the factor while the player's centre stands inside
        // any active enemy ice field; attacks are not slowed.
        let ice_factor = specials::ice_field_speed_factor(
            self.player_pos(),
            self.entities.iter().filter_map(|(_, ent)| match ent {
                Entity::Zone(z) => Some(z),
                _ => None,
            }),
        );
        let Some(Entity::Combatant(p)) = self.entities.get_mut(player_key) else {
            return;
        };

        // `third_light_pierces` bookkeeping: a light swing's natural end
        // stamps the chain-window start frame after the tick.
        let was_light_swing = matches!(
            &p.fighter.action,
            Action::Attack { frame_data, .. } if *frame_data == self.weapon_light
        );
        if self.weapon_traits.third_light_pierces && p.fighter.in_hitstun() {
            self.saved_light = false;
            self.resumed_light = false;
            self.light_chain = 0;
            self.third_light_dash = false;
        }
        p.fighter.tick();
        if was_light_swing && matches!(p.fighter.action, Action::Idle) {
            self.light_swing_end = self.frame;
        }
        // 奧義 latch lifecycle (spec §1): the finisher swing ends naturally
        // (→ Idle) or is interrupted (→ hitstun / dead); any action that is
        // no longer an attack clears the latch. A swing still in progress
        // keeps it.
        if self.finisher && !matches!(p.fighter.action, Action::Attack { .. }) {
            self.finisher = false;
        }

        // A queued switch wins over a simultaneous attack, but never cuts
        // short recovery. Read the new weapon's parry bonus after switching.
        if self.swap_pending && matches!(p.fighter.action, Action::Idle) {
            self.swap_weapon();
        }
        let parry_bonus = self.parry_bonus_frames();
        let Some(Entity::Combatant(p)) = self.entities.get_mut(player_key) else {
            return;
        };

        // 麻痺 shock (spec §6): a shocked player cannot initiate attack/dodge/
        // parry this frame (movement is unaffected).
        let shocked = p.shock_frames > 0;

        // Consume buffered actions only when actionable — a press made during
        // hitstop/hitstun fires within the 8-frame buffer once control returns.
        if !shocked && !self.swap_pending && p.fighter.can_begin_attack() {
            if self.input.consume(self.frame, Button::Light).is_some() {
                let fd = self.weapon_light;
                // `third_light_pierces`: cancelling a hit-confirmed
                // predecessor keeps the chain without the window wait.
                let replaced = !matches!(p.fighter.action, Action::Idle);
                if p.fighter.begin_attack(fd) {
                    self.swing_props_hit = 0;
                    effects::begin_light_swing(
                        &mut self.light_chain,
                        &mut self.light_swing_end,
                        &mut self.third_light_dash,
                        self.frame,
                        replaced,
                        self.weapon_traits.third_light_pierces,
                    );
                    // A light swing is never the 奧義 finisher: the latch clears.
                    self.resumed_light =
                        std::mem::take(&mut self.saved_light) && self.light_chain > 1;
                    self.finisher = false;
                    push_event(&mut self.events, EventKind::Swing, p.body.pos_xy);
                }
            } else if self.input.consume(self.frame, Button::Heavy).is_some() {
                let fd = self.weapon_heavy;
                if p.fighter.begin_attack(fd) {
                    self.swing_props_hit = 0;
                    // A heavy swing breaks the light chain and any dash latch.
                    self.saved_light = false;
                    self.resumed_light = false;
                    self.light_chain = 0;
                    self.third_light_dash = false;
                    // 奧義 (spec §1): a heavy on a full gauge spends it exactly
                    // once here and latches the swing as the finisher; any
                    // other heavy start clears the latch.
                    if effects::begin_finisher_swing(&mut self.special_gauge, &mut self.finisher) {
                        push_event(&mut self.events, EventKind::Finisher, p.body.pos_xy);
                    }
                    push_event(&mut self.events, EventKind::Swing, p.body.pos_xy);
                }
            }
        }
        if !shocked
            && p.fighter.can_dodge()
            && self.input.consume(self.frame, Button::Dodge).is_some()
        {
            // 閃身續斬: only a light cancelled on hit gets a fresh
            // chain window. An idle dodge must never extend the timer.
            if self.weapon_traits.third_light_pierces
                && was_light_swing
                && p.fighter.can_cancel_current()
            {
                self.light_swing_end = self.frame;
                self.saved_light = self.light_chain < THIRD_LIGHT_PIERCES_STEP;
            }
            p.fighter.begin_dodge();
            push_event(&mut self.events, EventKind::Dodge, p.body.pos_xy);
            self.player_dodge_dir = if input.move_dir.length_squared() > 1e-4 {
                input.move_dir.normalize()
            } else {
                p.facing
            };
        }
        if !shocked
            && p.fighter.can_parry()
            && self.input.consume(self.frame, Button::Parry).is_some()
        {
            p.fighter.begin_parry();
            // `parry_window_plus_2f`: the bonus rides in the fighter state
            // for this parry — `parry_quality` and the tick read it.
            p.fighter.parry_bonus_frames = parry_bonus;
        }
        // Facing follows the move intent.
        if input.move_dir.length_squared() > 1e-4 {
            p.facing = input.move_dir.normalize();
        }

        let move_active = input.move_dir.length_squared() > 1e-4;
        // Gun shot deferred until after the body borrow ends (a `SlotMap`
        // cannot be inserted mid-`get_mut`).
        let mut shot_pending = None;
        // The gun latch rides in a local so the swing block below can read
        // and re-arm it while `p` borrows the entity map; it is written back
        // to the sim once the block is done.
        let mut gun_fired = self.gun_fired;
        match &p.fighter.action {
            Action::Idle => {
                p.body.vel_xy = if move_active {
                    input.move_dir.normalize() * PLAYER_MOVE_SPEED_PX_S * ice_factor
                } else {
                    Vec2::ZERO
                };
            }
            Action::Dodge { .. } => {
                p.body.vel_xy = self.player_dodge_dir * PLAYER_DODGE_SPEED_PX_S * ice_factor;
            }
            Action::Attack {
                frame_data,
                elapsed,
                ..
            } => {
                // `third_light_pierces` (spec §6): the third chain light dashes
                // along the facing; the arena clamp holds in `integrate_body`.
                // Gun recoil (spec §6.1): once the ball has left, the push
                // back fades under the player's linear damping instead of
                // snapping to zero; every other attack still roots the player.
                // The latch is `gun_fired` — never `hit_confirmed`, which a
                // ball must not set (that would open the cancel window and
                // skip the recovery frames).
                p.body.vel_xy = if self.third_light_dash && frame_data.is_active(*elapsed) {
                    p.facing * THIRD_LIGHT_DASH_SPEED_PX_S
                } else if self.player_gun && gun_fired {
                    p.body.vel_xy * (1.0 / (1.0 + p.damping * dt))
                } else {
                    Vec2::ZERO
                };
            }
            Action::Parry { .. } => {
                p.body.vel_xy = Vec2::ZERO;
            }
            Action::Hitstun { .. } => {
                // Knockback decays under linear damping (spec §4.1).
                p.body.vel_xy *= 1.0 / (1.0 + p.damping * dt);
            }
            Action::Dead => {
                p.body.vel_xy = Vec2::ZERO;
            }
        }

        // Gun (spec §6.1): the ball leaves on the first active frame of the
        // attack, exactly once per swing — the private `gun_fired` latch is
        // the ball counter, and hitstop around the shot only delays
        // `elapsed`, so the ball still fires once. `hit_confirmed` is never
        // touched: a ball must not confirm the swing (that would open the
        // hit-confirm cancel and skip the recovery frames); only the
        // perfect-parry instant reload lets the player fire early. The swing
        // carries the light/heavy profile (damage, knockback, hitstop) onto
        // the ball; `max_travel` is the weapon's range envelope.
        if self.player_gun {
            if let Action::Attack {
                frame_data,
                elapsed,
                ..
            } = &mut p.fighter.action
            {
                if *elapsed < frame_data.startup_frames {
                    // Still winding up: a fresh swing re-arms the latch.
                    gun_fired = false;
                } else if !gun_fired && *elapsed == frame_data.startup_frames {
                    gun_fired = true;
                    let fd = *frame_data;
                    let heavy = fd == self.weapon_heavy && fd != self.weapon_light;
                    shot_pending = Some(Projectile {
                        pos_xy: p.body.pos_xy + p.facing * (p.radius + PROJECTILE_RADIUS_PX),
                        vel_xy: p.facing * PROJECTILE_SPEED_PX_S,
                        pos_z: p.body.pos_z + 24.0,
                        side: Side::Player,
                        damage: fd.damage,
                        knockback: fd.knockback_xy,
                        poise_damage: fd.poise_damage,
                        hitstop_frames: fd.hitstop_frames,
                        heavy,
                        // 奧義 (spec §1): the ball of the gauge-spending swing
                        // carries the finisher with it.
                        finisher: self.finisher,
                        rubble_damage: None,
                        piercing: true,
                        kind: ProjectileKind::Ball,
                        radius_px: PROJECTILE_RADIUS_PX,
                        travelled: 0.0,
                        max_travel: fd.hitbox_extent.x,
                        pierced: [u64::MAX; MAX_PIERCED],
                        props_pierced: 0,
                        life_frames: PROJECTILE_LIFE_FRAMES,
                    });
                    // Recoil (spec §6.1): opposite the facing; the arena
                    // clamp still holds through `integrate_body` below.
                    let recoil = if heavy {
                        RECOIL_HEAVY_PX_S
                    } else {
                        RECOIL_LIGHT_PX_S
                    };
                    p.body.vel_xy = -p.facing * recoil;
                }
            }
        }
        self.gun_fired = gun_fired;

        // `third_hit_golden_dragon_pierce` + `ultimate_yellow_dragon_5hit_iai`
        // (spec §6, 金墨龍神太刀): the ult's two signature moments both land
        // on a swing's first active frame, exactly once — `elapsed` counts
        // up from 0 and hitstop only delays it, so `== startup_frames` fires
        // a single time per swing. Deferred like the gun ball: a `SlotMap`
        // cannot be inserted into (nor a zone planted) mid-`get_mut`.
        let mut dragon_pending = None;
        let mut iai_pending = false;
        let mut void_hole_pending = None;
        if let Action::Attack {
            frame_data,
            elapsed,
            ..
        } = &p.fighter.action
        {
            let first_active = *elapsed == frame_data.startup_frames;
            if first_active
                && self.weapon_traits.third_hit_golden_dragon_pierce
                && self.light_chain == THIRD_LIGHT_PIERCES_STEP
            {
                dragon_pending = Some((p.body.pos_xy, p.body.pos_z, p.facing, p.radius));
            }
            if first_active && self.finisher && self.weapon_traits.ultimate_yellow_dragon_5hit_iai {
                iai_pending = true;
            }
            // `void_gravity_black_hole` (spec §6, 紫電虛空金碎棒): the heavy's
            // active frames ending — hit or miss — plants the void hole at the
            // slam point (the player plus half the heavy's range ahead);
            // `== startup + active` fires exactly once per swing, the same
            // guarantee as the first-active-frame checks above. The field
            // comparisons inline the gun block's heavy test: `is_player_heavy`
            // is a `&self` method and `p` already borrows the entity map.
            if *elapsed == frame_data.startup_frames + frame_data.active_frames
                && *frame_data == self.weapon_heavy
                && *frame_data != self.weapon_light
                && self.weapon_traits.void_gravity_black_hole
            {
                void_hole_pending =
                    Some(p.body.pos_xy + p.facing * (frame_data.hitbox_extent.x * 0.5));
            }
        }

        if integrate_body(&mut p.body, &self.arena, dt) {
            p.hitstop.apply(WALL_BOUNCE_HITSTOP_FRAMES);
            push_event(&mut self.events, EventKind::WallBounce, p.body.pos_xy);
        }

        if let Some(ball) = shot_pending {
            push_event(&mut self.events, EventKind::GunShot, ball.pos_xy);
            self.entities.insert(Entity::Projectile(ball));
        }
        if let Some((pos, pos_z, facing, radius)) = dragon_pending {
            let bolt = self.golden_dragon_bolt(pos, pos_z, facing, radius);
            self.entities.insert(Entity::Projectile(bolt));
        }
        if iai_pending {
            self.spawn_iai_zones();
        }
        if let Some(pos) = void_hole_pending {
            self.spawn_void_hole(pos);
        }
    }

    /// Enemies: hitstop gate → AI decision → move/attack → physics → 壁咚.
    ///
    /// Projectile spawns are collected into a buffer and flushed after the
    /// iteration (the `SlotMap` cannot be mutated mid-`iter_mut`).
    fn step_enemies(&mut self, dt: f32) {
        // Copy the player's position once (avoids a double borrow of entities).
        let player_pos = self.player_pos();
        let player_alive = self.player().is_some_and(|p| p.is_alive());
        // 影眾忍者 (spec §7, `teleport_backstab`): the teleport lands behind
        // the player's facing — copy it once like the position.
        let player_facing = self.player().map_or(Vec2::X, |p| p.facing);

        let mut pending = std::mem::take(&mut self.pending_projectiles);
        pending.clear();
        let mut blasts = std::mem::take(&mut self.pending_explosions);
        blasts.clear();
        let mut bounced = std::mem::take(&mut self.key_buffer);
        bounced.clear();
        let mut fire = std::mem::take(&mut self.pending_roll_fire);
        fire.clear();
        let mut rings = Vec::new();
        let mut summon = false;
        let mut rain = false;
        let mut ice_casts = std::mem::take(&mut self.pending_ice_casts);
        ice_casts.clear();
        let mut icicles = std::mem::take(&mut self.pending_icicles);
        icicles.clear();
        // 雪女 (spec §7, `ice_zone_and_spikes`): the ice fields already
        // alive — at most [`specials::ICE_FIELD_MAX_ALIVE`] (ours) across
        // all snow women. Counted here, before the loop, because the
        // `SlotMap` cannot be scanned mid-`iter_mut`; the counter grows as
        // the loop casts (each cast reserves its slot), so a cast that
        // would pass the cap finds none left and lands nothing.
        let mut ice_fields_alive = self
            .entities
            .iter()
            .filter(|(_, ent)| matches!(ent, Entity::Zone(z) if z.kind == ZoneKind::IceField))
            .count();

        for (key, ent) in self.entities.iter_mut() {
            let Entity::Combatant(c) = ent else { continue };
            if c.side != Side::Enemy {
                continue;
            }
            if !c.is_alive() {
                // The dead carry no aim (spec §7, `aimed_shot`): `reap_dead`
                // removes the corpse, but nothing may read a dead gunner's
                // aim in between.
                c.aim = None;
                continue;
            }
            // 骸骨武士 (spec §7, `block_first`): the guard-down timer counts
            // down every frame — at zero the guard is raised again, unless
            // hitstun or shock holds it down ([`Combatant::is_guarding`]).
            if c.special == Some(EnemySpecial::BlockFirst) {
                c.guard_frames = c.guard_frames.saturating_sub(1);
            }
            if c.hitstop.tick() {
                continue; // frozen this tick
            }
            c.fighter.tick();

            let in_hitstun = matches!(c.fighter.action, Action::Hitstun { .. });
            // 火繩槍足輕 (spec §7, `aimed_shot`): a staggered gunner drops his
            // aim — the wind-up is broken and no ball comes.
            if in_hitstun {
                c.aim = None;
            }
            // 輪入道 (spec §7, `rolling_charge_wall_bounce_x2`): hitstun ends
            // a rolling charge in progress — the bounce count and the tail
            // reset with it, so the next charge starts clean (death reaps the
            // entity outright, counters and all).
            if in_hitstun && c.special == Some(EnemySpecial::RollingChargeWallBounceX2) {
                c.roll_bounces = 0;
                c.roll_tail_frames = 0;
                c.roll_travel_px = 0.0;
            }
            // 雪女 (spec §7, `ice_zone_and_spikes`): the icicle rain steps
            // here — a stagger stops the rest (the brain drops the held
            // attack token with it), while the icicles already placed are
            // zones and still fall; death reaps the entity outright. The
            // countdown runs before the decision match, so the cast frame
            // itself only sets the schedule up — the first icicle falls
            // with the cast (the Attack arm below), the next two
            // [`specials::ICICLE_DROP_SPACING_FRAMES`] (ours) frames
            // apart. The positions ride the deferred buffer like the fire
            // trail: spawned after the loop (loop safety).
            if c.special == Some(EnemySpecial::IceZoneAndSpikes) {
                if in_hitstun {
                    c.icicles_pending = 0;
                } else if c.icicles_pending > 0 {
                    c.icicle_timer = c.icicle_timer.saturating_sub(1);
                    if c.icicle_timer == 0 {
                        c.icicles_pending -= 1;
                        c.icicle_timer = specials::ICICLE_DROP_SPACING_FRAMES;
                        icicles.push(player_pos);
                    }
                }
            }
            c.body.in_hitstun = in_hitstun;
            // The 壁咚 latch only matters mid-combo; clear it on recovery.
            if !in_hitstun {
                c.body.reset_combo();
                // The board-ignition latch dies with the combo too: a body
                // that recovered without a 壁咚 bounce leaves no burning
                // board on its next hit.
                c.wall_ignite = false;
                // The juggle chain ends with the combo too: a recovered body
                // carries no stale air-juggle count — a slam snap lands the
                // body without the landing reset — so hovering is never "in"
                // a juggle and the next launch starts clean (spec §4.3
                // anti-infinite).
                c.body.air_juggle_hits = 0;
            }

            // The brain sees the reach the swing actually covers, not the
            // data range: a 300 px wanyudo with a ~118 px swing would hold
            // at 300 px and swing at air. Ranged units keep their data
            // range — projectiles, not swings. The spearman's thrust
            // (spec §7) keeps its full data range too: its 150 px line
            // out-reaches the swing cap, so capping would make it hold out
            // of range and swing at air. The 僧兵's windmill sweep
            // (spec §7) sees his full 170 px half-circle for the same
            // reason. The ninja (spec §7) throws knives instead of swinging
            // and besieges at his full 180 px data range. The 提燈小僧
            // (spec §7) winds its fuse at its full 120 px data range too:
            // the burst reach, not a swing cap. The 鴉天狗 (spec §7) dives
            // at the player's position from its full 200 px data range: the
            // dive's reach is the flight, not a swing cap. The 輪入道 (spec
            // §7) charges along the X axis from its full 300 px data range:
            // the charge's reach is the roll across the arena, not a swing
            // cap.
            let seen_attack_range =
                if c.is_ranged || c.special.is_some_and(EnemySpecial::uses_full_range) {
                    c.attack_range_px
                } else {
                    c.attack_range_px.min(ENEMY_SWING_REACH_PX)
                };
            let perception = Perception {
                self_pos: c.body.pos_xy,
                target_pos: player_pos,
                attack_range_px: seen_attack_range,
                telegraph_frames: c.telegraph_frames,
                is_ranged: c.is_ranged,
                in_hitstun,
                is_dead: !player_alive,
                // 火繩槍足輕 (spec §7, `aimed_shot`): the gunner backs off
                // below 60% of his attack range when he cannot wind up; every
                // other enemy keeps the generic hold (0.0 = never retreat).
                keep_distance_px: if c.special == Some(EnemySpecial::AimedShot) {
                    c.attack_range_px * specials::AIMED_SHOT_KEEP_DISTANCE_FRACTION
                } else {
                    0.0
                },
                // 僧兵 (spec §7, `windmill_sweep`), 鴉天狗 (spec §7,
                // `dive_kick`) and 輪入道 (spec §7,
                // `rolling_charge_wall_bounce_x2`): the sweep, the dive and
                // the rolling charge outlive the brain's RECOVER_FRAMES —
                // the attack token may not be free before the swing ends —
                // so these specials report `swing_running` and the Recover
                // state holds the token until they are over. The 雪女's
                // icicle rain (spec §7, `ice_zone_and_spikes`) reports it
                // too until its last icicle is placed — `icicles_pending`
                // runs out on that very drop, so the held token is freed
                // the frame the third icicle falls.
                swing_running: c.slashes_left > 0
                    || (matches!(
                        c.special,
                        Some(EnemySpecial::WindmillSweep)
                            | Some(EnemySpecial::IaiSummonAndSwordRain)
                            | Some(EnemySpecial::DiveKick)
                            | Some(EnemySpecial::RollingChargeWallBounceX2)
                    ) && matches!(c.fighter.action, Action::Attack { .. }))
                    || (c.special == Some(EnemySpecial::IceZoneAndSpikes) && c.icicles_pending > 0),
            };

            // 麻痺 shock (spec §6): a shocked combatant cannot act — the brain
            // is not stepped at all (an in-progress swing was already cancelled
            // into hitstun by `step_statuses`).
            if in_hitstun || c.shock_frames > 0 || !player_alive {
                c.slashes_left = 0;
            }
            let follow = c.slashes_left > 0 && c.fighter.can_begin_attack();
            let decision = if c.shock_frames > 0 {
                AiDecision::Hold
            } else if let Some(brain) = c.brain.as_mut() {
                step_brain(brain, &perception, &mut self.tokens)
            } else {
                AiDecision::Hold
            };
            let decision = if follow { AiDecision::Attack } else { decision };
            c.telegraphing = decision == AiDecision::Telegraph;

            // 火繩槍足輕 (spec §7, `aimed_shot`): the aim tracks the player
            // through the wind-up, but
            // [`specials::AIMED_SHOT_AIM_LOCK_FRAMES`] frames before the
            // telegraph ends it locks — the ball flies along the locked
            // direction, not at the player's position at the shot. The brain
            // timer counts up inside the `Telegraph` state, so the frames
            // left in it are `telegraph_frames - timer`.
            if c.special == Some(EnemySpecial::AimedShot) && decision == AiDecision::Telegraph {
                let locked = c.brain.as_ref().is_some_and(|b| {
                    b.timer + specials::AIMED_SHOT_AIM_LOCK_FRAMES >= u32::from(c.telegraph_frames)
                });
                if !locked {
                    let to_player = player_pos - c.body.pos_xy;
                    if to_player.length_squared() > 0.0 {
                        c.aim = Some(to_player.normalize());
                    }
                }
            }

            // 影眾忍者 (spec §7, `teleport_backstab`): on the FIRST frame of
            // the wind-up — the brain timer is still 0 — a charged ninja
            // vanishes to 90 px behind the player (the player's position
            // minus the player's facing, ours), clamped into the arena, and
            // faces them. One `Teleport` event for the place he left, one
            // for the place he arrives. The latch flips with every wind-up,
            // so only every other attack teleports (the first does; ours);
            // the others throw from where they stand.
            if c.special == Some(EnemySpecial::TeleportBackstab)
                && decision == AiDecision::Telegraph
                && c.brain.as_ref().is_some_and(|b| b.timer == 0)
            {
                let from = c.body.pos_xy;
                if c.teleport_ready {
                    let behind = player_pos - player_facing * specials::TELEPORT_BEHIND_PX;
                    c.body.pos_xy = Vec2::new(
                        behind.x.clamp(self.arena.min_x, self.arena.max_x),
                        behind.y.clamp(self.arena.min_y, self.arena.max_y),
                    );
                    push_event(&mut self.events, EventKind::Teleport, from);
                    push_event(&mut self.events, EventKind::Teleport, c.body.pos_xy);
                    c.facing = (player_pos - c.body.pos_xy).normalize_or_zero();
                }
                c.teleport_ready = !c.teleport_ready;
            }

            match decision {
                AiDecision::Advance => {
                    let dir = (player_pos - c.body.pos_xy).normalize_or_zero();
                    c.facing = dir;
                    c.body.vel_xy = dir * c.move_speed;
                }
                AiDecision::Retreat => {
                    let away = (c.body.pos_xy - player_pos).normalize_or_zero();
                    c.facing = (-away).normalize_or_zero();
                    c.body.vel_xy = away * c.move_speed;
                }
                AiDecision::Hold | AiDecision::Telegraph => {
                    c.body.vel_xy = if in_hitstun {
                        c.body.vel_xy * (1.0 / (1.0 + c.damping * dt))
                    } else {
                        Vec2::ZERO
                    };
                    // A besieging enemy keeps its eyes on the player: an
                    // in-range Hold that is neither attacking, telegraphing
                    // nor staggered turns to face them (spec §4.2 spacing).
                    // The spearman's thrust (spec §7) is one exception: once
                    // the swing is running the facing is committed — the
                    // thrust line must not rotate off its target mid-swing.
                    // The 僧兵's windmill sweep (spec §7) commits its facing
                    // the same way: the half-circle must not rotate off its
                    // target mid-sweep. The 鴉天狗's dive (spec §7,
                    // `dive_kick`) too: the flight runs along the facing
                    // committed at the telegraph's end. The 輪入道's rolling
                    // charge (spec §7, `rolling_charge_wall_bounce_x2`) too:
                    // the wheel rolls along the X axis the charge committed —
                    // it must not turn off its line mid-roll.
                    let committed_swing_running = matches!(c.fighter.action, Action::Attack { .. })
                        && matches!(
                            c.special,
                            Some(EnemySpecial::Thrust)
                                | Some(EnemySpecial::WindmillSweep)
                                | Some(EnemySpecial::DiveKick)
                                | Some(EnemySpecial::RollingChargeWallBounceX2)
                        );
                    if decision == AiDecision::Hold
                        && !in_hitstun
                        && perception.in_range()
                        && !committed_swing_running
                    {
                        c.facing = (player_pos - c.body.pos_xy).normalize_or_zero();
                    }
                    // 提燈小僧 (spec §7, `self_destruct`): the fuse IS the
                    // telegraph — while it burns the spirit drifts toward
                    // the player at half its ground speed (ours), closing
                    // until the burst. A staggered spirit is not winding
                    // up, so the fuse never drifts during hitstun.
                    if c.special == Some(EnemySpecial::SelfDestruct)
                        && decision == AiDecision::Telegraph
                    {
                        let dir = (player_pos - c.body.pos_xy).normalize_or_zero();
                        c.facing = dir;
                        c.body.vel_xy =
                            dir * (c.move_speed * specials::SELF_DESTRUCT_MOVE_FRACTION);
                    }
                    // 輪入道 (spec §7, `rolling_charge_wall_bounce_x2`): the
                    // wind-up is a Y-only slide — the wheel slides toward the
                    // player's Y, reaching it exactly on the last telegraph
                    // frame, so the charge that starts from here runs along X
                    // on the player's line. The frames left in the wind-up are
                    // `telegraph_frames - timer` (the brain's timer counts up
                    // from 0); X never moves.
                    if c.special == Some(EnemySpecial::RollingChargeWallBounceX2)
                        && decision == AiDecision::Telegraph
                    {
                        let frames_left = u32::from(c.telegraph_frames)
                            .saturating_sub(c.brain.as_ref().map_or(0, |b| b.timer))
                            .max(1);
                        let gap_y = player_pos.y - c.body.pos_xy.y;
                        c.body.vel_xy = Vec2::new(0.0, gap_y / (frames_left as f32 * dt));
                    }
                }
                AiDecision::Attack => {
                    // 雪女 (spec §7, `ice_zone_and_spikes`): the wind-up
                    // ends in an ice field cast at the player's position —
                    // not the generic ball. The field deals no damage; it
                    // slows by presence
                    // ([`crate::specials::ice_field_speed_factor`]). At
                    // most two fields are alive across all snow women
                    // (ours); when two are alive she casts nothing. The
                    // cast rides the deferred buffer like the volley and
                    // the fire trail: the `SlotMap` cannot be mutated
                    // mid-`iter_mut`.
                    if c.special == Some(EnemySpecial::FoxFireBulletHell) {
                        c.body.vel_xy = Vec2::ZERO;
                        specials::fox_volley(
                            c,
                            player_pos,
                            self.frame as f32 * 0.021,
                            &mut pending,
                        );
                    } else if c.special == Some(EnemySpecial::Shockwave) {
                        c.body.vel_xy = Vec2::ZERO;
                        rings.push((c.body.pos_xy, c.attack_damage));
                        push_event(&mut self.events, EventKind::Swing, c.body.pos_xy);
                    } else if c.special == Some(EnemySpecial::IceZoneAndSpikes) {
                        c.body.vel_xy = Vec2::ZERO;
                        c.facing = (player_pos - c.body.pos_xy).normalize_or_zero();
                        if ice_fields_alive < specials::ICE_FIELD_MAX_ALIVE {
                            // Reserve the slot: the field is dealt after the
                            // loop, so a second snow woman casting this same
                            // frame sees the updated count.
                            ice_fields_alive += 1;
                            ice_casts.push(player_pos);
                        }
                        // The rain starts with the cast (spec §7): three
                        // icicles (manual), the first falling here at the
                        // player's position at the moment — they come also
                        // when two ice fields are alive; the cap lands the
                        // cast and nothing. The next two follow
                        // [`specials::ICICLE_DROP_SPACING_FRAMES`] (ours)
                        // frames apart — the countdown above ran before
                        // this match, so this frame only sets the schedule
                        // up.
                        c.icicles_pending = specials::ICICLE_COUNT.saturating_sub(1);
                        c.icicle_timer = specials::ICICLE_DROP_SPACING_FRAMES;
                        icicles.push(player_pos);
                    } else {
                        if c.special == Some(EnemySpecial::IaiSummonAndSwordRain) {
                            if follow {
                                c.slashes_left -= 1;
                            } else if c.hp <= c.max_hp / 2 {
                                c.slashes_left = 2;
                                rain = true;
                            } else {
                                c.slashes_left = 1;
                                summon = true;
                            }
                        }
                        specials::start_attack(
                            c,
                            player_pos,
                            self.arena,
                            dt,
                            &mut pending,
                            &mut blasts,
                            &mut self.events,
                        );
                    }
                }
            }

            // 鴉天狗 (spec §7, `dive_kick`): while the dive is active the
            // body flies along its committed facing at dive speed — the
            // Hold branch's zeroed velocity must not stop the flight
            // mid-air, so this rides after the decision match.
            let diving = c.special == Some(EnemySpecial::DiveKick) && c.fighter.attack_is_active();
            if diving {
                c.body.vel_xy = c.facing * specials::DIVE_SPEED_PX_S;
            }

            // 輪入道 (spec §7, `rolling_charge_wall_bounce_x2`): while the
            // charge is active the wheel rolls along X only, toward its
            // facing, at roll speed (ours) — the Hold branch's zeroed
            // velocity must not stop the roll, and the Y slide ended with
            // the telegraph.
            let rolling = c.special == Some(EnemySpecial::RollingChargeWallBounceX2)
                && c.fighter.attack_is_active();
            if rolling {
                c.body.vel_xy = Vec2::new(c.facing.x * specials::ROLLING_CHARGE_SPEED_PX_S, 0.0);
            }

            // 輪入道 (spec §7, `rolling_charge_wall_bounce_x2`): a perfect
            // parry derails the charge — while the tumble counter runs, the
            // wheel tumbles away from the player along the line player →
            // wheel at tumble speed (ours), in hitstun the whole way (the
            // parry armed both counters together and hitstop pauses them
            // together). The direction is read live: the wheel only ever
            // moves further along the line, and a wheel exactly on the
            // player normalizes to zero (no NaN). Like the dive and the
            // roll, this rides after the decision match so the Hold branch's
            // damping cannot slow the tumble.
            if c.tumble_frames > 0 {
                let away = (c.body.pos_xy - player_pos).normalize_or_zero();
                c.body.vel_xy = away * specials::ROLLING_PARRY_TUMBLE_SPEED_PX_S;
                c.tumble_frames -= 1;
            }

            // Hovering floaters (spec §7): outside hitstun a `hover_z > 0`
            // enemy holds its rest height — Z moves toward `hover_z` at
            // HOVER_CLIMB_SPEED_PX_S, never past it, with `vel_z` 0, instead
            // of gravity. X-Y motion and the arena clamp carry on; the 壁咚
            // rule is hitstun-gated, so it cannot fire here. In hitstun the
            // body falls as today, so launches and juggles still work. The
            // 鴉天狗's dive (spec §7, `dive_kick`) is the exception while it
            // flies: the hover Z falls evenly to 0 across the recorded
            // travel, and a grounded dive in recovery holds its Z until the
            // attack action ends — then the climb restores the rest height.
            if !in_hitstun && c.hover_z > 0.0 {
                c.body.pos_xy += c.body.vel_xy * dt;
                c.body.pos_xy.x = c.body.pos_xy.x.clamp(self.arena.min_x, self.arena.max_x);
                c.body.pos_xy.y = c.body.pos_xy.y.clamp(self.arena.min_y, self.arena.max_y);
                c.body.vel_z = 0.0;
                if diving {
                    // The Z falls evenly from `hover_z` to 0 across the
                    // recorded travel to the player — the tengu lands exactly
                    // where it committed to fly to. A dive with no recorded
                    // travel grounds at once.
                    let fall = if c.dive_travel_px > 0.0 {
                        c.hover_z * specials::DIVE_SPEED_PX_S * dt / c.dive_travel_px
                    } else {
                        c.hover_z
                    };
                    c.body.pos_z = (c.body.pos_z - fall).max(0.0);
                } else if c.special != Some(EnemySpecial::DiveKick)
                    || !matches!(c.fighter.action, Action::Attack { .. })
                {
                    let climb = HOVER_CLIMB_SPEED_PX_S * dt;
                    c.body.pos_z += (c.hover_z - c.body.pos_z).clamp(-climb, climb);
                }
            } else if integrate_body(&mut c.body, &self.arena, dt) {
                bounced.push(key);
            }

            // 輪入道 (spec §7, `rolling_charge_wall_bounce_x2`): the rolling
            // charge turns at the arena's side walls — a wall contact flips
            // the facing to the other X direction and opens a new leg: the
            // bounce count goes up (spec §7: `wall_bounce_x2` — two), the
            // tail restarts and the hit confirm clears, so the new leg may
            // strike again. Two bounces and the charge runs out
            // [`specials::ROLLING_CHARGE_TAIL_FRAMES`] (ours) later; a third
            // wall reach ends it at once. Hitstun ends the charge too (the
            // stagger reset the counters above); death reaps the entity.
            if rolling {
                // 輪入道 (spec §7, `rolling_charge_wall_bounce_x2`): the roll
                // leaves fire (ours) — every 90 px (ours) of travel drops a
                // Fire zone at the wheel's position. The positions are
                // collected here and spawned after the loop (loop safety),
                // like the 提燈小僧 bursts.
                c.roll_travel_px += specials::ROLLING_CHARGE_SPEED_PX_S * dt;
                while c.roll_travel_px >= specials::ROLLING_FIRE_SPACING_PX {
                    c.roll_travel_px -= specials::ROLLING_FIRE_SPACING_PX;
                    fire.push(c.body.pos_xy);
                }
                let at_wall = (c.body.pos_xy.x <= self.arena.min_x && c.facing.x < 0.0)
                    || (c.body.pos_xy.x >= self.arena.max_x && c.facing.x > 0.0);
                if at_wall {
                    if c.roll_bounces >= 2 {
                        // A third wall reach: the charge ends here, no
                        // third bounce.
                        c.fighter.action = Action::Idle;
                        c.body.vel_xy = Vec2::ZERO;
                    } else {
                        c.facing.x = -c.facing.x;
                        c.roll_bounces += 1;
                        c.roll_tail_frames = 0;
                        // A new leg: the confirm clears so this leg may
                        // strike the player again.
                        if let Action::Attack { hit_confirmed, .. } = &mut c.fighter.action {
                            *hit_confirmed = false;
                        }
                    }
                } else if c.roll_bounces >= 2 {
                    // The tail: 60 frames (ours) after the second bounce the
                    // charge runs out.
                    c.roll_tail_frames += 1;
                    if c.roll_tail_frames >= specials::ROLLING_CHARGE_TAIL_FRAMES {
                        c.fighter.action = Action::Idle;
                        c.body.vel_xy = Vec2::ZERO;
                    }
                }
            }
        }

        // Deal the 輪入道 parry-tumble contact damage (spec §7,
        // `rolling_charge_wall_bounce_x2`) after the entity loop: a derailed
        // wheel's body circle — no hitbox bonus, the tumble is not a swing —
        // strikes every OTHER living enemy it touches with the tumble damage
        // (ours) and the melee hitstun, each at most once per tumble: the
        // pairs already struck live in `tumble_victims` until the tumble
        // ends. A kill is reaped with its drops by `reap_dead` later in the
        // step, and the wheel itself takes nothing extra. The scan records
        // the pairs immutably and a second pass deals them, so no body is
        // read while it is mutated (loop safety), like the bursts below.
        let struck_from = self.tumble_victims.len();
        let mut any_tumbling = false;
        for (wkey, went) in self.entities.iter() {
            let Entity::Combatant(w) = went else { continue };
            if w.tumble_frames == 0 || !w.is_alive() {
                continue;
            }
            any_tumbling = true;
            let (wpos, wradius) = (w.body.pos_xy, w.radius);
            for (vkey, vent) in self.entities.iter() {
                let Entity::Combatant(v) = vent else { continue };
                if vkey == wkey || v.side != Side::Enemy || !v.is_alive() {
                    continue;
                }
                if self.tumble_victims.contains(&(wkey, vkey)) {
                    continue;
                }
                if !circle_overlap(wpos, wradius, v.body.pos_xy, v.radius) {
                    continue;
                }
                self.tumble_victims.push((wkey, vkey));
            }
        }
        for &(_, vkey) in self.tumble_victims.iter().skip(struck_from) {
            let Some(Entity::Combatant(v)) = self.entities.get_mut(vkey) else {
                continue;
            };
            v.hurt(specials::ROLLING_PARRY_TUMBLE_DAMAGE);
            if v.is_alive() {
                v.fighter.enter_hitstun(MELEE_HITSTUN_FRAMES);
                v.body.in_hitstun = true;
            }
        }
        // The tumble is over: the victim list resets with the last wheel, so
        // the next tumble starts clean.
        if !any_tumbling {
            self.tumble_victims.clear();
        }

        // Deal the 提燈小僧 bursts (spec §7, `self_destruct`) after the
        // entity loop: every combatant whose circle touches the burst
        // radius is hit at once, and the pass must not run while the loop
        // above is still mutating bodies (loop safety). The player takes
        // the spirit's full attack damage — dodged by i-frames, never
        // parried, the burst not being a swing; every other combatant
        // takes half.
        for (center, damage) in blasts.drain(..) {
            push_event(&mut self.events, EventKind::Explosion, center);
            self.blast_props(center, specials::SELF_DESTRUCT_RADIUS_PX, damage);
            for (_, ent) in self.entities.iter_mut() {
                let Entity::Combatant(t) = ent else { continue };
                if !t.is_alive() {
                    continue;
                }
                if !circle_overlap(
                    center,
                    specials::SELF_DESTRUCT_RADIUS_PX,
                    t.body.pos_xy,
                    t.radius,
                ) {
                    continue;
                }
                if precision::evaded(t, &mut self.precision_frames, &mut self.events) {
                    continue;
                }
                let dmg = if t.side == Side::Player {
                    damage
                } else {
                    damage / 2
                };
                if dmg > 0 {
                    t.hurt(dmg);
                    if t.side == Side::Player {
                        push_event(&mut self.events, EventKind::PlayerHurt, t.body.pos_xy);
                    }
                }
            }
        }

        // Deal the 輪入道 fire trail (spec §7, `rolling_charge_wall_bounce_x2`):
        // one Fire zone per 90 px (ours) of roll at the positions the loop
        // recorded — inserted after it (loop safety). The zones are owned by
        // the Enemy: `zone_damage` skips the owner's side, so the trail burns
        // the player and spares every other enemy.
        for pos in fire.drain(..) {
            self.spawn_zone(
                ZoneKind::Fire,
                pos,
                specials::ROLLING_FIRE_RADIUS_PX,
                specials::ROLLING_FIRE_DELAY_FRAMES,
                specials::ROLLING_FIRE_LIFE_FRAMES,
                specials::ROLLING_FIRE_DAMAGE,
                specials::ROLLING_FIRE_TICK_FRAMES,
                Side::Enemy,
            );
        }

        // Deal the 雪女 ice fields (spec §7, `ice_zone_and_spikes`): one
        // field at each recorded player position — inserted after the loop
        // (loop safety). No damage and no ticks: the field slows by
        // presence, owner the Enemy.
        for (pos, damage) in rings {
            self.spawn_zone(
                ZoneKind::Shockwave,
                pos,
                0.0,
                1,
                100,
                damage,
                0,
                Side::Enemy,
            );
        }
        if rain {
            for i in -2i32..=2 {
                self.spawn_zone(
                    ZoneKind::Iai,
                    player_pos + Vec2::new(i as f32 * 88.0, 0.0),
                    54.0,
                    36 + i.unsigned_abs() as u16 * 6,
                    12,
                    14,
                    0,
                    Side::Enemy,
                );
            }
        }
        if summon
            && self.living_enemies() < 5
            && let Some(index) = self
                .content
                .enemies
                .iter()
                .position(|e| e.id == "ashigaru_spear")
        {
            let pos = self.random_spawn_pos();
            self.spawn_enemy(index, pos);
        }
        for pos in ice_casts.drain(..) {
            self.spawn_zone(
                ZoneKind::IceField,
                pos,
                specials::ICE_FIELD_RADIUS_PX,
                specials::ICE_FIELD_DELAY_FRAMES,
                specials::ICE_FIELD_LIFE_FRAMES,
                0,
                0,
                Side::Enemy,
            );
        }

        // Deal the 雪女 icicle rain (spec §7, `ice_zone_and_spikes`): one
        // icicle at each recorded player position — inserted after the loop
        // (loop safety), like the fire trail and the fields. The icicle
        // warms up for its delay (the visible warning), deals its damage
        // exactly once when the warm-up ends, then expires; owner the
        // Enemy, so only the player is hurt.
        for pos in icicles.drain(..) {
            self.spawn_zone(
                ZoneKind::Icicle,
                pos,
                specials::ICICLE_RADIUS_PX,
                specials::ICICLE_DELAY_FRAMES,
                specials::ICICLE_LIFE_FRAMES,
                specials::ICICLE_DAMAGE,
                0,
                Side::Enemy,
            );
        }

        // Flush ranged projectiles.
        for proj in pending.drain(..) {
            self.entities.insert(Entity::Projectile(proj));
        }
        self.pending_projectiles = pending;
        self.pending_explosions = blasts;
        self.pending_roll_fire = fire;
        self.pending_ice_casts = ice_casts;
        self.pending_icicles = icicles;

        // Apply 壁咚 wall-crash damage (spec §4.3): +18% of the hit that slammed
        // them, plus impact hitstop + shake. Post-loop so `self` is free.
        for key in bounced.drain(..) {
            let mut ignite_at = None;
            if let Some(Entity::Combatant(c)) = self.entities.get_mut(key) {
                let crash = ((c.last_hit_damage as f32) * WALL_BOUNCE_DAMAGE_BONUS).round() as i32;
                if crash > 0 {
                    c.hurt(crash);
                }
                c.hitstop.apply(WALL_BOUNCE_HITSTOP_FRAMES);
                push_event(&mut self.events, EventKind::WallBounce, c.body.pos_xy);
                // `ignites_boards_3s` (spec §6.2): a wall bounce of a target
                // the fire fan struck leaves a burning board at the wall. The
                // latch is consumed here — one Fire zone per latched hit.
                if c.wall_ignite {
                    c.wall_ignite = false;
                    ignite_at = Some(c.body.pos_xy);
                }
            }
            if let Some(pos) = ignite_at {
                self.spawn_zone(
                    ZoneKind::Fire,
                    pos,
                    BOARD_FIRE_RADIUS_PX,
                    0,
                    BOARD_FIRE_LIFE_FRAMES,
                    BOARD_FIRE_DAMAGE,
                    BOARD_FIRE_TICK_FRAMES,
                    Side::Player,
                );
                push_event(&mut self.events, EventKind::FireIgnite, pos);
            }
            self.add_shake(SHAKE_HEAVY_HIT_PX, SHAKE_HEAVY_HIT_DECAY);
        }
        self.key_buffer = bounced;
    }

    /// Soft pushbox (spec §4.2): after bodies move and before melee resolves,
    /// separate living combatants standing inside each other.
    ///
    /// Overlap is a box test — a pair overlaps when `|dx| < box.x` and
    /// `|dy| < box.y` — with [`PUSHBOX_ENEMY`] for enemy–enemy pairs and
    /// [`PUSHBOX_PLAYER`] for player–enemy pairs. An overlapping pair is
    /// pushed apart along the axis of smaller overlap by the full overlap
    /// amount: enemy–enemy pairs split the push half
    /// each; a player–enemy pair pushes the enemy alone, in x only toward the
    /// side it is already on, falling back to y when the arena leaves no room
    /// on that side — the player is never moved. Enemy pairs resolve before
    /// player pairs, so a stack fanned out below never has its spread
    /// cancelled by the player's push along one axis.
    ///
    /// Coincident pairs (a stack spawned on one spot) have no overlap axis:
    /// pair *k* of the frame's coincident pairs is pushed along
    /// `k * PUSHBOX_GOLDEN_ANGLE_RAD`, so the stack fans out in every
    /// direction instead of piling up along one axis against the player.
    /// Both passes apply the full overlap in one frame, so after them each
    /// enemy's total movement from its pre-pass position is clamped to
    /// [`PUSHBOX_STEP_PX`]: a body caught by several pushes at once — an
    /// enemy that just left hitstun beside the player, say — walks out of
    /// the stack instead of being teleported.
    /// Exempt pairs: one involving the player mid-dodge or mid third-light
    /// dash (phasing through), either body in hitstun (launched bodies fly on
    /// their own momentum), or a Z difference over [`MELEE_Z_GATE_PX`]
    /// (ground vs air). Pushed positions clamp to the arena afterwards; a
    /// pushbox push is not a wall bounce.
    fn step_pushbox(&mut self) {
        // The player's phase exempts whole pairs; read it once up front.
        let player_phasing = match self.entities.get(self.player_key) {
            Some(Entity::Combatant(p)) => {
                matches!(p.fighter.action, Action::Dodge { .. })
                    || (self.third_light_dash
                        && matches!(
                            &p.fighter.action,
                            Action::Attack {
                                frame_data,
                                elapsed,
                                ..
                            } if frame_data.is_active(*elapsed)
                        ))
            }
            _ => false,
        };

        let mut keys = std::mem::take(&mut self.pushbox_keys);
        keys.clear();
        // Pre-pass positions for the per-frame movement cap: where every
        // living enemy stands before either pass runs (reused buffer).
        let mut before = std::mem::take(&mut self.pushbox_before);
        before.clear();
        for (key, ent) in self.entities.iter() {
            if let Entity::Combatant(c) = ent {
                if c.is_alive() {
                    keys.push(key);
                    if c.side == Side::Enemy {
                        before.push((key, c.body.pos_xy));
                    }
                }
            }
        }

        // Arena bounds copied once (avoids borrowing self.arena mid-push).
        let (min_x, max_x, min_y, max_y) = (
            self.arena.min_x,
            self.arena.max_x,
            self.arena.min_y,
            self.arena.max_y,
        );
        let n = keys.len();
        // Direction source for coincident pairs: pair k pushes along
        // k * golden angle. The counter resets every tick.
        let mut coincident = 0u32;

        // Pass 1 — enemy vs enemy: box test, smaller-overlap axis, half each.
        for i in 0..n {
            for j in (i + 1)..n {
                let (ka, kb) = (keys[i], keys[j]);
                // Read the pair fresh: an earlier push moves a body the next
                // pair must see (one Gauss–Seidel pass per frame).
                let Some(Entity::Combatant(a)) = self.entities.get(ka) else {
                    continue;
                };
                let Some(Entity::Combatant(b)) = self.entities.get(kb) else {
                    continue;
                };
                if a.side == Side::Player || b.side == Side::Player {
                    continue; // player pairs resolve in pass 2
                }
                if !pushbox_pair_allowed(a, b, player_phasing) {
                    continue;
                }
                let delta = b.body.pos_xy - a.body.pos_xy;
                let ax = delta.x.abs();
                let ay = delta.y.abs();
                if ax >= PUSHBOX_ENEMY.x || ay >= PUSHBOX_ENEMY.y {
                    continue; // boxes disjoint
                }
                // Push along the axis of smaller overlap; exactly coincident
                // pairs have no axis, so pair k fans out along k * golden angle.
                let (push, dir) = if ax == 0.0 && ay == 0.0 {
                    let angle = coincident as f32 * PUSHBOX_GOLDEN_ANGLE_RAD;
                    coincident += 1;
                    (PUSHBOX_PUSH_PX, Vec2::new(angle.cos(), angle.sin()))
                } else if PUSHBOX_ENEMY.x - ax <= PUSHBOX_ENEMY.y - ay {
                    (
                        PUSHBOX_ENEMY.x - ax,
                        Vec2::new(if delta.x >= 0.0 { 1.0 } else { -1.0 }, 0.0),
                    )
                } else {
                    (
                        PUSHBOX_ENEMY.y - ay,
                        Vec2::new(0.0, if delta.y >= 0.0 { 1.0 } else { -1.0 }),
                    )
                };
                let half = dir * (push * 0.5);
                if let Some(Entity::Combatant(a)) = self.entities.get_mut(ka) {
                    a.body.pos_xy -= half;
                    a.body.pos_xy.x = a.body.pos_xy.x.clamp(min_x, max_x);
                    a.body.pos_xy.y = a.body.pos_xy.y.clamp(min_y, max_y);
                }
                if let Some(Entity::Combatant(b)) = self.entities.get_mut(kb) {
                    b.body.pos_xy += half;
                    b.body.pos_xy.x = b.body.pos_xy.x.clamp(min_x, max_x);
                    b.body.pos_xy.y = b.body.pos_xy.y.clamp(min_y, max_y);
                }
            }
        }

        // Pass 2 — player vs enemy, after the enemy stack resolved: a
        // neighbour push must not cancel the player's push along one axis.
        for i in 0..n {
            for j in (i + 1)..n {
                let (ka, kb) = (keys[i], keys[j]);
                let Some(Entity::Combatant(a)) = self.entities.get(ka) else {
                    continue;
                };
                let Some(Entity::Combatant(b)) = self.entities.get(kb) else {
                    continue;
                };
                // Exactly one side is the player; enemy–enemy resolved above.
                let (e_key, e_pos, delta) = match (a.side, b.side) {
                    (Side::Player, Side::Enemy) => {
                        (kb, b.body.pos_xy, b.body.pos_xy - a.body.pos_xy)
                    }
                    (Side::Enemy, Side::Player) => {
                        (ka, a.body.pos_xy, a.body.pos_xy - b.body.pos_xy)
                    }
                    _ => continue,
                };
                if !pushbox_pair_allowed(a, b, player_phasing) {
                    continue;
                }
                let ax = delta.x.abs();
                let ay = delta.y.abs();
                if ax >= PUSHBOX_PLAYER.x || ay >= PUSHBOX_PLAYER.y {
                    continue; // boxes disjoint
                }
                // x only, toward the side the enemy already sits on; if the
                // arena leaves no room on that side, the push falls through
                // to y. The player is never moved.
                let side = if delta.x >= 0.0 { 1.0 } else { -1.0 };
                let x_amt = PUSHBOX_PLAYER.x - ax;
                let mut target = e_pos + Vec2::new(side * x_amt, 0.0);
                if target.x < min_x || target.x > max_x {
                    let yside = if delta.y >= 0.0 { 1.0 } else { -1.0 };
                    let y_amt = PUSHBOX_PLAYER.y - ay;
                    target = e_pos + Vec2::new(0.0, yside * y_amt);
                }
                target.x = target.x.clamp(min_x, max_x);
                target.y = target.y.clamp(min_y, max_y);
                if let Some(Entity::Combatant(e)) = self.entities.get_mut(e_key) {
                    e.body.pos_xy = target;
                }
            }
        }

        // Per-frame movement cap: the passes resolve each pair's full overlap
        // in one frame, so an enemy caught by several pushes at once — one
        // that just left hitstun beside the player, say — could be moved a
        // whole pushbox width in a single frame. Clamp every enemy's total
        // displacement from its pre-pass position. The arena is a rectangle
        // (convex) and both ends of each displacement lie inside it, so the
        // clamp cannot push a body through a wall.
        for (key, pre_pos) in &before {
            if let Some(Entity::Combatant(e)) = self.entities.get_mut(*key) {
                let movement = e.body.pos_xy - *pre_pos;
                if movement.length() > PUSHBOX_STEP_PX {
                    e.body.pos_xy = *pre_pos + movement.clamp_length_max(PUSHBOX_STEP_PX);
                }
            }
        }
        self.pushbox_before = before;
        self.pushbox_keys = keys;
    }

    /// Drops: scatter physics → single bounce → magnetise → bank on contact.
    fn step_drops(&mut self, dt: f32) {
        let player_pos = self.player_pos();
        let player_alive = self.player().is_some_and(|p| p.is_alive());

        let mut collected = std::mem::take(&mut self.key_buffer);
        collected.clear();

        for (key, ent) in self.entities.iter_mut() {
            let Entity::Drop(d) = ent else { continue };

            // Z: gravity + one bounce on landing.
            if d.pos_z > 0.0 || d.vel_z > 0.0 {
                d.vel_z += GRAVITY_Z_PX_PER_S2 * dt;
                d.pos_z += d.vel_z * dt;
                if d.pos_z <= 0.0 {
                    d.pos_z = 0.0;
                    if d.vel_z < BOUNCE_MIN_VZ_PX_PER_S {
                        d.vel_z = -d.vel_z * RESTITUTION_LIGHT;
                        d.bounces = d.bounces.saturating_add(1);
                    } else {
                        d.vel_z = 0.0;
                    }
                }
            }

            let dist = d.pos_xy.distance(player_pos);
            if player_alive && d.bounces >= 1 && dist <= MAGNET_RADIUS_PX {
                d.magnetized = true;
            }

            if d.magnetized && player_alive {
                let dir = (player_pos - d.pos_xy).normalize_or_zero();
                d.pos_xy += dir * MAGNET_SPEED_PX_S * dt;
                d.pos_z = 0.0;
                d.vel_z = 0.0;
                if dist <= PLAYER_RADIUS_PX + DROP_RADIUS_PX {
                    collected.push(key);
                }
            } else {
                d.pos_xy += d.vel_xy * dt;
                d.vel_xy *= 0.9; // ground friction
            }
        }

        // Bank + remove collected drops (post-loop so `self` is free).
        for key in collected.drain(..) {
            let payload = match self.entities.get(key) {
                Some(Entity::Drop(d)) => d.payload.clone(),
                _ => continue,
            };
            if let DropPayload::Item(DropKind::Onigiri) = payload {
                if let Some(p) = self.player_mut() {
                    let heal = (p.max_hp as f32 * ONIGIRI_HEAL_FRACTION).round() as i32;
                    p.hp = (p.hp + heal).min(p.max_hp);
                }
            }
            // `heavy_soul_to_golden_fire_heal` (spec §6, 天照日輪戟): the
            // golden fire heals a flat [`GOLDEN_FIRE_HEAL_HP`] (ours), never
            // above max hp.
            if let DropPayload::GoldenFire = payload {
                if let Some(p) = self.player_mut() {
                    p.hp = (p.hp + GOLDEN_FIRE_HEAL_HP).min(p.max_hp);
                }
            }
            self.economy.bank(&payload);
            self.entities.remove(key);
            push_event(&mut self.events, EventKind::Pickup, player_pos);
        }
        self.key_buffer = collected;
    }

    /// Remove dead enemies (rolling their combo-scaled drops) and spent shots.
    fn reap_dead(&mut self) {
        let grade = self.combo.grade();
        let mut remove = std::mem::take(&mut self.key_buffer);
        remove.clear();
        let mut spawns = std::mem::take(&mut self.drop_spawn_buffer);
        spawns.clear();

        for (key, ent) in self.entities.iter() {
            match ent {
                Entity::Combatant(c) if c.side == Side::Enemy && !c.is_alive() => {
                    remove.push(key);
                    // step_brain never sees this death (the entity is reaped
                    // first), so release any attack token the brain still holds.
                    if c.brain.as_ref().is_some_and(|b| b.holds_token) {
                        self.tokens.release(c.is_ranged);
                    }
                    let pos = c.body.pos_xy;
                    push_event(&mut self.events, EventKind::EnemyDeath, pos);
                    if let Some(def_index) = c.def_index {
                        if let Some(def) = self.content.enemies.get(def_index) {
                            self.drop_buffer.clear();
                            Economy::roll_drops(&def.drops, grade, &mut self.drop_buffer);
                            if def.id == "boss_kitsune" {
                                self.fox_reward = true;
                                self.drop_buffer.retain(|p| {
                                    !matches!(p, DropPayload::Item(DropKind::MythicScroll(_)))
                                });
                            }
                            for payload in &self.drop_buffer {
                                spawns.push((pos, payload.clone()));
                            }
                        }
                    }
                    // `heavy_soul_to_golden_fire_heal` (spec §6, 天照日輪戟):
                    // the heavy's kill — or its execution — latched this
                    // corpse; one golden fire drops beside the normal drops.
                    // The latch dies with the entity: exactly one per enemy.
                    if c.golden_fire {
                        spawns.push((pos, DropPayload::GoldenFire));
                    }
                }
                Entity::Projectile(p) if p.life_frames == 0 => {
                    remove.push(key);
                }
                _ => {}
            }
        }

        for key in remove.drain(..) {
            self.entities.remove(key);
        }
        for (pos, payload) in spawns.drain(..) {
            // Golden fire is magnetised from the start (spec §6, 天照日輪戟):
            // it flies to the player from any distance.
            let magnetized = payload == DropPayload::GoldenFire;
            self.spawn_drop(pos, payload, magnetized);
        }
        self.key_buffer = remove;
        self.drop_spawn_buffer = spawns;
    }

    /// Drive act/wave progression with a short breather between rooms.
    fn update_waves(&mut self) {
        if self.run_over {
            return;
        }
        let living = self.living_enemies();

        if !self.wave.is_spawned() {
            if living == 0 {
                self.spawn_current_wave();
            }
            return;
        }

        if living == 0 {
            if self.wave_delay == 0 {
                self.wave_delay = WAVE_CLEAR_DELAY_FRAMES;
            }
            self.wave_delay -= 1;
            if self.wave_delay == 0 {
                self.record_wave_medal();
                if !self.offer_rift() {
                    self.finish_wave();
                }
            }
        } else {
            self.wave_delay = 0;
        }
    }

    fn finish_wave(&mut self) {
        self.swap_pending = false;
        if std::mem::take(&mut self.cursed) {
            let scroll = [
                ScrollKind::DragonVein,
                ScrollKind::DemonGod,
                ScrollKind::Sunfire,
            ][self.rng.random_range(0..3)];
            self.economy.items.push(DropKind::MythicScroll(scroll));
        }
        if self.wave.is_final_room(&self.content) {
            // Last room of the last act: the run ends, no shrine
            // (spec §5.3).
            self.victory = true;
            self.run_over = true;
        } else if self.open_shrine() {
            // The wave stays spawned; progression is deferred until
            // the shrine closes (spec §5.3).
        } else {
            match self.wave.advance(&self.content) {
                WaveOutcome::NextWave | WaveOutcome::NextAct => self.start_next_wave(),
                WaveOutcome::RunComplete => {
                    self.victory = true;
                    self.run_over = true;
                }
            }
        }
    }

    /// Draw the three shrine cards for the cleared room (spec §5.3). Opens
    /// the shrine when at least three cards are eligible; `false` (room
    /// advances normally) otherwise.
    fn open_shrine(&mut self) -> bool {
        let Some(cards) = forge::draw_cards(&mut self.rng, &self.content, &self.arsenal) else {
            return false;
        };
        self.shrine = Some(Shrine {
            cards,
            cursor: 0,
            picked: None,
            frames: 0,
        });
        self.shrine_move_prev_x = 0;
        let ppos = self.player_pos();
        push_event(&mut self.events, EventKind::ShrineOpen, ppos);
        true
    }

    /// One shrine frame (spec §5.3): the world is frozen, so input edges are
    /// read directly off [`PlayerInput`] — mashing cannot pick through the
    /// lockout because [`PrevButtons`] is updated every shrine frame.
    fn step_shrine(&mut self, input: &PlayerInput) {
        let mut shrine = match self.shrine {
            Some(s) => s,
            None => return,
        };
        shrine.frames = shrine.frames.saturating_add(1);

        // Cursor nudge: analog direction sign, edge-triggered per direction.
        let sign = forge::move_dir_sign(input.move_dir);
        let nudged = sign != 0 && sign != self.shrine_move_prev_x;
        self.shrine_move_prev_x = sign;

        // Button edges against the shared prev-buttons state; updated every
        // shrine frame (lockout included) so a button held through the
        // unlock produces no edge — the player must re-press.
        let prev = self.prev_buttons;
        let light_edge = input.light && !prev.light;
        let heavy_edge = input.heavy && !prev.heavy;
        let swap_edge = input.swap && !prev.swap;
        let interact_edge = input.interact && !prev.interact;
        self.prev_buttons = PrevButtons {
            light: input.light,
            heavy: input.heavy,
            dodge: input.dodge,
            parry: input.parry,
            interact: input.interact,
            swap: input.swap,
        };

        // Reveal lockout: the first frames swallow all input.
        if shrine.frames <= forge::SHRINE_LOCKOUT_FRAMES {
            self.shrine = Some(shrine);
            return;
        }

        if self.fox_reward {
            if light_edge || heavy_edge {
                self.economy
                    .items
                    .push(DropKind::MythicScroll(if light_edge {
                        ScrollKind::DragonVein
                    } else {
                        ScrollKind::DemonGod
                    }));
                self.fox_reward = false;
            }
            self.shrine = Some(shrine);
            return;
        }
        if input.parry && !prev.parry {
            self.cursed = true;
        }
        if nudged && shrine.picked.is_none() {
            shrine.cursor = (shrine.cursor as i32 + sign).clamp(0, 2) as usize;
        }
        if swap_edge {
            self.swap_weapon();
        }
        if heavy_edge {
            self.forge_active();
        }
        if light_edge || interact_edge {
            if shrine.picked.is_none() {
                // First press: pick the highlighted card.
                let card = shrine.cards[shrine.cursor.min(2)];
                forge::apply_card_effect(
                    &self.content,
                    &mut self.economy,
                    &mut self.arsenal,
                    self.active,
                    card,
                );
                self.refresh_weapon();
                // `picked` is the card's position — what the shrine marks —
                // not its upgrade index.
                shrine.picked = Some(shrine.cursor.min(2));
                let ppos = self.player_pos();
                push_event(&mut self.events, EventKind::CardPicked, ppos);
            } else {
                // Second press: leave — resume the wave where it paused.
                self.shrine = None;
                self.input.clear();
                match self.wave.advance(&self.content) {
                    WaveOutcome::NextWave | WaveOutcome::NextAct => self.start_next_wave(),
                    WaveOutcome::RunComplete => {
                        self.victory = true;
                        self.run_over = true;
                    }
                }
                return;
            }
        }
        self.shrine = Some(shrine);
    }

    /// One heavy-attack press at the anvil (spec §6.2–6.3): decide with the
    /// pure [`forge::next_step`], then spend. Too-poor / done steps change
    /// nothing.
    fn forge_active(&mut self) {
        let slot = self.arsenal[self.active.min(self.arsenal.len() - 1)];
        let step = forge::next_step(&self.content, &self.economy, &slot);
        if matches!(step, ForgeStep::TooPoor { .. } | ForgeStep::Done) {
            return;
        }
        forge::apply_forge_step(
            &self.content,
            &mut self.economy,
            &mut self.arsenal,
            self.active,
            &step,
        );
        self.refresh_weapon();
        let kind = match step {
            ForgeStep::Evolve { .. } => EventKind::Evolved,
            _ => EventKind::Forged,
        };
        let ppos = self.player_pos();
        push_event(&mut self.events, kind, ppos);
    }

    /// The arena is exactly the 1920×1080 viewport, so the camera stays pinned
    /// to arena centre; only decaying shake displaces the view (spec §5.2).
    fn update_camera(&mut self) {
        self.camera = self.arena.center();
        self.shake *= self.shake_decay;
    }

    /// Player death ends the run; victory is set by the wave director.
    fn check_run_state(&mut self) {
        if !self.player_dead {
            if let Some(p) = self.player() {
                if !p.is_alive() {
                    self.swap_pending = false;
                    self.player_dead = true;
                    self.run_over = true;
                }
            }
        }
    }

    /// Start or strengthen the camera shake (spec §5.2 tiers).
    ///
    /// Keeps the strongest impulse playing instead of stacking — several hits
    /// in one tick shake once. The direction comes from the frame counter,
    /// never from `self.rng`, whose stream must stay untouched for drops and
    /// spawns (spec §8.3 seed determinism).
    fn add_shake(&mut self, mag_px: f32, decay: f32) {
        if mag_px <= self.shake.length() {
            return;
        }
        let angle = self.frame as f32 * SHAKE_ANGLE_STEP_RAD;
        self.shake = Vec2::new(angle.cos(), angle.sin()) * mag_px;
        self.shake_decay = decay;
    }
}

// ---------------------------------------------------------------------------
// Snapshot (render boundary — the one place allocation is expected)
// ---------------------------------------------------------------------------

impl Sim {
    /// Build a renderer-agnostic view of the current frame (spec §2.6, §4.1).
    #[must_use]
    pub fn snapshot(&self) -> RenderSnapshot {
        let cam = self.camera + self.shake;
        let mut combatants = Vec::new();
        let mut drops = Vec::new();
        let mut projectiles = Vec::new();
        let mut zones = Vec::new();
        let mut max_hitstop = 0u8;

        for (key, ent) in self.entities.iter() {
            let id = slotmap::Key::data(&key).as_ffi();
            match ent {
                Entity::Combatant(c) => {
                    let hitstop = c.hitstop.frames_remaining();
                    combatants.push(CombatantSnapshot {
                        id,
                        screen_pos: RenderSnapshot::project(c.body.pos_xy, c.body.pos_z, cam),
                        world_pos: c.body.pos_xy,
                        z: c.body.pos_z,
                        facing: c.facing,
                        hp: c.hp,
                        max_hp: c.max_hp,
                        action: action_label(c),
                        telegraphing: c.telegraphing,
                        telegraph_progress: if c.telegraphing {
                            c.brain
                                .as_ref()
                                .map_or(0.0, |b| {
                                    b.timer as f32 / f32::from(c.telegraph_frames.max(1))
                                })
                                .min(1.0)
                        } else {
                            0.0
                        },
                        // 火繩槍足輕 (spec §7, `aimed_shot`): the gunner's aim
                        // while he winds up; `None` for every other fighter.
                        aim: c.aim,
                        swing: self.swing_snapshot(c),
                        is_player: c.side == Side::Player,
                        // Ranged fighters show muzzle flashes / tracers
                        // instead of melee slashes: the enemy kind carries
                        // it, the player carries the equipped gun flag.
                        ranged: if c.side == Side::Player {
                            self.player_gun
                        } else {
                            c.is_ranged
                        },
                        hitstop,
                        def_index: c.def_index,
                        burning: c.burn_frames > 0,
                        shocked: c.shock_frames > 0,
                        // 骸骨武士 (spec §7, `block_first`): the raised guard.
                        guarding: c.is_guarding(),
                    });
                    max_hitstop = max_hitstop.max(hitstop);
                }
                Entity::Drop(d) => {
                    drops.push(DropSnapshot {
                        id,
                        screen_pos: RenderSnapshot::project(d.pos_xy, d.pos_z, cam),
                        world_pos: d.pos_xy,
                        z: d.pos_z,
                        kind: drop_label_of(&d.payload),
                        magnetized: d.magnetized,
                    });
                }
                Entity::Projectile(p) => {
                    projectiles.push(ProjectileSnapshot {
                        id,
                        screen_pos: RenderSnapshot::project(p.pos_xy, p.pos_z, cam),
                        world_pos: p.pos_xy,
                        z: p.pos_z,
                        vel: p.vel_xy,
                        from_player: p.side == Side::Player,
                        kind: p.kind,
                    });
                }
                Entity::Zone(z) => {
                    zones.push(ZoneSnapshot {
                        id,
                        screen_pos: RenderSnapshot::project(z.pos_xy, 0.0, cam),
                        world_pos: z.pos_xy,
                        radius_px: z.radius_px,
                        kind: match z.kind {
                            ZoneKind::Fire => ZoneLabel::Fire,
                            ZoneKind::Tornado => ZoneLabel::Tornado,
                            ZoneKind::Iai => ZoneLabel::Iai,
                            ZoneKind::VoidHole => ZoneLabel::VoidHole,
                            ZoneKind::IceField => ZoneLabel::IceField,
                            ZoneKind::Icicle => ZoneLabel::Icicle,
                            ZoneKind::Shockwave => ZoneLabel::Shockwave,
                        },
                        active: z.active,
                        side: z.owner,
                        // Remaining frames (base fix): the warm-up countdown
                        // and, once active, the life countdown.
                        delay_frames: z.delay_frames.saturating_sub(z.age),
                        life_frames: if z.active {
                            z.life_frames.saturating_sub(z.active_age)
                        } else {
                            z.life_frames
                        },
                    });
                }
            }
        }

        // `six_talismans_block_barrage` (spec §6): the visible ring — a
        // ready talisman while the halberd is active, `None` while it rests
        // or another weapon is equipped. Fixed array on the stack: no
        // allocation (spec §8.1).
        let talismans = if self.weapon_traits.six_talismans_block_barrage {
            let ring = combat::talisman_ring(self.frame, self.player_pos());
            std::array::from_fn(|i| {
                (self.talismans[i] == 0).then_some(TalismanSnapshot {
                    screen_pos: RenderSnapshot::project(ring[i], 0.0, cam),
                    world_pos: ring[i],
                })
            })
        } else {
            [None; 6]
        };

        let (hp, max_hp) = self
            .player()
            .map_or((0, PLAYER_MAX_HP), |p| (p.hp, p.max_hp));

        RenderSnapshot {
            map: (self.frame == 0 && !self.run_over).then_some(self.map),
            frame: self.frame,
            combatants,
            drops,
            projectiles,
            zones,
            talismans,
            props: self.prop_snapshots(),
            rift: self.rift_snapshot(),
            events: self.events.clone(),
            hud: HudSnapshot {
                review: self.wave_review(),
                rift_left: self.rift_left(),
                rift_choice: self.rift_choice(),
                shards: self.shards,
                medal: self.medal,
                run_medals: self.run_medals,
                act_medal: self.act_medal,
                precision_frames: self.precision_frames,
                swap_pending: self.swap_pending,
                hp,
                max_hp,
                special_gauge: self.special_gauge,
                combo_grade: self.combo.grade(),
                combo_hits: self.combo.hits(),
                soulfire: self.economy.soulfire,
                koban: self.economy.koban,
                act: self.wave.act_index,
                wave: self.wave.wave_index,
                enemies_alive: self.living_enemies(),
                weapons: [
                    WeaponSnapshot {
                        weapon: self.arsenal[0].weapon,
                        level: self.arsenal[0].level,
                    },
                    WeaponSnapshot {
                        weapon: self.arsenal[1].weapon,
                        level: self.arsenal[1].level,
                    },
                ],
                active: self.active,
            },
            camera: CameraSnapshot {
                pos: self.camera,
                shake: self.shake,
                zoom: if self.slowmo_frames > 0 { 1.04 } else { 1.0 },
            },
            slowmo: self.slowmo_frames > 0,
            hitstop_frames: max_hitstop,
            run_over: self.run_over,
            victory: self.victory,
            cursed: self.cursed,
            fox_reward: self.fox_reward,
            crest_level: self.crest_level,
            asura: self.asura,
            asura_unlocked: self.asura_unlocked,
            shrine: self.shrine.map(|s| {
                let (seals, scrolls, tickets) = forge::held_material_counts(&self.economy);
                let slot = self.arsenal[self.active.min(self.arsenal.len() - 1)];
                ShrineSnapshot {
                    cards: s.cards,
                    cursor: s.cursor,
                    picked: s.picked,
                    forge: forge::next_step(&self.content, &self.economy, &slot),
                    affixes: slot.affixes,
                    seals,
                    scrolls,
                    tickets,
                }
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// Free helpers (pure, panic-free)
// ---------------------------------------------------------------------------

/// Record one simulation event (spec §2.6). Every kind except
/// [`EventKind::Chain`] has `to == pos`; Chain is the only kind whose target
/// point differs from its position.
pub(crate) fn push_event(events: &mut Vec<SimEvent>, kind: EventKind, pos: Vec2) {
    events.push(SimEvent { kind, to: pos, pos });
}

/// Record one simulation event with a distinct target point: chain lightning
/// (spec §6.2) jumps `pos` → `to`, so the event carries both ends of the bolt.
pub(crate) fn push_event_between(events: &mut Vec<SimEvent>, kind: EventKind, pos: Vec2, to: Vec2) {
    events.push(SimEvent { kind, to, pos });
}

/// The three soft-pushbox exemptions (spec §4.2): a pair involving the
/// player while they phase (dodge / third-light dash), either body in
/// hitstun (launched bodies fly on their own momentum), or a Z difference
/// over [`MELEE_Z_GATE_PX`] (ground vs air share no body space).
fn pushbox_pair_allowed(a: &Combatant, b: &Combatant, player_phasing: bool) -> bool {
    if (a.side == Side::Player || b.side == Side::Player) && player_phasing {
        return false;
    }
    if matches!(a.fighter.action, Action::Hitstun { .. })
        || matches!(b.fighter.action, Action::Hitstun { .. })
    {
        return false;
    }
    (a.body.pos_z - b.body.pos_z).abs() <= MELEE_Z_GATE_PX
}

/// Integrate one 2.5D body: X-Y kinematics → Z + 壁咚 → hard arena clamp.
///
/// Returns `true` if a wall bounce triggered. The final clamp guarantees the
/// §9 "no wall escape" invariant even when the bounce rule does not fire.
fn integrate_body(body: &mut Body25D, arena: &Arena, dt: f32) -> bool {
    body.pos_xy += body.vel_xy * dt;
    let bounced = body.step_vertical_and_walls(dt, arena.min_x, arena.max_x);
    body.pos_xy.x = body.pos_xy.x.clamp(arena.min_x, arena.max_x);
    body.pos_xy.y = body.pos_xy.y.clamp(arena.min_y, arena.max_y);
    bounced
}

/// Map a `jh_core` body weight to the `jh_physics` restitution class.
fn weight_class(w: BodyWeight) -> WeightClass {
    match w {
        BodyWeight::Light => WeightClass::Light,
        BodyWeight::Medium => WeightClass::Medium,
        BodyWeight::Heavy => WeightClass::Heavy,
    }
}

/// Per-weight X-Y damping used to decay knockback during hitstun (spec §4.1).
fn enemy_damping(w: BodyWeight) -> f32 {
    match w {
        BodyWeight::Light => LINEAR_DAMPING_FLOATER,
        BodyWeight::Medium => LINEAR_DAMPING_PLAYER,
        BodyWeight::Heavy => LINEAR_DAMPING_HEAVY,
    }
}

/// True when a weapon fires piercing projectiles: its traits carry the
/// matchlock marker (spec §6.1). Checked once at equip / run start, never
/// per frame.
fn weapon_is_gun(w: &WeaponDef) -> bool {
    w.traits
        .iter()
        .any(|t| t == "piercing_projectile_no_tunneling")
}

/// Parse the equipped weapon's trait strings into [`WeaponTraits`]: one bool
/// per known trait, unknown strings ignored. Called once at equip / run
/// start, never per frame.
fn parse_weapon_traits(w: Option<&WeaponDef>) -> WeaponTraits {
    let mut traits = WeaponTraits::default();
    let Some(w) = w else {
        return traits;
    };
    for t in &w.traits {
        match t.as_str() {
            "balanced" => traits.balanced = true,
            "parry_window_plus_2f" => traits.parry_window_plus_2f = true,
            "third_light_pierces" => traits.third_light_pierces = true,
            "ultra_wide_arc" => traits.ultra_wide_arc = true,
            "high_poise_damage" => traits.high_poise_damage = true,
            "heavy_forces_wall_bounce" => traits.heavy_forces_wall_bounce = true,
            "breaks_super_armor" => traits.breaks_super_armor = true,
            "tip_30pct_crit_plus_35" => traits.tip_30pct_crit_plus_35 = true,
            "heavy_launches" => traits.heavy_launches = true,
            "chain_hammer_pulls" => traits.chain_hammer_pulls = true,
            "drags_airborne_enemies" => traits.drags_airborne_enemies = true,
            "piercing_projectile_no_tunneling" => {
                traits.piercing_projectile_no_tunneling = true;
            }
            "real_recoil" => traits.real_recoil = true,
            "parry_instant_reload" => traits.parry_instant_reload = true,
            "chain_lightning_3_targets" => traits.chain_lightning_3_targets = true,
            "paralysis_18f" => traits.paralysis_18f = true,
            "heat_wave_wall_slam" => traits.heat_wave_wall_slam = true,
            "ignites_boards_3s" => traits.ignites_boards_3s = true,
            "detonate_burn" => traits.detonate_burn = true,
            "dual_wield" => traits.dual_wield = true,
            "micro_tornado_pull_140px" => traits.micro_tornado_pull_140px = true,
            "third_hit_golden_dragon_pierce" => {
                traits.third_hit_golden_dragon_pierce = true;
            }
            "ultimate_yellow_dragon_5hit_iai" => {
                traits.ultimate_yellow_dragon_5hit_iai = true;
            }
            "ground_slam_z_launch" => traits.ground_slam_z_launch = true,
            "void_gravity_black_hole" => traits.void_gravity_black_hole = true,
            "electrocute_1.6s" => traits.electrocute_1_6s = true,
            "six_talismans_block_barrage" => traits.six_talismans_block_barrage = true,
            "heavy_soul_to_golden_fire_heal" => traits.heavy_soul_to_golden_fire_heal = true,
            _ => {} // unknown trait strings are ignored
        }
    }
    traits
}

/// Build the player's light-attack [`FrameData`] from a weapon definition.
fn weapon_frame_data(w: &WeaponDef) -> FrameData {
    FrameData::from_profile(
        &w.light,
        Vec2::new(w.light.range_px, w.light.range_px * 0.6),
    )
}

/// Build the player's heavy-attack [`FrameData`] from a weapon definition.
fn weapon_frame_data_heavy(w: &WeaponDef) -> FrameData {
    FrameData::from_profile(
        &w.heavy,
        Vec2::new(w.heavy.range_px, w.heavy.range_px * 0.6),
    )
}

/// Fallback frame-data pair when no weapon is available (defensive; content
/// validation guarantees a weapon in practice).
fn default_frame_data_pair() -> (FrameData, FrameData) {
    let fd = FrameData {
        startup_frames: 5,
        active_frames: 3,
        recovery_frames: 8,
        cancel_window_start: 5,
        hitstop_frames: HITSTOP_LIGHT_FRAMES,
        damage: 12,
        knockback_xy: 260.0,
        launch_z: 0.0,
        poise_damage: 0.0,
        hitbox_extent: Vec2::new(60.0, 36.0),
    };
    (fd, fd)
}

/// The generic enemy melee swing. The AI telegraph *is* the wind-up (zero
/// startup) and the swing is short; `step_enemies` overrides `damage` with
/// the unit's own `EnemyBehavior.attack_damage`.
fn enemy_melee_frame_data() -> FrameData {
    FrameData {
        startup_frames: ENEMY_MELEE_STARTUP,
        active_frames: ENEMY_MELEE_ACTIVE,
        recovery_frames: ENEMY_MELEE_RECOVERY,
        cancel_window_start: ENEMY_MELEE_STARTUP,
        hitstop_frames: HITSTOP_LIGHT_FRAMES,
        damage: ENEMY_MELEE_DAMAGE,
        knockback_xy: ENEMY_MELEE_KNOCKBACK,
        launch_z: 0.0,
        poise_damage: 0.0,
        hitbox_extent: Vec2::new(ENEMY_MELEE_RANGE_PX, ENEMY_MELEE_RANGE_PX * 0.6),
    }
}

/// Construct the singleton player combatant.
fn make_player(pos: Vec2) -> Combatant {
    let body = Body25D::with_weight(pos, 1.0, WeightClass::Medium);
    Combatant {
        side: Side::Player,
        wave_damage: 0,
        body,
        fighter: FighterState::new(),
        hitstop: Hitstop::new(),
        facing: Vec2::X,
        hp: PLAYER_MAX_HP,
        max_hp: PLAYER_MAX_HP,
        poise: 100.0,
        max_poise: 100.0,
        radius: PLAYER_RADIUS_PX,
        move_speed: PLAYER_MOVE_SPEED_PX_S,
        damping: LINEAR_DAMPING_PLAYER,
        def_index: None,
        brain: None,
        attack_range_px: 0.0,
        telegraph_frames: 0,
        is_ranged: false,
        special: None,
        attack_damage: 0,
        last_hit_damage: 0,
        wall_ignite: false,
        golden_fire: false,
        telegraphing: false,
        aim: None,
        teleport_ready: true,
        burn_frames: 0,
        burn_cd: 0,
        shock_frames: 0,
        armored: false,
        hover_z: 0.0,
        dive_travel_px: 0.0,
        guard_frames: 0,
        roll_bounces: 0,
        roll_tail_frames: 0,
        roll_travel_px: 0.0,
        tumble_frames: 0,
        icicles_pending: 0,
        icicle_timer: 0,
        slashes_left: 0,
    }
}

/// Coarse action label for the renderer.
fn action_label(c: &Combatant) -> ActionLabel {
    match &c.fighter.action {
        Action::Idle => {
            if c.telegraphing {
                ActionLabel::Telegraph
            } else {
                ActionLabel::Idle
            }
        }
        Action::Attack { .. } => ActionLabel::Attack,
        Action::Dodge { .. } => ActionLabel::Dodge,
        Action::Parry { .. } => ActionLabel::Parry,
        Action::Hitstun { .. } => ActionLabel::Hitstun,
        Action::Dead => ActionLabel::Dead,
    }
}

/// Map a drop payload to its sprite label.
fn drop_label_of(payload: &DropPayload) -> DropLabel {
    match payload {
        DropPayload::Koban(_) => DropLabel::Koban,
        DropPayload::Soulfire(_) => DropLabel::Soulfire,
        DropPayload::GoldenFire => DropLabel::GoldenFire,
        DropPayload::Item(kind) => RenderSnapshot::drop_label(kind),
    }
}
