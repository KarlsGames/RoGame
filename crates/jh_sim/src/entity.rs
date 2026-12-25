//! Simulation entity model (spec §3: one `SlotMap<EntityKey, Entity>` holds
//! player, enemies, projectiles, and pickups with O(1) generational keys).
//!
//! Entities are plain data; all behaviour lives in [`crate`] (the fixed-step
//! loop) and the pure crates it drives (`jh_combat`, `jh_physics`, `jh_ai`).

use glam::Vec2;

use jh_ai::Brain;
use jh_combat::{FighterState, Hitstop};
use jh_core::model::DropKind;
use jh_physics::Body25D;

use crate::specials::EnemySpecial;

/// Which side a combatant fights for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    /// The player (one per run).
    Player,
    /// A yokai / enemy.
    Enemy,
}

impl Side {
    /// The opposing side.
    #[must_use]
    pub const fn opposite(self) -> Side {
        match self {
            Side::Player => Side::Enemy,
            Side::Enemy => Side::Player,
        }
    }
}

/// A player or enemy fighter: 2.5D body + combat state machine + hitstop.
///
/// Player and enemy share this shape; the enemy-only fields (`def_index`,
/// `brain`, siege hints) are `None`/defaults for the player, whose weapon frame
/// data lives on the [`crate::Sim`] (there is exactly one player).
#[derive(Debug, Clone)]
pub struct Combatant {
    pub(crate) wave_damage: u32,
    /// Friendly foil.
    pub side: Side,
    /// 2.5D kinematic body (X-Y ground + Z height + wall-bounce rule).
    pub body: Body25D,
    /// Fighting-game action state machine (idle / attack / dodge / parry / ...).
    pub fighter: FighterState,
    /// Hitstop freeze countdown (spec §5.2).
    pub hitstop: Hitstop,
    /// Normalized facing direction in the X-Y plane.
    pub facing: Vec2,
    /// Current hit points.
    pub hp: i32,
    /// Maximum hit points.
    pub max_hp: i32,
    /// Current poise (韌性); depletes before a guard break / stagger.
    pub poise: f32,
    /// Maximum poise.
    pub max_poise: f32,
    /// Hurtbox radius (px) in the X-Y plane.
    pub radius: f32,
    /// Ground move speed (px/s).
    pub move_speed: f32,
    /// X-Y linear damping (spec §4.1); decays knockback during hitstun.
    pub damping: f32,
    /// Index into `GameContent::enemies` (enemy only).
    pub def_index: Option<usize>,
    /// AI brain (enemy only).
    pub brain: Option<Brain>,
    /// Preferred engagement range (px), from `EnemyBehavior`.
    pub attack_range_px: f32,
    /// Telegraph length (frames), from `EnemyBehavior`.
    pub telegraph_frames: u16,
    /// Ranged units draw the ranged attack-token quota.
    pub is_ranged: bool,
    /// Special-mechanic tag parsed from `EnemyBehavior.special` (spec §7),
    /// set once at spawn; `None` for the player and for enemies without a
    /// tag. Nothing consumes a variant yet.
    pub special: Option<EnemySpecial>,
    /// Base damage of this unit's attack.
    pub attack_damage: i32,
    /// Damage of the most recent hit that connected (for the 壁咚 wall-crash
    /// bonus, spec §4.3: `+18%` of this value on a wall bounce).
    pub last_hit_damage: i32,
    /// Wall-ignition latch (`ignites_boards_3s`, spec §6.2, fire fan): set
    /// when a hit from the weapon connected, so the next wall bounce of this
    /// unit leaves a burning board (Fire zone) at the wall. The bounce
    /// consumes the latch — one Fire zone per latched hit.
    pub wall_ignite: bool,
    /// Golden-fire latch (`heavy_soul_to_golden_fire_heal`, spec §6, 天照日輪戟):
    /// set when the weapon's heavy — a kill by its own damage, or the
    /// execution of a non-boss left at or below 15% of max hp — slays this
    /// unit, so its reap drops one extra [`DropPayload::GoldenFire`] beside
    /// the normal drops. The reap consumes the latch with the corpse: exactly
    /// one golden fire per enemy.
    pub golden_fire: bool,
    /// Render flag: currently winding up (telegraph tell visible).
    pub telegraphing: bool,
    /// 火繩槍足輕 aimed shot (spec §7, `aimed_shot`): the gunner's aim
    /// direction — `Some` (unit vector) from the first telegraph frame,
    /// tracking the player until
    /// [`crate::specials::AIMED_SHOT_AIM_LOCK_FRAMES`] before the telegraph
    /// ends, then locked; the ball flies along it, not at the player's
    /// position at the shot. `None` after the shot, on hitstun, on death,
    /// and for every other fighter.
    pub aim: Option<Vec2>,
    /// 影眾忍者 teleport latch (spec §7, `teleport_backstab`): true when
    /// the next wind-up may teleport — on its first telegraph frame the
    /// ninja vanishes to 90 px behind the player (ours) and faces them.
    /// The latch flips with every wind-up, so only every other attack
    /// teleports (the first does; ours). Only the ninja reads it; every
    /// other combatant ignores it.
    pub teleport_ready: bool,
    /// 燃焼 burn status: remaining damage-over-time frames (spec §6 "ignites").
    /// `0` = not burning. Ticks [`crate::BURN_DAMAGE`] every
    /// [`crate::BURN_TICK_FRAMES`] while > 0.
    pub burn_frames: u16,
    /// Burn status: frames until the next burn tick (reloads to
    /// [`crate::BURN_TICK_FRAMES`] each time it fires).
    pub burn_cd: u16,
    /// 麻痺 shock status: remaining frames the unit cannot act (spec §6
    /// "paralysis"). While > 0 the unit cannot start attack/dodge/parry and an
    /// in-progress swing is cancelled into hitstun.
    pub shock_frames: u16,
    /// Super-armour flag: an armoured target takes half melee damage and is
    /// immune to melee hitstun (spec §6 霸体); `breaks_super_armor` ignores it.
    pub armored: bool,
    /// Resting hover height (px) of a floater (spec §7): the Z the body holds
    /// while alive and out of hitstun; `0.0` = walks the ground. Set once from
    /// `EnemyBehavior.hover_z_px` at spawn; `0.0` for the player. Outside
    /// hitstun the enemy step climbs `pos_z` toward this height at
    /// [`crate::HOVER_CLIMB_SPEED_PX_S`] instead of letting gravity pull it
    /// down; in hitstun gravity works as today, so launches, juggles and
    /// landings still work.
    pub hover_z: f32,
    /// 鴉天狗 dive latch (spec §7, `dive_kick`): the X-Y distance to the
    /// player recorded when the dive begins — the hover Z falls evenly from
    /// `hover_z` to 0 across exactly this much travel, so the tengu lands at
    /// the player's position. `0.0` = no dive recorded; every other
    /// combatant ignores it.
    pub dive_travel_px: f32,
    /// 骸骨武士 guard-down timer (spec §7, `block_first`): frames until the
    /// raised guard comes back up — set to
    /// [`crate::specials::BLOCK_GUARD_DOWN_FRAMES`] when a light hit is
    /// blocked or the guard is broken, counted down in `step_enemies`.
    /// `0` = the guard is up, per [`Combatant::is_guarding`].
    pub guard_frames: u16,
    /// 輪入道 rolling charge (spec §7, `rolling_charge_wall_bounce_x2`):
    /// wall bounces used by the charge in progress — `0` before the first
    /// wall, `1` after the first bounce, `2` after the second. Reset at the
    /// start of every charge and by hitstun; every other combatant ignores
    /// it.
    pub roll_bounces: u8,
    /// 輪入道 rolling charge (spec §7, `rolling_charge_wall_bounce_x2`):
    /// frames the charge has rolled since its second bounce — the charge
    /// ends at [`crate::specials::ROLLING_CHARGE_TAIL_FRAMES`]. Reset at
    /// the start of every charge and by hitstun; every other combatant
    /// ignores it.
    pub roll_tail_frames: u16,
    /// 輪入道 rolling charge (spec §7, `rolling_charge_wall_bounce_x2`):
    /// travel the charge has rolled since it began — every
    /// [`crate::specials::ROLLING_FIRE_SPACING_PX`] of it drops a Fire
    /// zone at the wheel's position (ours). Reset at the start of every
    /// charge and by hitstun; every other combatant ignores it.
    pub roll_travel_px: f32,
    /// 輪入道 parry tumble (spec §7, `rolling_charge_wall_bounce_x2`):
    /// frames left of the tumble a successful parry of the rolling charge
    /// started — the wheel tumbles away from the player at
    /// [`crate::specials::ROLLING_PARRY_TUMBLE_SPEED_PX_S`] (ours) for
    /// [`crate::specials::ROLLING_PARRY_TUMBLE_FRAMES`] frames, striking
    /// other enemies with its body on contact. Counted down in
    /// `step_enemies`; every other combatant ignores it.
    pub tumble_frames: u16,
    /// 雪女 icicle rain (spec §7, `ice_zone_and_spikes`): icicles the snow
    /// woman still has to drop after her cast — set to
    /// [`crate::specials::ICICLE_COUNT`] minus 1 when the cast fires (the
    /// first icicle falls with it), counted down in `step_enemies` every
    /// [`crate::specials::ICICLE_DROP_SPACING_FRAMES`] (ours) frames. A
    /// stagger stops the rest; death reaps the entity outright. Every
    /// other combatant ignores it.
    pub icicles_pending: u8,
    /// 雪女 icicle rain (spec §7, `ice_zone_and_spikes`): frames until the
    /// next icicle drop — reloaded to
    /// [`crate::specials::ICICLE_DROP_SPACING_FRAMES`] (ours) on the cast
    /// and on every drop, counted down in `step_enemies`. Every other
    /// combatant ignores it.
    pub icicle_timer: u8,
    pub slashes_left: u8,
}

impl Combatant {
    pub(crate) fn guard_break_frames(&self) -> u16 {
        if self.special == Some(EnemySpecial::Shockwave) {
            180
        } else {
            crate::GUARD_BREAK_FRAMES
        }
    }

    pub(crate) fn burn_damage(&self, damage: i32) -> i32 {
        if self.special == Some(EnemySpecial::IceZoneAndSpikes) {
            (damage * 7 + 2) / 5
        } else {
            damage
        }
    }

    /// True when this fighter is alive (not dead, hp > 0).
    #[must_use]
    pub fn is_alive(&self) -> bool {
        !self.fighter.is_dead() && self.hp > 0
    }

    /// True when airborne above `height_px` (spec §9 dodge-low-slash gate).
    #[must_use]
    pub fn is_airborne_above(&self, height_px: f32) -> bool {
        self.body.is_airborne_above(height_px)
    }

    /// Apply damage; clamps hp at zero and flags death at zero.
    pub fn hurt(&mut self, damage: i32) {
        // Record actual HP lost before a same-tick heal or an overkill.
        self.wave_damage += damage.clamp(0, self.hp.max(0)) as u32;
        self.hp = (self.hp - damage.max(0)).max(0);
        if self.hp == 0 {
            self.fighter.kill();
        }
    }

    /// Set the burn status for `frames` (spec §6). Statuses persist through
    /// dodge i-frames; the burn cadence reloads only on a fresh ignite.
    pub fn ignite(&mut self, frames: u16) {
        if self.burn_frames == 0 {
            self.burn_cd = crate::BURN_TICK_FRAMES;
        }
        self.burn_frames = self.burn_frames.max(frames);
    }

    /// Set the shock status for `frames` (spec §6): a shocked combatant
    /// cannot act — its brain is not stepped and an in-progress attack is
    /// cancelled into hitstun. Statuses persist through dodge i-frames.
    pub fn shock(&mut self, frames: u16) {
        self.shock_frames = self.shock_frames.max(frames);
    }

    /// True while the `block_first` guard (spec §7, 骸骨武士) is raised: the
    /// tag is set, the down timer has run out, and the unit is neither in
    /// hitstun nor shocked — a staggered or shocked skeleton cannot block.
    #[must_use]
    pub fn is_guarding(&self) -> bool {
        self.special == Some(EnemySpecial::BlockFirst)
            && self.guard_frames == 0
            && !self.fighter.in_hitstun()
            && self.shock_frames == 0
    }
}

/// What a dropped resource is.
#[derive(Debug, Clone, PartialEq)]
pub enum DropPayload {
    /// 小判 koban coin currency.
    Koban(u16),
    /// 魂火 soul-fire currency.
    Soulfire(u16),
    /// A special item (onigiri, seal, scroll, soul orb, anvil ticket).
    Item(DropKind),
    /// 金色魂火 golden fire — the 天照日輪戟 heavy-kill heal pickup (spec §6):
    /// magnetised from spawn, it flies to the player from any distance and
    /// heals a flat [`crate::GOLDEN_FIRE_HEAL_HP`] (ours), never above max hp.
    GoldenFire,
}

/// A dropped resource: bounces once on landing, then magnetises to the player
/// within [`jh_core::constants::MAGNET_RADIUS_PX`] (spec §5.3).
#[derive(Debug, Clone)]
pub struct Drop {
    /// What this drop is.
    pub payload: DropPayload,
    /// X-Y ground position (px).
    pub pos_xy: Vec2,
    /// X-Y velocity (px/s).
    pub vel_xy: Vec2,
    /// Height above ground (px).
    pub pos_z: f32,
    /// Vertical velocity (px/s).
    pub vel_z: f32,
    /// True once magnetised (flying toward the player).
    pub magnetized: bool,
    /// Bounces elapsed since landing (magnet engages after the first bounce).
    pub bounces: u8,
}

/// Largest number of distinct targets one piercing ball can remember; the
/// list is a fixed-size array so a piercing ball never allocates (spec §8.1).
pub const MAX_PIERCED: usize = 32;

/// Which sprite / hurt radius a [`Projectile`] flies (spec §6 ult weapons).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectileKind {
    /// 足輕 matchlock ball (and any generic shot).
    Ball,
    /// The golden dragon bolt of `third_hit_golden_dragon_pierce` (spec §6).
    Dragon,
    /// 影眾忍者 throwing knife (`teleport_backstab`, spec §7): thrown in a
    /// three-knife fan; same speed, radius and parry behaviour as the ball.
    Knife,
    /// 鴉天狗 feather blade (`dive_kick`, spec §7): a pair thrown at the
    /// dive's start, one either side of the dive direction; same speed,
    /// radius and parry behaviour as the ball.
    Feather,
    FoxFire,
}

/// A projectile (e.g. 足輕 matchlock ball). Resolved by swept ray, never
/// integrated past a target (spec §9 zero-tunneling). A piercing ball (the
/// player matchlock) instead keeps flying: every enemy it crosses is hit at
/// most once, and it dies after [`Projectile::max_travel`] px.
#[derive(Debug, Clone)]
pub struct Projectile {
    /// X-Y ground position (px).
    pub pos_xy: Vec2,
    /// Velocity (px/s).
    pub vel_xy: Vec2,
    /// Height above ground (px).
    pub pos_z: f32,
    /// Owner side (so projectiles never hit their own side).
    pub side: Side,
    /// Damage on hit.
    pub damage: i32,
    /// Knockback impulse carried by the shot (mass-scaled at resolve time,
    /// the melee formula); 0 for generic enemy balls.
    pub knockback: f32,
    /// Poise (韌性) damage carried by the shot — mirrors the firing swing's
    /// `poise_damage` profile (manual §8.2); 0 for generic enemy balls.
    pub poise_damage: f32,
    /// Hitstop frames applied to the target on hit (the shot's profile).
    pub hitstop_frames: u8,
    /// True on a heavy shot — drives the heavy camera-shake tier (spec §5.2).
    pub heavy: bool,
    /// 奧義 finisher (spec §1): true while the ball belongs to the
    /// gauge-spending heavy swing — its hit deals double damage, freezes 12
    /// frames, shakes 15 px, and never refills the special gauge.
    pub finisher: bool,
    // None until the first enemy hit, then retain the bonus for later pierces.
    pub(crate) rubble_damage: Option<i32>,
    /// True on a player matchlock ball: pierces enemies (each at most once)
    /// and dies after `max_travel` px instead of stopping at the first hit.
    pub piercing: bool,
    /// Ball or dragon bolt — the renderer picks the sprite (spec §6).
    pub kind: ProjectileKind,
    /// Hurt radius (px) the swept hit test adds to every target's radius, so
    /// the shot hurts beside its path too, not only along it: the ball radius
    /// for [`ProjectileKind::Ball`], the dragon's larger bolt radius for
    /// [`ProjectileKind::Dragon`].
    pub radius_px: f32,
    /// Ground distance already travelled (px).
    pub travelled: f32,
    /// Travel (px) after which the ball despawns; generic enemy balls are
    /// governed by `life_frames` instead (kept infinite).
    pub max_travel: f32,
    /// Ids of targets already pierced by this ball (`u64::MAX` = empty slot);
    /// fixed size so a piercing ball never allocates.
    pub pierced: [u64; MAX_PIERCED],
    pub(crate) props_pierced: u8,
    /// Frames remaining before the projectile despawns.
    pub life_frames: u16,
}

/// Which lingering area effect a [`Zone`] is (spec §6 weapon mechanics).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoneKind {
    /// 炎地 burning ground: ticks damage to enemies inside its radius.
    Fire,
    /// 微型龍捲風 micro tornado: pulls enemies and drops toward its centre
    /// (no damage).
    Tornado,
    /// 居合 burst (`ultimate_yellow_dragon_5hit_iai`, spec §6): planted on
    /// an enemy's standing spot, it deals its damage exactly once when the
    /// warm-up delay ends.
    Iai,
    /// 虛空黑洞 void hole (`void_gravity_black_hole`, spec §6): drags every
    /// enemy inside toward its centre each frame like the tornado — no
    /// damage, no drops, never the player.
    VoidHole,
    /// 冰霧減速帶 ice field (`ice_zone_and_spikes`, spec §7): cast at the
    /// player's position by the 雪女 — while the player's centre stands
    /// inside it, walk and dodge run at
    /// [`crate::specials::ICE_FIELD_SPEED_FACTOR`] (ours) of full; no
    /// damage, no drops, never pulls.
    IceField,
    /// 延遲冰錐 delayed icicle (`ice_zone_and_spikes`, spec §7): dropped by
    /// the 雪女 at the player's position after her telegraph — three (the
    /// manual's count), [`crate::specials::ICICLE_DROP_SPACING_FRAMES`]
    /// (ours) frames apart. It warms up for
    /// [`crate::specials::ICICLE_DELAY_FRAMES`] frames (the visible
    /// warning), deals its damage exactly once when the warm-up ends, then
    /// expires [`crate::specials::ICICLE_LIFE_FRAMES`] frames later.
    Icicle,
    Shockwave,
}

/// A lingering area effect spawned by a weapon or enemy effect (spec §6): a
/// fire zone that ticks damage, a tornado that pulls, or a one-shot iai
/// burst. Zones live in the `SlotMap` as [`Entity::Zone`] and are advanced
/// by [`crate::effects`].
#[derive(Debug, Clone)]
pub struct Zone {
    /// Fire, tornado or iai burst.
    pub kind: ZoneKind,
    /// Centre on the 2.5D ground plane (px).
    pub pos_xy: Vec2,
    /// Radius (px).
    pub radius_px: f32,
    /// Harmless warm-up frames before the zone becomes active.
    pub delay_frames: u16,
    /// Frames the zone lives once active.
    pub life_frames: u16,
    /// Damage per tick (fire only; `0` for a tornado).
    pub damage: i32,
    /// Tick cadence (frames); `0` deals its damage exactly once when the delay
    /// ends.
    pub tick_every: u16,
    /// Frames elapsed since spawn while warming up (pre-activation).
    pub age: u16,
    /// True once the delay has elapsed and the zone is active.
    pub active: bool,
    /// Frames elapsed since the zone became active.
    pub active_age: u16,
    /// True once a `tick_every == 0` zone has dealt its single damage.
    pub fired: bool,
    /// Owner side — a zone never hurts its own side.
    pub owner: Side,
    /// `electrocute_1.6s` captured at placement (void hole only): a placed
    /// hole keeps shocking while inside even after the weapon is swapped
    /// (spec §6).
    pub electrocute: bool,
}

/// Anything that lives in the simulation `SlotMap`.
#[derive(Debug, Clone)]
pub enum Entity {
    /// A player or enemy fighter.
    Combatant(Combatant),
    /// A dropped resource.
    Drop(Drop),
    /// A projectile in flight.
    Projectile(Projectile),
    /// A lingering fire zone, micro tornado or iai burst (spec §6).
    Zone(Zone),
}
