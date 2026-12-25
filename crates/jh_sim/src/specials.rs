//! Enemy special-mechanic tags (spec §7), read once from
//! `EnemyBehavior.special` at spawn. [`jh_core::model::ENEMY_SPECIAL_TAGS`] is
//! the authoritative list the loader validates against; this module types a
//! tag as [`EnemySpecial`] so the sim never matches on raw strings. The
//! thrust (足輕槍兵) is consumed by `resolve_swing` / `step_enemies`; the
//! aimed shot (火繩槍足輕) and the teleporting ninja (影眾忍者) by
//! `step_enemies`; the block_first skeleton samurai (骸骨武士) by
//! `apply_melee_hit` / `resolve_projectile_hit` / `step_enemies`; the
//! windmill sweep (僧兵) by `resolve_swing` / `step_enemies`; the
//! self-destruct lantern spirit (提燈小僧) by `step_enemies`; the dive kick
//! (鴉天狗) by `resolve_swing` / `step_enemies` / `on_successful_parry`; the
//! rolling charge (輪入道) by `resolve_swing` / `step_enemies` /
//! `on_successful_parry`; the ice field and icicle rain (雪女) by
//! `step_enemies` / `step_player`; the remaining variants have no mechanic
//! yet.

use glam::Vec2;
use jh_combat::FrameData;
use jh_core::constants::HITSTOP_LIGHT_FRAMES;
use jh_physics::Arena;

use crate::entity::{Combatant, MAX_PIERCED, Projectile, ProjectileKind, Side, Zone, ZoneKind};
use crate::{
    EventKind, PROJECTILE_LIFE_FRAMES, PROJECTILE_RADIUS_PX, PROJECTILE_SPEED_PX_S, SimEvent,
};

/// One recognized special-mechanic tag; one variant per string of
/// [`jh_core::model::ENEMY_SPECIAL_TAGS`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EnemySpecial {
    /// 足輕槍兵 — straight thrust.
    Thrust,
    /// 火繩槍足輕 — aimed matchlock shot (parriable).
    AimedShot,
    /// 影眾忍者 — teleport behind + triple scatter shot.
    TeleportBackstab,
    /// 骸骨武士 — blocks the first hit; heavy attacks break guard.
    BlockFirst,
    /// 僧兵 — 180° windmill sweep.
    WindmillSweep,
    /// 提燈小僧 — the telegraph is a fuse, then it explodes.
    SelfDestruct,
    /// 鴉天狗 — dive slash + feather blades; pullable / parry-stunnable.
    DiveKick,
    /// 輪入道 — rolling charge, real wall bounce ×2 leaving fire.
    RollingChargeWallBounceX2,
    /// 雪女 — slow mist zone + delayed ice spikes; fire-weak +40%.
    IceZoneAndSpikes,
    /// 赤鬼 — full-arena shockwave rings; poise break knocks down 3.0 s.
    Shockwave,
    /// 九尾狐 — P1 nine-fan fox fire + phantoms; P2 rotating array.
    FoxFireBulletHell,
    /// 修羅大將 — P1 double iai + summons; P2 parriable flurry + sword rain.
    IaiSummonAndSwordRain,
}

/// `thrust` (spec §7, 足輕槍兵): the length of the thrust line — the hit
/// rectangle runs from the attacker's centre [`THRUST_REACH_PX`] forward
/// along his facing. The manual gives no number; ours, and it deliberately
/// out-reaches the generic [`crate::ENEMY_SWING_REACH_PX`] swing cap the
/// brain would otherwise see.
pub const THRUST_REACH_PX: f32 = 150.0;

/// `thrust` (spec §7, 足輕槍兵): half the thrust line's width (px) — the
/// rectangle is 40 px wide in total, 20 to each side. The manual gives no
/// number; ours.
pub const THRUST_HALF_WIDTH_PX: f32 = 20.0;

/// `aimed_shot` (spec §7, 火繩槍足輕): the gunner's standoff radius as a
/// fraction of his attack range — closer than this he retreats instead of
/// besieging when he cannot wind up this frame. The manual gives no number;
/// ours.
pub const AIMED_SHOT_KEEP_DISTANCE_FRACTION: f32 = 0.6;

/// `aimed_shot` (spec §7, 火繩槍足輕): frames before the telegraph ends that
/// the aim direction locks — the ball flies along the locked direction, not
/// at the player's position at the shot. The manual gives no number; ours.
pub const AIMED_SHOT_AIM_LOCK_FRAMES: u32 = 8;

/// `teleport_backstab` (spec §7, 影眾忍者): how far behind the player the
/// ninja reappears on the first telegraph frame — the player's position
/// minus the player's facing times this, clamped into the arena. The
/// manual gives no number; ours.
pub const TELEPORT_BEHIND_PX: f32 = 90.0;

/// `teleport_backstab` (spec §7, 影眾忍者): the half-angle of the three-
/// knife fan — the middle knife flies at the player's position at the
/// throw, the other two this many degrees left and right of it (a 30°
/// fan). The manual gives no number; ours.
pub const KNIFE_FAN_HALF_DEGREES: f32 = 15.0;

/// `block_first` (spec §7, 骸骨武士): frames the guard stays down after a
/// blocked light hit or a guard break — 3 s at 60 Hz — before it comes back
/// up. The manual gives no number; ours.
pub const BLOCK_GUARD_DOWN_FRAMES: u16 = 180;

/// `windmill_sweep` (僧兵, spec §7): the sweep's hitbox stays live for this
/// many active frames — longer than the generic melee 4, because the 180°
/// half-circle is one committed sweep, not a volley. The manual gives no
/// number; ours.
pub const WINDMILL_ACTIVE_FRAMES: u16 = 10;

/// `self_destruct` (spec §7, 提燈小僧): the radius of the lantern spirit's
/// burst — every combatant whose circle touches it is hit: the player at
/// the spirit's full attack damage (dodged by i-frames, never parried),
/// every other combatant at half. The manual gives no number; ours.
pub const SELF_DESTRUCT_RADIUS_PX: f32 = 120.0;

/// `self_destruct` (spec §7, 提燈小僧): the fraction of the spirit's ground
/// speed it drifts toward the player while the fuse (the telegraph) burns —
/// half its move speed. The manual gives no number; ours.
pub const SELF_DESTRUCT_MOVE_FRACTION: f32 = 0.5;

/// `dive_kick` (spec §7, 鴉天狗): the dive's flight speed — the tengu flies
/// along the facing committed at the telegraph's end at this speed for the
/// whole active window. The manual gives no number; ours.
pub const DIVE_SPEED_PX_S: f32 = 700.0;

/// `dive_kick` (spec §7, 鴉天狗): the overshoot the dive's active window
/// covers past the player — the window is sized for the distance to the
/// player plus this, so the flight outlasts the travel to where the player
/// stood when the telegraph ended. The manual gives no number; ours.
pub const DIVE_OVERSHOOT_PX: f32 = 60.0;

/// `dive_kick` (spec §7, 鴉天狗): the dive's active window never exceeds
/// this many frames, however far the player stands. The manual gives no
/// number; ours.
pub const DIVE_MAX_ACTIVE_FRAMES: u16 = 40;

/// `dive_kick` (spec §7, 鴉天狗): the dive hits with the tengu's own body
/// circle widened by this much — no swing arc: the flying body is the
/// hitbox. The manual gives no number; ours.
pub const DIVE_BODY_HITBOX_BONUS_PX: f32 = 10.0;

/// `dive_kick` (spec §7, 鴉天狗): a perfect parry of the dive grounds the
/// tengu for this many frames of hitstun at Z 0 — instead of the usual
/// [`crate::PARRY_STAGGER_FRAMES`] stagger. The manual gives no number;
/// ours.
pub const DIVE_PARRY_HITSTUN_FRAMES: u16 = 90;

/// `dive_kick` (spec §7, 鴉天狗): the half-angle of the feather-blade pair —
/// two blades thrown at the dive's start, this many degrees left and right of
/// the dive direction (a 40° fan). The manual gives no number; ours.
pub const FEATHER_FAN_HALF_DEGREES: f32 = 20.0;

/// `dive_kick` (spec §7, 鴉天狗): the damage of one feather blade — 6 each,
/// not the tengu's own attack damage. The manual gives no number; ours.
pub const FEATHER_DAMAGE: i32 = 6;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): the charge's roll
/// speed — the wheel rolls along X only, toward the facing committed at the
/// telegraph's end, at this speed for the whole charge. The manual gives no
/// number; ours.
pub const ROLLING_CHARGE_SPEED_PX_S: f32 = 620.0;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): the charge hits with
/// the 輪入道's own body circle widened by this much — no swing arc: the
/// rolling body is the hitbox, tested every active frame. The manual gives
/// no number; ours.
pub const ROLLING_BODY_HITBOX_BONUS_PX: f32 = 10.0;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): frames the charge keeps
/// rolling after its second wall bounce before it runs out — the bounce ends
/// the charge 60 frames later (ours). The manual gives no number; ours.
pub const ROLLING_CHARGE_TAIL_FRAMES: u16 = 60;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): a perfect parry of the
/// charge derails the wheel — it tumbles away from the player along the line
/// player → wheel at this speed (ours), in hitstun the whole way. The manual
/// gives no number; ours.
pub const ROLLING_PARRY_TUMBLE_SPEED_PX_S: f32 = 500.0;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): frames of the parry
/// tumble — the derailed wheel tumbles this many frames (ours) and takes the
/// same many frames of hitstun, so the two counters stay in step. The manual
/// gives no number; ours.
pub const ROLLING_PARRY_TUMBLE_FRAMES: u16 = 60;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): damage the tumbling
/// wheel's body deals to every other enemy it touches during the tumble
/// (ours) — each at most once per tumble, alongside the melee hitstun. The
/// manual gives no number; ours.
pub const ROLLING_PARRY_TUMBLE_DAMAGE: i32 = 30;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): the travel between two
/// fire zones the rolling charge drops — the wheel leaves a Fire zone at its
/// position every 90 px of travel (ours). The manual says the charge leaves
/// fire (撞牆反彈留火) but gives no number; ours.
pub const ROLLING_FIRE_SPACING_PX: f32 = 90.0;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): the radius of the fire
/// the rolling charge leaves behind. The manual gives no number; ours.
pub const ROLLING_FIRE_RADIUS_PX: f32 = 50.0;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): frames the trail fire
/// warms up before it starts burning. The manual gives no number; ours.
pub const ROLLING_FIRE_DELAY_FRAMES: u16 = 20;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): frames the trail fire
/// burns before it goes out. The manual gives no number; ours.
pub const ROLLING_FIRE_LIFE_FRAMES: u16 = 120;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): the damage of one fire
/// tick. The manual gives no number; ours.
pub const ROLLING_FIRE_DAMAGE: i32 = 4;

/// `rolling_charge_wall_bounce_x2` (spec §7, 輪入道): frames between two fire
/// ticks. The manual gives no number; ours.
pub const ROLLING_FIRE_TICK_FRAMES: u16 = 30;

/// `ice_zone_and_spikes` (spec §7, 雪女): the radius of the slowing ice
/// field the snow woman casts at the player's position. The manual gives
/// no number; ours.
pub const ICE_FIELD_RADIUS_PX: f32 = 130.0;

/// `ice_zone_and_spikes` (spec §7, 雪女): frames the ice field warms up
/// before it slows — the cast lands live. The manual gives no number;
/// ours.
pub const ICE_FIELD_DELAY_FRAMES: u16 = 0;

/// `ice_zone_and_spikes` (spec §7, 雪女): frames the ice field lives
/// before it goes out. The manual gives no number; ours.
pub const ICE_FIELD_LIFE_FRAMES: u16 = 180;

/// `ice_zone_and_spikes` (spec §7, 雪女): the ice fields that may be alive
/// at once across all snow women — when two are alive a further cast lands
/// nothing. The manual gives no number; ours.
pub const ICE_FIELD_MAX_ALIVE: usize = 2;

/// `ice_zone_and_spikes` (spec §7, 雪女): the movement-speed factor while
/// the player's centre stands inside any active enemy ice field — walk and
/// dodge both run at this fraction of full, and the factor never stacks
/// across fields; attacks are not slowed. The manual gives no number;
/// ours.
pub const ICE_FIELD_SPEED_FACTOR: f32 = 0.55;

/// `ice_zone_and_spikes` (spec §7, 雪女): the icicles the rain drops after
/// the telegraph — three, the manual's count (召喚冰霧減速帶與延遲冰錐控場:
/// the delayed ice spikes).
pub const ICICLE_COUNT: u8 = 3;

/// `ice_zone_and_spikes` (spec §7, 雪女): frames between two icicle drops —
/// the rain drips one icicle every this many frames, the first falling with
/// the cast. The manual gives no number; ours.
pub const ICICLE_DROP_SPACING_FRAMES: u8 = 12;

/// `ice_zone_and_spikes` (spec §7, 雪女): the radius (px) of one icicle —
/// the spike strikes every combatant whose centre stands inside it when the
/// warm-up ends. The manual gives no number; ours.
pub const ICICLE_RADIUS_PX: f32 = 50.0;

/// `ice_zone_and_spikes` (spec §7, 雪女): frames the icicle warms up before
/// it strikes — the visible warning. The manual gives no number; ours.
pub const ICICLE_DELAY_FRAMES: u16 = 36;

/// `ice_zone_and_spikes` (spec §7, 雪女): frames the icicle lives after its
/// single hit, before it goes out. The manual gives no number; ours.
pub const ICICLE_LIFE_FRAMES: u16 = 12;

/// `ice_zone_and_spikes` (spec §7, 雪女): the damage (hp) of one icicle —
/// dealt exactly once, when the warm-up ends. The manual gives no number;
/// ours.
pub const ICICLE_DAMAGE: i32 = 12;

impl EnemySpecial {
    /// True when the brain must see the enemy's full data attack range
    /// instead of the generic swing-reach cap: the thrust's 150 px line
    /// and the windmill sweep's 170 px half-circle both out-reach
    /// [`crate::ENEMY_SWING_REACH_PX`], so capping their seen range would
    /// make them hold out of range and swing at air. The ninja
    /// (`teleport_backstab`) throws knives instead of swinging and
    /// besieges at his full 180 px data range (spec §7). The lantern
    /// spirit (`self_destruct`) winds its fuse up at its full 120 px data
    /// range too — the burst reach, not a swing cap (spec §7). The 鴉天狗
    /// (`dive_kick`) flies at the player's position the moment the telegraph
    /// ends, so it sees its full 200 px data range too — the dive's reach is
    /// the flight, not a swing cap (spec §7). The 輪入道 (`rolling_charge_
    /// wall_bounce_x2`) charges along the X axis from its full 300 px data
    /// range — the charge's reach is the roll across the arena, not a swing
    /// cap (spec §7). True for [`EnemySpecial::Thrust`],
    /// [`EnemySpecial::TeleportBackstab`], [`EnemySpecial::WindmillSweep`],
    /// [`EnemySpecial::SelfDestruct`], [`EnemySpecial::DiveKick`] and
    /// [`EnemySpecial::RollingChargeWallBounceX2`].
    #[must_use]
    pub const fn uses_full_range(self) -> bool {
        matches!(
            self,
            EnemySpecial::Thrust
                | EnemySpecial::TeleportBackstab
                | EnemySpecial::WindmillSweep
                | EnemySpecial::SelfDestruct
                | EnemySpecial::DiveKick
                | EnemySpecial::RollingChargeWallBounceX2
        )
    }
}

/// Does the target's circle touch the spearman's thrust rectangle (spec §7)?
/// The rectangle runs from the attacker's centre [`THRUST_REACH_PX`] forward
/// along `atk_facing`, [`THRUST_HALF_WIDTH_PX`] to each side; a hit is any
/// circle overlap with it. Pure closest-point test on the facing frame —
/// no allocation, for the `resolve_swing` hot path.
pub fn thrust_circle_touches_line(
    atk_pos: Vec2,
    atk_facing: Vec2,
    target_pos: Vec2,
    target_radius: f32,
) -> bool {
    // Project the target into the facing frame: the rectangle is
    // `[0, reach]` along the facing and `[-half, +half]` across it.
    let across_axis = Vec2::new(-atk_facing.y, atk_facing.x);
    let delta = target_pos - atk_pos;
    let along = delta.dot(atk_facing);
    let across = delta.dot(across_axis);
    let nearest_along = along.clamp(0.0, THRUST_REACH_PX);
    let nearest_across = across.clamp(-THRUST_HALF_WIDTH_PX, THRUST_HALF_WIDTH_PX);
    let da = along - nearest_along;
    let db = across - nearest_across;
    da * da + db * db <= target_radius * target_radius
}

/// Does the target's circle fall inside the 僧兵's windmill half-disc
/// (spec §7, `windmill_sweep`)? The sweep is the front half of a disc of
/// radius `reach_px` centred on the attacker: a hit is any target whose
/// centre lies within `reach_px` + the target's own radius of the attacker
/// AND on his facing side — the dot of the attacker's facing with the
/// direction to the target is >= 0. A target behind him is never hit,
/// however close. `reach_px` is the attacker's own data attack range (170
/// px for the 僧兵): the manual gives no separate sweep reach. Pure
/// arithmetic — no allocation, for the `resolve_swing` hot path.
#[must_use]
pub fn windmill_circle_touches_half_disc(
    atk_pos: Vec2,
    atk_facing: Vec2,
    target_pos: Vec2,
    target_radius: f32,
    reach_px: f32,
) -> bool {
    let delta = target_pos - atk_pos;
    // Behind the attacker: outside the half-disc, whatever the distance.
    if delta.dot(atk_facing) < 0.0 {
        return false;
    }
    let reach = reach_px + target_radius;
    delta.length_squared() <= reach * reach
}

/// The 鴉天狗's dive active window (spec §7, `dive_kick`): enough frames to
/// cover the distance to the player plus [`DIVE_OVERSHOOT_PX`] at
/// [`DIVE_SPEED_PX_S`], capped at [`DIVE_MAX_ACTIVE_FRAMES`]. The generic
/// melee window (4 active frames) would expire mid-flight; the dive's
/// hitbox is its own body, tested every frame of the flight. Pure
/// arithmetic — no allocation, for the `step_enemies` decision path.
#[must_use]
pub fn dive_active_frames(dist_px: f32, dt: f32) -> u16 {
    let frames = (dist_px + DIVE_OVERSHOOT_PX) / (DIVE_SPEED_PX_S * dt);
    frames.ceil().min(f32::from(DIVE_MAX_ACTIVE_FRAMES)) as u16
}

/// The 輪入道's rolling-charge active window (spec §7,
/// `rolling_charge_wall_bounce_x2`): enough frames to cover the worst case —
/// two full arena-width legs at [`ROLLING_CHARGE_SPEED_PX_S`] (each rounded
/// up to whole frames) plus the [`ROLLING_CHARGE_TAIL_FRAMES`] tail after the
/// second bounce, and one frame of slack so the tail event always fires
/// inside the window. The generic melee window (4 active frames) would expire
/// mid-roll; the charge's hitbox is its own body, tested every frame. Pure
/// arithmetic — no allocation, for the `step_enemies` decision path.
#[must_use]
pub fn rolling_charge_active_frames(arena_width_px: f32, dt: f32) -> u16 {
    let leg_frames = (arena_width_px / (ROLLING_CHARGE_SPEED_PX_S * dt)).ceil() as u16;
    2 * leg_frames + ROLLING_CHARGE_TAIL_FRAMES + 1
}

/// 雪女 (spec §7, `ice_zone_and_spikes`): the movement-speed factor while
/// the player's centre stands inside any active enemy ice field — walk and
/// dodge both run at [`ICE_FIELD_SPEED_FACTOR`] (ours) of full; 1.0 when no
/// field covers the player. One factor for all fields — it never stacks;
/// attacks are not slowed. The player counts by centre: a centre on the rim
/// is inside. Pure read — no allocation, for the `step_player` hot path.
#[must_use]
pub fn ice_field_speed_factor<'a>(
    player_pos: Vec2,
    mut zones: impl Iterator<Item = &'a Zone>,
) -> f32 {
    let inside = zones.any(|z| {
        z.active
            && z.owner == Side::Enemy
            && z.kind == ZoneKind::IceField
            && z.pos_xy.distance_squared(player_pos) <= z.radius_px * z.radius_px
    });
    if inside { ICE_FIELD_SPEED_FACTOR } else { 1.0 }
}

/// One enemy ranged shot: the 火繩槍足輕's ball (`aimed_shot`), the 影眾
/// ninja's knives (`teleport_backstab`) and the 鴉天狗's feather blades
/// (`dive_kick`) all fly the same profile — ball speed, radius and life,
/// light hitstop, no knockback, no poise damage, never piercing — so the
/// three launch sites share this one literal; the muzzle sits 24 px above
/// the body. Pure construction — no allocation, for the `step_enemies`
/// decision path.
#[must_use]
pub fn enemy_shot(c: &Combatant, dir: Vec2, kind: ProjectileKind, damage: i32) -> Projectile {
    Projectile {
        pos_xy: c.body.pos_xy + dir * (c.radius + PROJECTILE_RADIUS_PX),
        vel_xy: dir * PROJECTILE_SPEED_PX_S,
        pos_z: c.body.pos_z + 24.0,
        side: Side::Enemy,
        damage,
        knockback: 0.0,
        poise_damage: 0.0,
        hitstop_frames: HITSTOP_LIGHT_FRAMES,
        heavy: false,
        finisher: false,
        rubble_damage: None,
        piercing: false,
        kind,
        radius_px: PROJECTILE_RADIUS_PX,
        travelled: 0.0,
        max_travel: f32::INFINITY,
        pierced: [u64::MAX; MAX_PIERCED],
        props_pierced: 0,
        life_frames: PROJECTILE_LIFE_FRAMES,
    }
}

pub(crate) fn fox_volley(c: &Combatant, player: Vec2, phase: f32, pending: &mut Vec<Projectile>) {
    let aim = (player - c.body.pos_xy).normalize_or(Vec2::X).to_angle();
    for i in 0..9 {
        let angle = if c.hp <= c.max_hp / 2 {
            phase + i as f32 * std::f32::consts::TAU / 9.0
        } else {
            aim + (i - 4) as f32 * 0.16
        };
        pending.push(enemy_shot(
            c,
            Vec2::from_angle(angle),
            ProjectileKind::FoxFire,
            c.attack_damage,
        ));
    }
}

/// The `AiDecision::Attack` branch of `step_enemies` (spec §7): commit the
/// attack the brain decided on. A ranged unit fires its ball along the
/// locked aim; the ninja throws his knife volley and the lantern spirit
/// bursts without swinging; every other enemy swings when the attack token
/// is free, the 鴉天狗's dive and the 輪入道's charge reshaping the swing
/// window in their helpers. The volley and the burst bypass the token gate
/// exactly as the old inline arm did. Shots land in `pending` and bursts in
/// `blasts`, which the caller flushes after the entity loop — keep the push
/// order. Pure state writes — no allocation, for the `step_enemies`
/// decision path.
pub fn start_attack(
    c: &mut Combatant,
    player_pos: Vec2,
    arena: Arena,
    dt: f32,
    pending: &mut Vec<Projectile>,
    blasts: &mut Vec<(Vec2, i32)>,
    events: &mut Vec<SimEvent>,
) {
    c.body.vel_xy = Vec2::ZERO;
    c.facing = (player_pos - c.body.pos_xy).normalize_or_zero();
    if c.is_ranged {
        // 火繩槍足輕 (spec §7, `aimed_shot`): the ball flies along the
        // locked aim, not at the player's position at the shot; every
        // other ranged unit flies along its facing (aim `None`).
        let dir = c.aim.unwrap_or(c.facing);
        pending.push(enemy_shot(c, dir, ProjectileKind::Ball, c.attack_damage));
        // The aim ends with the ball: `None` after the shot.
        c.aim = None;
        return;
    }
    match c.special {
        Some(EnemySpecial::TeleportBackstab) => knife_volley(c, player_pos, pending),
        Some(EnemySpecial::SelfDestruct) => spirit_burst(c, blasts),
        _ if c.fighter.can_begin_attack() => melee_swing(c, player_pos, arena, dt, pending, events),
        _ => {}
    }
}

/// 影眾忍者 (spec §7, `teleport_backstab`): the wind-up ends in a
/// three-knife volley, not a swing — the middle knife at the player's
/// position right now, the other two a 15° fan step off (ours). Knife
/// speed and radius are the ball's; a perfect parry sends one back
/// exactly like a ball. No melee swing.
fn knife_volley(c: &Combatant, player_pos: Vec2, pending: &mut Vec<Projectile>) {
    let to_player = (player_pos - c.body.pos_xy).normalize_or_zero();
    let half_fan = KNIFE_FAN_HALF_DEGREES.to_radians();
    let fan = [
        Vec2::from_angle(-half_fan).rotate(to_player),
        to_player,
        Vec2::from_angle(half_fan).rotate(to_player),
    ];
    for dir in fan {
        pending.push(enemy_shot(c, dir, ProjectileKind::Knife, c.attack_damage));
    }
}

/// 提燈小僧 (spec §7, `self_destruct`): the fuse has burned out — the
/// wind-up ends in the burst, not a swing. The spirit dies by its own
/// blast, exactly once: the enemy loop skips the dead and reaps them with
/// their normal drops, which frees the token. The blast itself is dealt
/// after the entity loop, so it never reads a body the loop still mutates.
fn spirit_burst(c: &mut Combatant, blasts: &mut Vec<(Vec2, i32)>) {
    c.hurt(c.hp);
    blasts.push((c.body.pos_xy, c.attack_damage));
}

/// The generic melee swing for every enemy without a shot or burst
/// special, carrying the specials that reshape the swing window: the
/// 僧兵's wider sweep window inline, the 鴉天狗's dive and the 輪入道's
/// charge in their helpers. Called only when the attack token is free.
fn melee_swing(
    c: &mut Combatant,
    player_pos: Vec2,
    arena: Arena,
    dt: f32,
    pending: &mut Vec<Projectile>,
    events: &mut Vec<SimEvent>,
) {
    let mut fd = FrameData {
        damage: c.attack_damage,
        ..crate::enemy_melee_frame_data()
    };
    // 僧兵 (spec §7, `windmill_sweep`): the sweep's hitbox stays live for
    // its own active window — 10 frames (ours) — instead of the generic 4.
    if c.special == Some(EnemySpecial::WindmillSweep) {
        fd.active_frames = WINDMILL_ACTIVE_FRAMES;
    }
    if c.special == Some(EnemySpecial::DiveKick) {
        dive_kick(c, player_pos, dt, &mut fd, pending);
    }
    if c.special == Some(EnemySpecial::RollingChargeWallBounceX2) {
        rolling_charge(c, player_pos, arena, dt, &mut fd);
    }
    if c.fighter.begin_attack(fd) {
        crate::push_event(events, EventKind::Swing, c.body.pos_xy);
    }
}

/// 鴉天狗 (spec §7, `dive_kick`): the dive is a committed flight — the
/// active window covers the distance to the player plus the overshoot at
/// dive speed (ours), capped; the facing is the one committed at the
/// telegraph's end, and the hover Z falls across the recorded travel. The
/// dive's start throws a pair of feather blades — one 20° left and one
/// 20° right of the dive direction (ours), 6 damage each (ours). Feather
/// speed, radius and life are the ball's; a perfect parry sends one back
/// exactly like a ball. The ninja's knives (spec §7) are the pattern.
fn dive_kick(
    c: &mut Combatant,
    player_pos: Vec2,
    dt: f32,
    fd: &mut FrameData,
    pending: &mut Vec<Projectile>,
) {
    let dist = (player_pos - c.body.pos_xy).length();
    c.dive_travel_px = dist;
    fd.active_frames = dive_active_frames(dist, dt);
    let half_fan = FEATHER_FAN_HALF_DEGREES.to_radians();
    let fan = [
        Vec2::from_angle(-half_fan).rotate(c.facing),
        Vec2::from_angle(half_fan).rotate(c.facing),
    ];
    for dir in fan {
        pending.push(enemy_shot(c, dir, ProjectileKind::Feather, FEATHER_DAMAGE));
    }
}

/// 輪入道 (spec §7, `rolling_charge_wall_bounce_x2`): the charge is one
/// long attack — the active window covers the worst-case roll (two full
/// arena-width legs at roll speed plus the tail after the second bounce,
/// ours) — and the facing snaps to the X axis toward the player: the
/// wheel rolls along X only. The bounce count and the tail reset here, so
/// every charge starts clean.
fn rolling_charge(c: &mut Combatant, player_pos: Vec2, arena: Arena, dt: f32, fd: &mut FrameData) {
    let side = if player_pos.x >= c.body.pos_xy.x {
        1.0
    } else {
        -1.0
    };
    c.facing = Vec2::new(side, 0.0);
    c.roll_bounces = 0;
    c.roll_tail_frames = 0;
    c.roll_travel_px = 0.0;
    fd.active_frames = rolling_charge_active_frames(arena.max_x - arena.min_x, dt);
}

/// Does the target's raised guard stop this hit (spec §7, `block_first`)?
/// A raised guard absorbs a LIGHT hit — the caller then drops every effect
/// of the hit (damage, hitstun, knockback, weapon extras, combo, gauge) —
/// and the guard drops for [`BLOCK_GUARD_DOWN_FRAMES`] frames. A hit
/// flagged `guard_breaking` (HEAVY or 奧義, spec §7) breaks the guard
/// instead: the hit lands in full and the guard drops the same way. While
/// the unit is in hitstun or shocked the guard is down and stops nothing
/// ([`Combatant::is_guarding`]). Returns whether the hit was blocked. Pure
/// state read/write — no allocation, for the hit-resolution hot paths.
pub fn blocks_hit(t: &mut Combatant, guard_breaking: bool) -> bool {
    if !t.is_guarding() {
        return false;
    }
    t.guard_frames = BLOCK_GUARD_DOWN_FRAMES;
    !guard_breaking
}

/// Map a special tag to its [`EnemySpecial`] variant; `None` for unknown
/// strings. The loader rejects unknown tags, so this only fails on
/// hand-built content.
#[must_use]
pub fn parse(s: &str) -> Option<EnemySpecial> {
    Some(match s {
        "thrust" => EnemySpecial::Thrust,
        "aimed_shot" => EnemySpecial::AimedShot,
        "teleport_backstab" => EnemySpecial::TeleportBackstab,
        "block_first" => EnemySpecial::BlockFirst,
        "windmill_sweep" => EnemySpecial::WindmillSweep,
        "self_destruct" => EnemySpecial::SelfDestruct,
        "dive_kick" => EnemySpecial::DiveKick,
        "rolling_charge_wall_bounce_x2" => EnemySpecial::RollingChargeWallBounceX2,
        "ice_zone_and_spikes" => EnemySpecial::IceZoneAndSpikes,
        "shockwave" => EnemySpecial::Shockwave,
        "fox_fire_bullet_hell" => EnemySpecial::FoxFireBulletHell,
        "iai_summon_and_sword_rain" => EnemySpecial::IaiSummonAndSwordRain,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use glam::Vec2;
    use jh_core::model::ENEMY_SPECIAL_TAGS;

    use super::*;

    /// The thrust rectangle (spec §7): a target on the line inside the reach
    /// is hit; past the end, behind the attacker, or off the side it is not;
    /// the target's own radius thickens the line; and the line follows the
    /// facing, not the world axes.
    #[test]
    fn thrust_line_hits_only_what_touches_it() {
        let facing = Vec2::X;
        // On the line, inside the 150 px reach: hit.
        assert!(thrust_circle_touches_line(
            Vec2::ZERO,
            facing,
            Vec2::new(140.0, 0.0),
            22.0
        ));
        // The far edge: a circle whose edge reaches past 150 px: hit.
        assert!(thrust_circle_touches_line(
            Vec2::ZERO,
            facing,
            Vec2::new(155.0, 0.0),
            10.0
        ));
        // Past the end: no.
        assert!(!thrust_circle_touches_line(
            Vec2::ZERO,
            facing,
            Vec2::new(180.0, 0.0),
            22.0
        ));
        // Behind the attacker: no.
        assert!(!thrust_circle_touches_line(
            Vec2::ZERO,
            facing,
            Vec2::new(-30.0, 0.0),
            22.0
        ));
        // 60 px off the side: no (20 px half-width + 22 px radius < 60).
        assert!(!thrust_circle_touches_line(
            Vec2::ZERO,
            facing,
            Vec2::new(100.0, 60.0),
            22.0
        ));
        // The side edge: 42 px off (20 + 22), touching: hit.
        assert!(thrust_circle_touches_line(
            Vec2::ZERO,
            facing,
            Vec2::new(100.0, 42.0),
            22.0
        ));
        // The line follows the facing: a target 100 px down a (0.6, 0.8)
        // facing is hit; one 50 px off its side is not.
        let slanted = Vec2::new(0.6, 0.8);
        let on_line = slanted * 100.0;
        assert!(thrust_circle_touches_line(
            Vec2::ZERO,
            slanted,
            on_line,
            22.0
        ));
        let off_line = on_line + Vec2::new(-0.8, 0.6) * 50.0;
        assert!(!thrust_circle_touches_line(
            Vec2::ZERO,
            slanted,
            off_line,
            22.0
        ));
    }

    /// The windmill half-disc (spec §7, `windmill_sweep`): a target inside
    /// the front half-disc of the 170 px reach is hit — including one whose
    /// edge just touches it; a target behind the attacker is never hit; the
    /// facing line itself is inside the half-disc; and the shape follows
    /// the facing, not the world axes.
    #[test]
    fn windmill_half_disc_hits_only_what_is_inside_it() {
        let facing = Vec2::X;
        // On the facing line, well inside the 170 px reach: hit.
        assert!(windmill_circle_touches_half_disc(
            Vec2::ZERO,
            facing,
            Vec2::new(100.0, 0.0),
            22.0,
            170.0
        ));
        // The boundary: exactly reach + radius away — touching, so hit.
        assert!(windmill_circle_touches_half_disc(
            Vec2::ZERO,
            facing,
            Vec2::new(192.0, 0.0),
            22.0,
            170.0
        ));
        // Half a pixel past the boundary: no.
        assert!(!windmill_circle_touches_half_disc(
            Vec2::ZERO,
            facing,
            Vec2::new(192.5, 0.0),
            22.0,
            170.0
        ));
        // Behind the attacker: no — however close.
        assert!(!windmill_circle_touches_half_disc(
            Vec2::ZERO,
            facing,
            Vec2::new(-60.0, 0.0),
            22.0,
            170.0
        ));
        // Dead side: the dot with the facing is exactly zero — on the
        // diameter, so still inside the half-disc.
        assert!(windmill_circle_touches_half_disc(
            Vec2::ZERO,
            facing,
            Vec2::new(0.0, 100.0),
            22.0,
            170.0
        ));
        // The shape follows the facing: a (0.6, 0.8) facing sweeps a
        // half-disc around that direction. 100 px along it: hit. 60 px
        // off the side but still in front: hit. 100 px behind: no.
        let slanted = Vec2::new(0.6, 0.8);
        assert!(windmill_circle_touches_half_disc(
            Vec2::ZERO,
            slanted,
            slanted * 100.0,
            22.0,
            170.0
        ));
        assert!(windmill_circle_touches_half_disc(
            Vec2::ZERO,
            slanted,
            slanted * 100.0 + Vec2::new(-0.8, 0.6) * 60.0,
            22.0,
            170.0
        ));
        assert!(!windmill_circle_touches_half_disc(
            Vec2::ZERO,
            slanted,
            slanted * -100.0,
            22.0,
            170.0
        ));
    }

    /// The dive's active window (spec §7, `dive_kick`): covers the distance
    /// to the player plus the 60 px overshoot at 700 px/s, capped at 40
    /// frames — the generic 4-frame window would expire mid-flight.
    #[test]
    fn dive_active_frames_covers_the_flight_and_caps() {
        let dt = jh_core::constants::FIXED_DT_SEC;
        // 200 px out: (200 + 60) / (700 / 60) = 22.29 frames → 23.
        assert_eq!(dive_active_frames(200.0, dt), 23);
        // A dive begun on top of the player still gets the overshoot window.
        assert_eq!(dive_active_frames(0.0, dt), 6);
        // Any distance past the cap pins at 40 frames.
        assert_eq!(dive_active_frames(1000.0, dt), DIVE_MAX_ACTIVE_FRAMES);
    }

    /// Every tag of the loader-validated const parses, each to its own
    /// variant (one variant per string, no collisions).
    #[test]
    fn every_const_tag_parses_to_a_distinct_variant() {
        assert_eq!(ENEMY_SPECIAL_TAGS.len(), 12);
        let mut variants: Vec<EnemySpecial> = Vec::new();
        for tag in ENEMY_SPECIAL_TAGS {
            let v = parse(tag).unwrap_or_else(|| panic!("const tag '{tag}' must parse"));
            assert!(
                !variants.contains(&v),
                "tag '{tag}' collides with an earlier variant"
            );
            variants.push(v);
        }
        assert_eq!(variants.len(), ENEMY_SPECIAL_TAGS.len());
    }

    #[test]
    fn unknown_tag_parses_to_none() {
        assert_eq!(parse("firebreath"), None);
    }
}
