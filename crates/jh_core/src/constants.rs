//! Fixed gameplay/physics constants (spec §4, §5, §8.3).
//!
//! Units are encoded in the name suffix per spec §8.1
//! (e.g. `*_PX`, `*_PX_PER_S2`, `*_SEC`, `*_FRAMES`).

/// Fixed simulation timestep. Logic runs at a locked 60 Hz (spec §1).
pub const FIXED_DT_SEC: f32 = 1.0 / 60.0;
/// Milliseconds per logic frame (60 FPS -> 16.67 ms).
pub const FRAME_MS: f32 = 1000.0 / 60.0;

// ---------------------------------------------------------------------------
// Z-axis vertical kinematics (spec §4.1)
// ---------------------------------------------------------------------------
/// Downward acceleration applied to `pos_z` while airborne.
pub const GRAVITY_Z_PX_PER_S2: f32 = -2200.0;
/// Vertical speed below which a landing does not bounce (spec §4.1).
pub const BOUNCE_MIN_VZ_PX_PER_S: f32 = -260.0;
/// Screen projection factor: `screen_y = world_y - pos_z * Z_PROJECTION - cam_y`.
pub const Z_PROJECTION: f32 = 0.85;
/// Restitution on bounce, by body weight class (spec §4.1).
pub const RESTITUTION_LIGHT: f32 = 0.42;
pub const RESTITUTION_MEDIUM: f32 = 0.28;
pub const RESTITUTION_HEAVY: f32 = 0.10;

// ---------------------------------------------------------------------------
// X-Y ground plane (rapier2d) (spec §4.1)
// ---------------------------------------------------------------------------
/// Linear damping for the player character.
pub const LINEAR_DAMPING_PLAYER: f32 = 8.5;
/// Linear damping for heavy monsters.
pub const LINEAR_DAMPING_HEAVY: f32 = 11.0;
/// Linear damping for floating lanterns / light flyers.
pub const LINEAR_DAMPING_FLOATER: f32 = 3.0;
/// Y-axis (depth) movement is scaled by this oblique-view factor (spec §4.1).
pub const DEPTH_Y_SCALE: f32 = 0.62;

/// Logical render resolution (spec §2.6). All art is authored against this.
pub const VIEW_WIDTH_PX: f32 = 1920.0;
pub const VIEW_HEIGHT_PX: f32 = 1080.0;

// ---------------------------------------------------------------------------
// Wall bounce / 壁咚 (spec §4.3)
// ---------------------------------------------------------------------------
/// Minimum horizontal speed to register a wall bounce while in hitstun.
pub const WALL_BOUNCE_MIN_VX_PX_PER_S: f32 = 480.0;
/// Horizontal velocity retained after a wall bounce (reflected * this).
pub const WALL_BOUNCE_RESTITUTION: f32 = 0.52;
/// Upward kick applied to `vel_z` on a wall bounce.
pub const WALL_BOUNCE_LAUNCH_Z_PX_PER_S: f32 = 520.0;
/// Extra damage multiplier added on a wall bounce (+18%).
pub const WALL_BOUNCE_DAMAGE_BONUS: f32 = 0.18;
/// Hitstop frames triggered by a wall bounce.
pub const WALL_BOUNCE_HITSTOP_FRAMES: u8 = 6;
/// Each consecutive air-juggle hit adds this much gravity (anti-infinite, §4.3).
pub const AIR_JUGGLE_GRAVITY_STEP: f32 = 0.12;

// ---------------------------------------------------------------------------
// Fighting-game frame windows (spec §5.1)
// ---------------------------------------------------------------------------
/// Input buffer length in frames (~133 ms at 60 FPS).
pub const INPUT_BUFFER_FRAMES: u16 = 8;
/// Parry window in frames total (spec §5.1).
pub const PARRY_WINDOW_FRAMES: u16 = 10;
/// Leading frames of the parry window that count as a perfect parry.
pub const PARRY_PERFECT_FRAMES: u16 = 7;
/// Damage reduction applied during the non-perfect tail of the parry window.
pub const PARRY_TAIL_DAMAGE_REDUCTION: f32 = 0.70;
/// Fully-invulnerable dodge frames (spec §5.1).
pub const DODGE_IFRAME_FRAMES: u16 = 12;

// ---------------------------------------------------------------------------
// Siege quota (spec §5.1)
// ---------------------------------------------------------------------------
/// Max melee enemies allowed to hold an attack token simultaneously.
pub const ATTACK_TOKEN_MELEE_MAX: usize = 2;
/// Max ranged enemies allowed to hold an attack token simultaneously.
pub const ATTACK_TOKEN_RANGED_MAX: usize = 1;

// ---------------------------------------------------------------------------
// Pickup magnet (spec §5.3)
// ---------------------------------------------------------------------------
/// Radius within which dropped resources magnetically fly to the player.
pub const MAGNET_RADIUS_PX: f32 = 260.0;

// ---------------------------------------------------------------------------
// Hitstop by attack intensity (spec §5.2)
// ---------------------------------------------------------------------------
pub const HITSTOP_LIGHT_FRAMES: u8 = 3;
pub const HITSTOP_HEAVY_FRAMES: u8 = 6;
pub const HITSTOP_CRIT_FRAMES: u8 = 9;
pub const HITSTOP_ULTIMATE_MIN_FRAMES: u8 = 11;
pub const HITSTOP_ULTIMATE_MAX_FRAMES: u8 = 12;

// ---------------------------------------------------------------------------
// Perfect-parry rewards (spec §5.3)
// ---------------------------------------------------------------------------
/// Special gauge restored on a perfect parry (+25%).
pub const PARRY_SPECIAL_GAIN: f32 = 0.25;
/// Slow-motion time scale during the parry break window (0.45x).
pub const PARRY_SLOWMO_SCALE: f32 = 0.45;
/// Duration of the parry break slow-motion, in seconds.
pub const PARRY_SLOWMO_DURATION_SEC: f32 = 2.0;
/// HP healed by the crimson soul orb dropped on a perfect parry (+6%).
pub const PARRY_HEAL_FRACTION: f32 = 0.06;

// ---------------------------------------------------------------------------
// Performance budget (spec §9 acceptance)
// ---------------------------------------------------------------------------
/// Max monsters in the stress scenario.
pub const STRESS_MONSTER_COUNT: usize = 30;
/// Max dropped items in the stress scenario.
pub const STRESS_DROP_COUNT: usize = 60;
/// Target average frames-per-second.
pub const TARGET_FPS: f32 = 60.0;
