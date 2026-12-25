//! Lingering area effects and combatant statuses (spec §6 weapon mechanics).
//!
//! Zones (fire / micro tornado / iai burst) and statuses (burn / shock) are
//! the shared base every weapon and enemy effect builds on. This is an
//! `impl Sim` block split from `lib.rs` for readability; it obeys the §8.1
//! hot-path rules (no `unwrap`/`expect`, reusable buffers, no per-frame alloc).

use glam::Vec2;
use jh_combat::FrameData;
use jh_core::EntityKey;

use crate::entity::{Entity, Side, Zone, ZoneKind};
use crate::{
    BURN_DAMAGE, BURN_TICK_FRAMES, DRAG_SLAM_MIN_Z_PX, EventKind, IAI_DAMAGE_SCALE,
    IAI_DELAY_FRAMES, IAI_RADIUS_PX, IAI_RANGE_PX, IAI_ZONE_LIFE_FRAMES, MELEE_HITSTUN_FRAMES,
    PARRY_WINDOW_BONUS_FRAMES, Sim, THIRD_LIGHT_CHAIN_WINDOW_FRAMES, THIRD_LIGHT_PIERCES_STEP,
    TIP_CRIT_RANGE_FRACTION, TORNADO_LIFE_FRAMES, TORNADO_PULL_SPEED_PX_S, TORNADO_RADIUS_PX,
    ULTRA_WIDE_ARC_SCALE, VOID_HOLE_LIFE_FRAMES, VOID_HOLE_RADIUS_PX, VOID_HOLE_SHOCK_FRAMES,
    VOID_HOLE_SHOCK_RADIUS_PX, push_event,
};

/// Draw one point `pos` toward `center` by at most `step` px, never overshooting
/// (used by the micro tornado pull).
fn pull_toward(pos: &mut Vec2, center: Vec2, radius: f32, step: f32) {
    let to_center = center - *pos;
    let dist = to_center.length();
    if dist > f32::EPSILON && dist <= radius {
        *pos += (to_center / dist) * step.min(dist);
    }
}

impl Sim {
    /// Advance lingering zones: delay -> active life -> expiry, ticking fire
    /// and iai damage and pulling with tornadoes. Two-pass because damage/pull need
    /// `&mut self` while the timers walk the entity map (spec §8.1: the acting
    /// zones are cloned into a reusable buffer, never allocated per frame).
    pub(crate) fn step_zones(&mut self, dt: f32) {
        let player_pos = self.player_pos();
        let mut acting = std::mem::take(&mut self.zone_action_buffer);
        acting.clear();
        let mut expired = std::mem::take(&mut self.key_buffer);
        expired.clear();

        // Pass 1: advance timers; clone zones that act this frame; collect expiring.
        let paused = self.enemy_tick_paused();
        for (key, ent) in self.entities.iter_mut() {
            let Entity::Zone(zone) = ent else {
                continue;
            };
            if paused && zone.owner == Side::Enemy {
                continue;
            }
            if !zone.active {
                zone.age += 1;
                if zone.age < zone.delay_frames {
                    continue; // still warming up
                }
                zone.active = true;
                zone.active_age = 0;
                // Fall through: the activation frame counts as `active_age = 0`.
            } else {
                zone.active_age += 1;
            }

            // Decide whether this zone acts this frame.
            let should_act = match zone.kind {
                ZoneKind::Fire | ZoneKind::Iai | ZoneKind::Icicle => {
                    if zone.tick_every == 0 {
                        // A `tick_every == 0` zone deals its damage exactly once.
                        if zone.fired {
                            false
                        } else {
                            zone.fired = true;
                            true
                        }
                    } else {
                        zone.active_age % zone.tick_every == 0
                    }
                }
                ZoneKind::Tornado | ZoneKind::VoidHole => true, // pulls every active frame
                ZoneKind::Shockwave => {
                    zone.radius_px += 24.0;
                    let hit = !zone.fired
                        && (zone.pos_xy.distance(player_pos) - zone.radius_px).abs() <= 24.0;
                    zone.fired |= hit;
                    hit
                }
                ZoneKind::IceField => false, // slows by presence; it never acts
            };
            if should_act {
                acting.push(zone.clone());
            }
            if zone.active_age >= zone.life_frames {
                expired.push(key);
            }
        }
        for key in expired.drain(..) {
            self.entities.remove(key);
        }

        // Pass 2: apply damage / pull from the cloned acting zones.
        for zone in acting.iter() {
            match zone.kind {
                ZoneKind::Fire | ZoneKind::Iai | ZoneKind::Icicle | ZoneKind::Shockwave => {
                    self.zone_damage(zone)
                }
                ZoneKind::Tornado => self.zone_pull(zone, dt),
                ZoneKind::VoidHole => self.zone_void_hole(zone, dt),
                ZoneKind::IceField => {} // the slow rides on presence in step_player
            }
        }
        self.zone_action_buffer = acting;
        self.key_buffer = expired;
    }

    /// A fire zone ticks damage to enemies inside its radius. The tick decision
    /// (cadence / one-shot) was already made in [`Sim::step_zones`], so a cloned
    /// zone only reaches here on frames it should hurt. Damage only: no hitstop,
    /// no hitstun, and never a combo hit. Dodge i-frames are immune; zone
    /// damage never registers a combo hit.
    fn zone_damage(&mut self, zone: &Zone) {
        for (_key, ent) in self.entities.iter_mut() {
            let Entity::Combatant(c) = ent else {
                continue;
            };
            if c.side == zone.owner || !c.is_alive() || zone.damage <= 0 {
                continue;
            }
            if zone.kind == ZoneKind::Shockwave
                || c.body.pos_xy.distance(zone.pos_xy) <= zone.radius_px
            {
                if crate::precision::evaded(c, &mut self.precision_frames, &mut self.events) {
                    continue;
                }
                c.hurt(zone.damage);
                // Base fix: zone damage on the player emits the same
                // `PlayerHurt` event a burn tick does.
                if c.side == Side::Player && zone.damage > 0 {
                    push_event(&mut self.events, EventKind::PlayerHurt, c.body.pos_xy);
                }
            }
        }
    }

    /// A micro tornado drags enemies and drops toward its centre (no damage).
    fn zone_pull(&mut self, zone: &Zone, dt: f32) {
        let center = zone.pos_xy;
        let step = TORNADO_PULL_SPEED_PX_S * dt;
        for (_key, ent) in self.entities.iter_mut() {
            match ent {
                Entity::Combatant(c) => {
                    if c.side != zone.owner && c.is_alive() && !c.fighter.is_invulnerable() {
                        pull_toward(&mut c.body.pos_xy, center, zone.radius_px, step);
                    }
                }
                Entity::Drop(d) => pull_toward(&mut d.pos_xy, center, zone.radius_px, step),
                _ => {}
            }
        }
    }

    /// Insert a lingering zone into the entity map. `pub(crate)` so the
    /// in-crate acceptance tests can place zones directly (frame-precise
    /// delay / tick / expiry setups) without driving a full swing; the
    /// production callers are the 壁咚 board ignition in `step_enemies` and
    /// [`Sim::spawn_micro_tornado`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_zone(
        &mut self,
        kind: ZoneKind,
        pos: Vec2,
        radius_px: f32,
        delay_frames: u16,
        life_frames: u16,
        damage: i32,
        tick_every: u16,
        owner: Side,
    ) -> EntityKey {
        self.entities.insert(Entity::Zone(Zone {
            kind,
            pos_xy: pos,
            radius_px,
            delay_frames,
            life_frames,
            damage,
            tick_every,
            age: 0,
            active: false,
            active_age: 0,
            fired: false,
            owner,
            electrocute: false,
        }))
    }

    /// `micro_tornado_pull_140px` (spec §6.2, 翠嵐雙脇差・吸聚): spawn the
    /// 140 px micro tornado that gathers enemies and drops at `pos` — at most
    /// one lives in the arena at a time; a connecting hit while one is alive
    /// adds nothing.
    pub(crate) fn spawn_micro_tornado(&mut self, pos: Vec2) {
        let alive = self
            .entities
            .iter()
            .any(|(_, ent)| matches!(ent, Entity::Zone(z) if z.kind == ZoneKind::Tornado));
        if alive {
            return;
        }
        self.spawn_zone(
            ZoneKind::Tornado,
            pos,
            TORNADO_RADIUS_PX,
            0,
            TORNADO_LIFE_FRAMES,
            0,
            0,
            Side::Player,
        );
    }

    /// `void_gravity_black_hole` (spec §6, 紫電虛空金碎棒): the heavy's active
    /// frames ending plants the void hole at `pos` — the slam point, not an
    /// impulse and not centred on the player. At most one lives in the arena
    /// at a time; a new heavy while one is alive adds nothing. No damage and
    /// no warm-up: it pulls (and with `electrocute_1.6s` shocks) for its whole
    /// [`VOID_HOLE_LIFE_FRAMES`]-frame life. The electrocute flag is captured
    /// into the zone at placement, so swapping weapons mid-life does not stop
    /// a placed hole's shock.
    pub(crate) fn spawn_void_hole(&mut self, pos: Vec2) {
        let alive = self
            .entities
            .iter()
            .any(|(_, ent)| matches!(ent, Entity::Zone(z) if z.kind == ZoneKind::VoidHole));
        if alive {
            return;
        }
        let key = self.spawn_zone(
            ZoneKind::VoidHole,
            pos,
            VOID_HOLE_RADIUS_PX,
            0,
            VOID_HOLE_LIFE_FRAMES,
            0,
            0,
            Side::Player,
        );
        // A placed hole keeps the electrocute flag it was placed with
        // (spec §6): swapping weapons mid-life must not stop its shock.
        if let Some(Entity::Zone(z)) = self.entities.get_mut(key) {
            z.electrocute = self.weapon_traits.electrocute_1_6s;
        }
    }

    /// The void hole drags every enemy inside toward its centre like the
    /// tornado — never drops, never the player, and no damage. With the
    /// `electrocute_1.6s` flag it was placed with (stored in the zone,
    /// [`Zone::electrocute`]) every enemy within [`VOID_HOLE_SHOCK_RADIUS_PX`]
    /// of the centre is kept shocked (`shock_frames` never below
    /// [`VOID_HOLE_SHOCK_FRAMES`] while inside), so the shock lasts the
    /// hole's life and ends when it does; without the flag the hole only
    /// pulls. Swapping weapons while the hole lives does not stop its shock —
    /// the flag is read from the zone, not from the equipped weapon. The slam
    /// point can sit outside the arena when the player faces a wall, so a
    /// pulled body is clamped back inside (spec §9).
    fn zone_void_hole(&mut self, zone: &Zone, dt: f32) {
        let center = zone.pos_xy;
        let step = TORNADO_PULL_SPEED_PX_S * dt;
        let electrocute = zone.electrocute;
        for (_key, ent) in self.entities.iter_mut() {
            let Entity::Combatant(c) = ent else {
                continue;
            };
            if c.side == zone.owner || !c.is_alive() {
                continue;
            }
            let dist = (c.body.pos_xy - center).length();
            if dist <= zone.radius_px {
                pull_toward(&mut c.body.pos_xy, center, zone.radius_px, step);
                let arena_min = Vec2::new(self.arena.min_x, self.arena.min_y);
                let arena_max = Vec2::new(self.arena.max_x, self.arena.max_y);
                c.body.pos_xy = c.body.pos_xy.clamp(arena_min, arena_max);
            }
            if electrocute && dist <= VOID_HOLE_SHOCK_RADIUS_PX {
                c.shock(VOID_HOLE_SHOCK_FRAMES);
            }
        }
    }

    /// `ultimate_yellow_dragon_5hit_iai` (spec §6, 黃龍斬墨): the 奧義
    /// finisher's first active frame plants five delayed iai zones on the
    /// nearest living enemies within [`IAI_RANGE_PX`]; fewer enemies cycle
    /// the list, and no enemy means no zones. A zone stays where the enemy
    /// stood at placement and deals [`IAI_DAMAGE_SCALE`] of the heavy
    /// damage exactly once when its delay ends.
    pub(crate) fn spawn_iai_zones(&mut self) {
        let origin = self.player_pos();
        // Reusable candidate buffer (spec §8.1): `(distance, enemy key)`,
        // sorted nearest-first; the stable sort keeps slotmap order on ties,
        // so the enemy→delay mapping is deterministic per seed.
        let mut candidates = std::mem::take(&mut self.iai_candidates);
        candidates.clear();
        for (key, ent) in self.entities.iter() {
            let Entity::Combatant(c) = ent else {
                continue;
            };
            if c.side == Side::Player || !c.is_alive() {
                continue;
            }
            let dist = (c.body.pos_xy - origin).length();
            if dist <= IAI_RANGE_PX {
                candidates.push((dist, key));
            }
        }
        if candidates.is_empty() {
            self.iai_candidates = candidates;
            return;
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        let damage = (self.weapon_heavy.damage as f32 * IAI_DAMAGE_SCALE).round() as i32;
        for (i, &delay) in IAI_DELAY_FRAMES.iter().enumerate() {
            let (_, key) = candidates[i % candidates.len()];
            // The zone stays where the enemy stood when it was placed.
            let Some(Entity::Combatant(c)) = self.entities.get(key) else {
                continue;
            };
            let pos = c.body.pos_xy;
            self.spawn_zone(
                ZoneKind::Iai,
                pos,
                IAI_RADIUS_PX,
                delay,
                IAI_ZONE_LIFE_FRAMES,
                damage,
                0, // one-shot: the delay end deals the damage exactly once
                Side::Player,
            );
        }
        self.iai_candidates = candidates;
    }

    /// Tick combatant statuses (spec §6): burn deals [`BURN_DAMAGE`] every
    /// [`BURN_TICK_FRAMES`] while active; shock counts down and cancels an
    /// in-progress swing into hitstun. Runs before `step_player`/`step_enemies`
    /// so a shocked unit is gated this same frame.
    pub(crate) fn step_statuses(&mut self) {
        for (_key, ent) in self.entities.iter_mut() {
            let Entity::Combatant(c) = ent else {
                continue;
            };
            if c.fighter.is_dead() {
                continue;
            }
            // 燃焼 burn: reload the cadence each time it fires.
            if c.burn_frames > 0 {
                c.burn_cd = c.burn_cd.saturating_sub(1);
                if c.burn_cd == 0 {
                    c.hurt(c.burn_damage(BURN_DAMAGE));
                    c.burn_cd = BURN_TICK_FRAMES;
                    if c.side == Side::Player {
                        push_event(&mut self.events, EventKind::PlayerHurt, c.body.pos_xy);
                    }
                }
                c.burn_frames -= 1;
            }
            // 麻痺 shock: count down; a committed swing is cancelled into hitstun.
            if c.shock_frames > 0 {
                c.shock_frames -= 1;
                if c.fighter.current_frame_data().is_some() {
                    c.fighter.enter_hitstun(MELEE_HITSTUN_FRAMES);
                    c.body.in_hitstun = true;
                }
            }
        }
    }

    // -- weapon traits (spec §6) -------------------------------------------

    /// `parry_window_plus_2f` (spec §6.1, katana): +2 frames on the perfect
    /// parry window; the tail widens from the same bonus.
    pub(crate) fn parry_bonus_frames(&self) -> u16 {
        if self.weapon_traits.parry_window_plus_2f {
            PARRY_WINDOW_BONUS_FRAMES
        } else {
            0
        }
    }

    /// `ultra_wide_arc` (spec §6, odachi): player melee hitbox radius ×1.25
    /// (manual: none; ours); every other swing keeps the base circle.
    pub(crate) fn ultra_wide_arc_scale(&self, atk_side: Side) -> f32 {
        if atk_side == Side::Player && self.weapon_traits.ultra_wide_arc {
            ULTRA_WIDE_ARC_SCALE
        } else {
            1.0
        }
    }

    /// True when `fd` is the player's heavy swing (frame-data equality; the
    /// identical defensive fallback pair never matches a light).
    pub(crate) fn is_player_heavy(&self, fd: &FrameData, atk_side: Side) -> bool {
        atk_side == Side::Player && fd == &self.weapon_heavy && fd != &self.weapon_light
    }

    /// `heavy_forces_wall_bounce` (spec §6, odachi): a connecting heavy
    /// throws the target at ≥ [`HEAVY_WALL_BOUNCE_SPEED_PX_S`] so 壁咚 fires.
    pub(crate) fn forces_wall_bounce(&self, fd: &FrameData, atk_side: Side) -> bool {
        self.is_player_heavy(fd, atk_side) && self.weapon_traits.heavy_forces_wall_bounce
    }

    /// `breaks_super_armor` (spec §6, odachi): a connecting heavy ignores the
    /// target's super-armour entirely (full damage, hitstun, guard break).
    pub(crate) fn breaks_super_armor(&self, fd: &FrameData, atk_side: Side) -> bool {
        self.is_player_heavy(fd, atk_side) && self.weapon_traits.breaks_super_armor
    }

    /// `tip_30pct_crit_plus_35` (spec §6.1, yari): a connecting player hit
    /// landing at least [`TIP_CRIT_RANGE_FRACTION`] of the weapon's reach from
    /// the attacker is a far-tip hit — the crit.
    pub(crate) fn tip_crit(&self, fd: &FrameData, atk_side: Side, distance_px: f32) -> bool {
        atk_side == Side::Player
            && self.weapon_traits.tip_30pct_crit_plus_35
            && distance_px >= fd.hitbox_extent.x * TIP_CRIT_RANGE_FRACTION
    }

    /// `chain_hammer_pulls` (spec §6, kusarigama): a connecting player heavy
    /// pulls the target toward the attacker instead of pushing it away.
    pub(crate) fn chain_hammer_pulls(&self, fd: &FrameData, atk_side: Side) -> bool {
        self.is_player_heavy(fd, atk_side) && self.weapon_traits.chain_hammer_pulls
    }

    /// `drags_airborne_enemies` (spec §6, kusarigama): a connecting player
    /// heavy on a target above [`DRAG_SLAM_MIN_Z_PX`] slams it to the ground.
    pub(crate) fn drags_airborne_enemies(
        &self,
        fd: &FrameData,
        atk_side: Side,
        target_z_px: f32,
    ) -> bool {
        self.is_player_heavy(fd, atk_side)
            && self.weapon_traits.drags_airborne_enemies
            && target_z_px > DRAG_SLAM_MIN_Z_PX
    }
}

/// `third_light_pierces` (spec §6, katana): track the light chain and latch
/// the third-light dash; a long natural gap restarts the chain at 1.
pub(crate) fn begin_light_swing(
    light_chain: &mut u8,
    light_swing_end: &mut u32,
    third_light_dash: &mut bool,
    frame: u32,
    replaced: bool,
    has_trait: bool,
) {
    let chained = *light_chain > 0
        && (replaced
            || (*light_swing_end != 0
                && frame.saturating_sub(*light_swing_end) <= THIRD_LIGHT_CHAIN_WINDOW_FRAMES));
    // Past the third light the chain wraps to 1: lights 3, 6, 9 … dash.
    *light_chain = if chained && *light_chain < THIRD_LIGHT_PIERCES_STEP {
        light_chain.saturating_add(1)
    } else {
        1
    };
    if replaced {
        *light_swing_end = frame;
    }
    *third_light_dash = has_trait && *light_chain == THIRD_LIGHT_PIERCES_STEP;
}

/// 奧義 latch (spec §1): a heavy swing started on a full gauge (>= 1.0) is
/// the finisher — the gauge is spent exactly once, at the swing's start, and
/// the latch marks the swing until it ends or is interrupted. Any other
/// swing start clears the latch. Returns true when the swing is the finisher.
pub(crate) fn begin_finisher_swing(special_gauge: &mut f32, finisher: &mut bool) -> bool {
    if *special_gauge >= 1.0 {
        *special_gauge = 0.0;
        *finisher = true;
        true
    } else {
        *finisher = false;
        false
    }
}

#[cfg(test)]
mod tests {
    mod dodge_chain;
    mod precision;

    use super::*;
    use crate::{
        Action, HOVER_CLIMB_SPEED_PX_S, PlayerInput, ProjectileKind, SHAKE_CRIT_DECAY,
        SHAKE_CRIT_PX, SHAKE_LIGHT_HIT_DECAY, SHAKE_LIGHT_HIT_PX, Sim, ZoneLabel,
        enemy_melee_frame_data,
    };
    use jh_core::EntityKey;
    use jh_core::constants::FIXED_DT_SEC;
    use jh_core::rng::RunSeed;
    use std::path::PathBuf;

    fn sim(seed: u64) -> Sim {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data");
        Sim::new(
            jh_core::loader::load_content(&dir).expect("shipped content must load + validate"),
            RunSeed(seed),
        )
    }

    fn hp_of(sim: &Sim, key: EntityKey) -> i32 {
        match sim.entities.get(key) {
            Some(Entity::Combatant(c)) => c.hp,
            _ => unreachable!("the spawned combatant must be in the map"),
        }
    }

    fn zone_count(sim: &Sim) -> usize {
        sim.entities
            .iter()
            .filter(|(_, e)| matches!(e, Entity::Zone(_)))
            .count()
    }

    /// Live void holes on the field (`void_gravity_black_hole`: at most one).
    fn hole_count(sim: &Sim) -> usize {
        sim.entities
            .iter()
            .filter(|(_, e)| matches!(e, Entity::Zone(z) if z.kind == ZoneKind::VoidHole))
            .count()
    }

    /// Centre of the live void hole — the heavy's slam point — if any.
    fn hole_pos(sim: &Sim) -> Option<Vec2> {
        sim.entities.iter().find_map(|(_, e)| match e {
            Entity::Zone(z) if z.kind == ZoneKind::VoidHole => Some(z.pos_xy),
            _ => None,
        })
    }

    /// The shipped `red_oni` (hp 560, mass 3.0) — the tests' standard dummy.
    fn red_oni(sim: &Sim) -> usize {
        sim.content
            .enemies
            .iter()
            .position(|e| e.id == "red_oni")
            .expect("red_oni must ship")
    }

    /// Live golden-dragon bolts on the field (spec §6, ult third-light pierce).
    fn dragon_count(sim: &Sim) -> usize {
        sim.entities
            .iter()
            .filter(|(_, e)| matches!(e, Entity::Projectile(p) if p.kind == ProjectileKind::Dragon))
            .count()
    }

    /// Zone lifecycle (spec §6): the delay is harmless warm-up, then the fire
    /// zone ticks on its cadence and expires after `life_frames`. Zone damage
    /// never registers a combo hit.
    #[test]
    fn zone_warms_up_ticks_and_expires() {
        let mut sim = sim(1);
        let enemy = sim.spawn_enemy(0, Vec2::new(200.0, 0.0));
        let hp0 = hp_of(&sim, enemy);
        // Delay 10, life 60, one tick every 30 frames: acts on frames 10, 40, 70.
        sim.spawn_zone(
            ZoneKind::Fire,
            Vec2::new(200.0, 0.0),
            60.0,
            10,
            60,
            5,
            30,
            Side::Player,
        );

        for _ in 0..9 {
            sim.step_zones(FIXED_DT_SEC);
        }
        assert_eq!(
            hp_of(&sim, enemy),
            hp0,
            "the warm-up delay must be harmless"
        );

        sim.step_zones(FIXED_DT_SEC); // frame 10: the activation frame ticks
        assert_eq!(hp_of(&sim, enemy), hp0 - 5);

        for _ in 0..29 {
            sim.step_zones(FIXED_DT_SEC);
        }
        assert_eq!(hp_of(&sim, enemy), hp0 - 5, "no damage between ticks");

        sim.step_zones(FIXED_DT_SEC); // frame 40: the cadence ticks again
        assert_eq!(hp_of(&sim, enemy), hp0 - 10);

        for _ in 0..29 {
            sim.step_zones(FIXED_DT_SEC);
        }
        assert_eq!(hp_of(&sim, enemy), hp0 - 10);

        sim.step_zones(FIXED_DT_SEC); // frame 70: final tick, then expiry
        assert_eq!(hp_of(&sim, enemy), hp0 - 15);
        assert_eq!(
            zone_count(&sim),
            0,
            "the zone must expire after life_frames"
        );
        assert_eq!(sim.combo.hits(), 0, "zone damage is never a combo hit");
    }

    /// A `tick_every == 0` zone deals its damage exactly once when the delay
    /// ends, then keeps living out its life harmlessly.
    #[test]
    fn zone_tick_every_zero_hits_once() {
        let mut sim = sim(2);
        let enemy = sim.spawn_enemy(0, Vec2::new(200.0, 0.0));
        let hp0 = hp_of(&sim, enemy);
        sim.spawn_zone(
            ZoneKind::Fire,
            Vec2::new(200.0, 0.0),
            60.0,
            5,
            40,
            7,
            0,
            Side::Player,
        );

        for _ in 0..4 {
            sim.step_zones(FIXED_DT_SEC);
        }
        assert_eq!(hp_of(&sim, enemy), hp0, "delay frames are harmless");
        sim.step_zones(FIXED_DT_SEC); // frame 5: single damage
        assert_eq!(hp_of(&sim, enemy), hp0 - 7);
        for _ in 0..40 {
            sim.step_zones(FIXED_DT_SEC);
        }
        assert_eq!(hp_of(&sim, enemy), hp0 - 7, "no repeat damage");
        assert_eq!(zone_count(&sim), 0, "expired after life_frames");
    }

    /// Spec §5.1/§6: dodge i-frames make a combatant immune to zone damage,
    /// but statuses keep ticking through the i-frames.
    #[test]
    fn dodge_iframes_block_zone_damage_but_not_statuses() {
        let mut sim = sim(3);
        let player = sim.player_key;
        {
            let c = match sim.entities.get_mut(player) {
                Some(Entity::Combatant(c)) => c,
                _ => unreachable!("the player must be in the map"),
            };
            c.body.pos_xy = Vec2::new(0.0, 0.0);
            c.fighter.begin_dodge();
        }

        sim.spawn_zone(
            ZoneKind::Fire,
            Vec2::new(0.0, 0.0),
            80.0,
            1,
            60,
            5,
            0,
            Side::Enemy,
        );
        sim.step_statuses();
        let hp0 = match sim.entities.get(player) {
            Some(Entity::Combatant(c)) => c.hp,
            _ => unreachable!("the player must be in the map"),
        };
        sim.step_zones(FIXED_DT_SEC); // delay 1 -> activation frame ticks
        let hp1 = match sim.entities.get(player) {
            Some(Entity::Combatant(c)) => c.hp,
            _ => unreachable!("the player must be in the map"),
        };
        assert_eq!(hp1, hp0, "dodge i-frames must block zone damage");

        // Statuses persist through the i-frames: the burn tick lands anyway.
        {
            let c = match sim.entities.get_mut(player) {
                Some(Entity::Combatant(c)) => c,
                _ => unreachable!("the player must be in the map"),
            };
            c.ignite(60);
        }
        for _ in 0..BURN_TICK_FRAMES as i32 {
            sim.step_statuses();
        }
        let hp2 = match sim.entities.get(player) {
            Some(Entity::Combatant(c)) => c.hp,
            _ => unreachable!("the player must be in the map"),
        };
        assert_eq!(
            hp2,
            hp1 - BURN_DAMAGE,
            "burn must tick through dodge i-frames"
        );
    }

    /// Burn (spec §6): a fresh ignite reloads the cadence — the first tick
    /// lands `BURN_TICK_FRAMES` frames later, then every `BURN_TICK_FRAMES`.
    #[test]
    fn burn_ticks_on_cadence() {
        let mut sim = sim(4);
        let enemy = sim.spawn_enemy(0, Vec2::new(200.0, 0.0));
        let hp0 = hp_of(&sim, enemy);
        {
            let c = match sim.entities.get_mut(enemy) {
                Some(Entity::Combatant(c)) => c,
                _ => unreachable!("the spawned enemy must be in the map"),
            };
            c.ignite(60);
        }

        for _ in 0..29 {
            sim.step_statuses();
        }
        assert_eq!(
            hp_of(&sim, enemy),
            hp0,
            "no damage before the cadence fires"
        );
        sim.step_statuses(); // 30th tick: first burn damage
        assert_eq!(hp_of(&sim, enemy), hp0 - BURN_DAMAGE);
        for _ in 0..29 {
            sim.step_statuses();
        }
        assert_eq!(hp_of(&sim, enemy), hp0 - BURN_DAMAGE);
        sim.step_statuses();
        assert_eq!(hp_of(&sim, enemy), hp0 - 2 * BURN_DAMAGE);
    }

    /// A burn that kills the enemy still lets `reap_dead` drop its loot.
    #[test]
    fn burn_kill_reaps_drops() {
        let mut sim = sim(5);
        let enemy = sim.spawn_enemy(0, Vec2::new(200.0, 0.0));
        {
            let c = match sim.entities.get_mut(enemy) {
                Some(Entity::Combatant(c)) => c,
                _ => unreachable!("the spawned enemy must be in the map"),
            };
            c.hp = 1;
            c.ignite(60);
        }
        for _ in 0..BURN_TICK_FRAMES as i32 + 1 {
            sim.step_statuses();
        }
        sim.reap_dead();
        assert!(
            sim.entities.get(enemy).is_none(),
            "the burnt enemy must be reaped"
        );
        assert!(
            sim.entities
                .iter()
                .any(|(_, e)| matches!(e, Entity::Drop(_))),
            "death must leave drops behind"
        );
    }

    /// Shock (spec §6): an in-progress swing is cancelled into hitstun, and
    /// the brain is not stepped while the combatant is shocked — no further
    /// attacks begin.
    #[test]
    fn shock_cancels_swing_and_gates_the_brain() {
        let mut sim = sim(6);
        let enemy = sim.spawn_enemy(0, Vec2::new(100.0, 0.0));
        // Drive the brain to the swing frame (telegraph 26 + 1).
        for _ in 0..28 {
            sim.step_enemies(FIXED_DT_SEC);
        }
        let mid_swing = {
            let c = match sim.entities.get(enemy) {
                Some(Entity::Combatant(c)) => c,
                _ => unreachable!("the spawned enemy must be in the map"),
            };
            c.fighter.current_frame_data().is_some()
        };
        assert!(mid_swing, "the enemy must have begun its swing");

        {
            let c = match sim.entities.get_mut(enemy) {
                Some(Entity::Combatant(c)) => c,
                _ => unreachable!("the spawned enemy must be in the map"),
            };
            c.shock(60);
        }
        sim.step_statuses(); // cancels the in-progress swing into hitstun
        {
            let c = match sim.entities.get(enemy) {
                Some(Entity::Combatant(c)) => c,
                _ => unreachable!("the spawned enemy must be in the map"),
            };
            assert!(
                c.fighter.in_hitstun(),
                "the shock must cancel the swing into hitstun"
            );
        }
        let swing_count_before = sim
            .events
            .iter()
            .filter(|e| e.kind == EventKind::Swing)
            .count();
        for _ in 0..40 {
            sim.step_statuses();
            sim.step_enemies(FIXED_DT_SEC);
        }
        let swing_count_after = sim
            .events
            .iter()
            .filter(|e| e.kind == EventKind::Swing)
            .count();
        assert_eq!(
            swing_count_before, swing_count_after,
            "a shocked combatant must not begin a new swing"
        );
    }

    /// Base fix: `ZoneSnapshot.delay_frames` / `life_frames` report the
    /// REMAINING frames — warm-up counts down, then life counts down.
    #[test]
    fn zone_snapshot_reports_remaining_frames() {
        let mut sim = sim(1);
        sim.spawn_zone(
            ZoneKind::Fire,
            Vec2::new(200.0, 0.0),
            60.0,
            10,
            60,
            0,
            0,
            Side::Player,
        );
        let remaining = |sim: &Sim| {
            let snap = sim.snapshot();
            let z = snap
                .zones
                .iter()
                .find(|z| z.world_pos == Vec2::new(200.0, 0.0))
                .expect("the spawned zone must appear in the snapshot");
            (z.delay_frames, z.life_frames, z.active)
        };
        assert_eq!(
            remaining(&sim),
            (10, 60, false),
            "a fresh zone reports its full delay and life"
        );
        for _ in 0..4 {
            sim.step_zones(FIXED_DT_SEC);
        }
        assert_eq!(
            remaining(&sim),
            (6, 60, false),
            "the warm-up delay counts down while inactive"
        );
        for _ in 0..6 {
            sim.step_zones(FIXED_DT_SEC);
        }
        assert_eq!(
            remaining(&sim),
            (0, 60, true),
            "the activation frame zeroes the delay and starts the life at full"
        );
        for _ in 0..12 {
            sim.step_zones(FIXED_DT_SEC);
        }
        assert_eq!(
            remaining(&sim),
            (0, 48, true),
            "the life counts down once active"
        );
    }

    /// Base fix: a zone that damages the player emits `PlayerHurt`, the same
    /// event a burn tick emits — the HUD feed must not miss zone damage.
    #[test]
    fn zone_damage_on_the_player_emits_player_hurt() {
        let mut sim = sim(1);
        let player = sim.player_key;
        let hp0 = hp_of(&sim, player);
        assert_eq!(
            match sim.entities.get(player) {
                Some(Entity::Combatant(c)) => c.body.pos_xy,
                _ => unreachable!("the player must be in the map"),
            },
            Vec2::ZERO,
            "the test relies on the player spawning at the origin"
        );
        // Enemy-owned fire zone right on the player: delay 1, then it ticks.
        sim.spawn_zone(ZoneKind::Fire, Vec2::ZERO, 80.0, 1, 60, 5, 30, Side::Enemy);
        sim.step_zones(FIXED_DT_SEC);
        assert_eq!(
            hp_of(&sim, player),
            hp0 - 5,
            "the zone must hurt the player"
        );
        assert_eq!(
            sim.events
                .iter()
                .filter(|e| e.kind == EventKind::PlayerHurt)
                .count(),
            1,
            "zone damage on the player must emit exactly one PlayerHurt"
        );
    }

    // -- weapon traits (spec §6) -------------------------------------------

    /// `parry_window_plus_2f`: frame 8 is perfect with the trait (damage negated,
    /// no hitstun), a tail without; the tail hides under the parry heal.
    #[test]
    fn parry_window_plus_2f_makes_frame_eight_perfect() {
        let land_on_frame_8 = |sim: &mut Sim| {
            let bonus = sim.parry_bonus_frames();
            let player = sim.player_mut().expect("the player must exist");
            player.fighter.parry_bonus_frames = bonus;
            player.fighter.action = Action::Parry { elapsed: 8 };
            let melee = sim
                .content
                .enemies
                .iter()
                .position(|e| !e.behavior.ranged)
                .expect("a melee enemy must ship");
            let enemy = sim.spawn_enemy(melee, Vec2::new(50.0, 0.0));
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
                c.facing = Vec2::NEG_X;
                assert!(c.fighter.begin_attack(enemy_melee_frame_data()));
            }
            sim.resolve_melee();
            enemy
        };

        let mut on = sim(1);
        let enemy = land_on_frame_8(&mut on);
        let player = on.player().expect("the player must exist");
        assert_eq!(player.hp, player.max_hp, "frame 8 must parry perfectly");
        assert!(
            !player.fighter.in_hitstun(),
            "a perfect parry must not hitstun the parrier"
        );
        assert_eq!(
            player.last_hit_damage, 0,
            "a perfect parry negates the hit's damage"
        );
        assert!(
            match on.entities.get(enemy) {
                Some(Entity::Combatant(c)) => c.fighter.in_hitstun(),
                _ => unreachable!("the enemy must stay in the map"),
            },
            "the perfect parry must stagger the attacker — proving the hit landed"
        );

        let mut off = sim(1);
        off.weapon_traits.parry_window_plus_2f = false;
        land_on_frame_8(&mut off);
        let player = off.player().expect("the player must exist");
        assert!(
            player.last_hit_damage > 0,
            "frame 8 must land as a tail, not a perfect parry"
        );
        assert!(
            player.fighter.in_hitstun(),
            "a tail parry still hitstuns the parrier"
        );
    }

    /// `third_light_pierces`: lights 1-2 root the player; lights 3 and 6
    /// dash 140 px (chain wrap), each ending past an enemy standing straight
    /// ahead at the 84 px pushbox edge.
    #[test]
    fn third_light_pierces_dashes_on_lights_three_and_six() {
        // red_oni: mass 3.0 — a light's knockback drifts it only ~10 px.
        let oni = |sim: &Sim| {
            sim.content
                .enemies
                .iter()
                .position(|e| e.id == "red_oni")
                .expect("red_oni must ship")
        };
        // Katana light = 5+3+8 frames: press on each natural end frame.
        let press = |frame: u32| PlayerInput {
            light: matches!(frame, 1 | 17 | 33 | 49 | 65 | 81),
            ..PlayerInput::none()
        };

        {
            let mut sim = sim(7);
            // Spawned straight ahead, exactly on the 84x90 player pushbox edge
            // (|dx| == 84, so the box never ejects it): lights 1-2 hit and
            // drift it ~10 px each, and light 3's dash hits it mid-lane —
            // hitstop freezes the target only, the dash runs on — yet the
            // 140 px dash still ends past the drifting enemy.
            let enemy = sim.spawn_enemy(oni(&sim), Vec2::new(84.0, 0.0));
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
                c.brain = None; // never acts; only knockback drift moves it
            }
            let px = |s: &Sim| s.player().expect("the player must exist").body.pos_xy.x;
            let ex = |s: &Sim| match s.entities.get(enemy) {
                Some(Entity::Combatant(c)) => c.body.pos_xy.x,
                _ => unreachable!("the enemy must stay in the map"),
            };
            for frame in 1..=88u32 {
                sim.tick(&press(frame));
                match frame {
                    8 | 24 => assert_eq!(px(&sim), 0.0, "lights 1-2 must not move the player"),
                    40 => {
                        assert!(
                            (px(&sim) - 140.0).abs() < 0.05,
                            "light 3 dashes 140 px (2800 px/s × 3 active frames)"
                        );
                        assert!(px(&sim) > ex(&sim), "light 3 must end past the enemy");
                    }
                    56 | 72 => assert!(
                        (px(&sim) - 140.0).abs() < 0.05,
                        "lights 4-5 must not dash (the chain wrapped at 3)"
                    ),
                    88 => {
                        assert!(
                            (px(&sim) - 280.0).abs() < 0.05,
                            "light 6 dashes again (two wraps = 280 px)"
                        );
                        assert!(px(&sim) > ex(&sim), "light 6 must end past the enemy");
                    }
                    _ => {}
                }
            }
        }

        // Arena edge: the same dashes press into the wall and must not escape.
        let mut sim = sim(8);
        let decoy = sim.spawn_enemy(oni(&sim), Vec2::new(-900.0, 0.0));
        if let Some(Entity::Combatant(c)) = sim.entities.get_mut(decoy) {
            c.brain = None;
        }
        if let Some(p) = sim.player_mut() {
            p.body.pos_xy = Vec2::new(955.0, 0.0);
        }
        for frame in 1..=88u32 {
            sim.tick(&press(frame));
        }
        let player = sim.player().expect("the player must exist");
        assert!(
            player.body.pos_xy.x <= sim.arena.max_x,
            "dashing into the wall must never escape the arena"
        );
        assert!(
            (player.body.pos_xy.x - sim.arena.max_x).abs() < 0.05,
            "the wall must stop the dash exactly at the arena edge"
        );
    }

    /// `ultra_wide_arc`: the hitbox circle grows ×1.25, reaching a target
    /// just outside the base reach — and only with the trait.
    #[test]
    fn ultra_wide_arc_reaches_just_past_the_base_circle() {
        // Katana light reach is 172.5 px (circle + enemy radius); ×1.25 → 194.
        let swing = |sim: &mut Sim| {
            let melee = sim
                .content
                .enemies
                .iter()
                .position(|e| !e.behavior.ranged)
                .expect("a melee enemy must ship");
            let enemy = sim.spawn_enemy(melee, Vec2::new(185.0, 0.0));
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
                c.brain = None;
            }
            let hp0 = hp_of(sim, enemy);
            for frame in 1..=8u32 {
                sim.tick(&PlayerInput {
                    light: frame == 1,
                    ..PlayerInput::none()
                });
            }
            (hp0, hp_of(sim, enemy))
        };

        let mut off = sim(1);
        off.weapon_traits.ultra_wide_arc = false;
        let (hp0, hp) = swing(&mut off);
        assert_eq!(hp, hp0, "185 px sits outside the base hitbox circle");

        let mut on = sim(1);
        on.weapon_traits.ultra_wide_arc = true;
        let (hp0, hp) = swing(&mut on);
        assert_eq!(hp, hp0 - 18, "×1.25 reach lands the 185 px target");
    }

    /// `heavy_forces_wall_bounce`: a connecting heavy throws the target at
    /// ≥ 620 px/s; without the trait the same heavy throws at 280.
    #[test]
    fn heavy_forces_wall_bounce_throws_at_the_wall_rule_speed() {
        let throw_with = |trait_on: bool| {
            let mut sim = sim(1);
            sim.weapon_traits.heavy_forces_wall_bounce = trait_on;
            let melee = sim
                .content
                .enemies
                .iter()
                .position(|e| !e.behavior.ranged)
                .expect("a melee enemy must ship");
            let enemy = sim.spawn_enemy(melee, Vec2::new(30.0, 0.0));
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
                c.brain = None;
            }
            for frame in 1..=12u32 {
                sim.tick(&PlayerInput {
                    heavy: frame == 1,
                    ..PlayerInput::none()
                });
            }
            match sim.entities.get(enemy) {
                Some(Entity::Combatant(c)) => c.body.vel_xy.length(),
                _ => unreachable!("the enemy must stay in the map"),
            }
        };
        assert!(
            throw_with(true) >= 620.0,
            "the trait guarantees the 620 px/s wall-bounce throw"
        );
        assert!(
            throw_with(false) < 620.0,
            "without the trait the heavy throws at the 280 px/s base"
        );
    }

    /// Super armour: an armoured target halves melee damage and skips
    /// hitstun; `breaks_super_armor` (heavy) ignores both.
    #[test]
    fn super_armour_halves_damage_until_the_heavy_breaks_it() {
        let hit_with = |trait_on: bool| {
            let mut sim = sim(1);
            sim.weapon_traits.breaks_super_armor = trait_on;
            let melee = sim
                .content
                .enemies
                .iter()
                .position(|e| !e.behavior.ranged)
                .expect("a melee enemy must ship");
            let enemy = sim.spawn_enemy(melee, Vec2::new(30.0, 0.0));
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
                c.brain = None;
                c.armored = true;
            }
            let hp0 = hp_of(&sim, enemy);
            for frame in 1..=12u32 {
                sim.tick(&PlayerInput {
                    heavy: frame == 1,
                    ..PlayerInput::none()
                });
            }
            let stunned = match sim.entities.get(enemy) {
                Some(Entity::Combatant(c)) => c.fighter.in_hitstun(),
                _ => unreachable!("the enemy must stay in the map"),
            };
            (hp0, hp_of(&sim, enemy), stunned)
        };
        let (hp0, hp, stunned) = hit_with(false);
        assert_eq!(hp, hp0 - 17, "super armour halves the 34-damage heavy");
        assert!(!stunned, "super armour skips melee hitstun");
        let (hp0, hp, stunned) = hit_with(true);
        assert_eq!(hp, hp0 - 34, "breaks_super_armor lands full damage");
        assert!(stunned, "breaks_super_armor restores hitstun");
    }

    /// `tip_30pct_crit_plus_35` (spec §6.1, yari): a connecting hit at the
    /// far tip (≥ 70% of the 220 px reach = 154 px) crits — 21 → 28 damage,
    /// the 9-frame crit hitstop and the 12 px crit shake. Mid-reach hits and
    /// the trait off do not crit.
    #[test]
    fn tip_crit_needs_the_far_tip_and_the_trait() {
        // Yari light: 6+4+9 frames, 21 damage, 220 px reach, 4 frames hitstop.
        let swing = |trait_on: bool, enemy_x: f32| {
            let mut sim = sim(1);
            assert!(sim.equip("yari_cross"), "yari_cross must equip");
            sim.weapon_traits.tip_30pct_crit_plus_35 = trait_on;
            let spear = sim
                .content
                .enemies
                .iter()
                .position(|e| e.id == "ashigaru_spear")
                .expect("ashigaru_spear must ship");
            let enemy = sim.spawn_enemy(spear, Vec2::new(enemy_x, 0.0));
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
                c.brain = None;
            }
            let fd = sim.weapon_light;
            {
                let p = sim.player_mut().expect("the player must exist");
                p.facing = Vec2::X;
                p.fighter.begin_attack(fd);
                // Walk the swing through startup so the hitbox is live.
                for _ in 0..fd.startup_frames {
                    p.fighter.tick();
                }
            }
            let hp0 = hp_of(&sim, enemy);
            sim.resolve_melee();
            let (dmg, frozen) = match sim.entities.get(enemy) {
                Some(Entity::Combatant(c)) => (hp0 - c.hp, c.hitstop.frames_remaining()),
                _ => unreachable!("the enemy must stay in the map"),
            };
            (dmg, frozen, sim.shake.length(), sim.shake_decay)
        };

        // Far tip (180 px ≥ 154): the crit tier — +35% damage (21 → 28),
        // 9-frame hitstop, 12 px / 0.72 shake.
        let (dmg, frozen, shake, decay) = swing(true, 180.0);
        assert_eq!(dmg, 28, "the tip crit scales 21 damage by ×1.35");
        assert_eq!(frozen, 9, "the crit hitstop is 9 frames");
        assert!(
            (shake - SHAKE_CRIT_PX).abs() < 1e-3,
            "the crit shakes at the 12 px tier, got {shake}"
        );
        assert_eq!(decay, SHAKE_CRIT_DECAY, "the crit shake decays at 0.72");

        // Mid reach (100 px < 154): the swing still connects, but no crit —
        // base damage, the swing's own 4-frame hitstop and the light shake.
        let (dmg, frozen, shake, decay) = swing(true, 100.0);
        assert_eq!(dmg, 21, "a mid-reach hit is not a tip crit");
        assert_eq!(frozen, 4, "a non-crit hit keeps the swing's hitstop");
        assert!(
            (shake - SHAKE_LIGHT_HIT_PX).abs() < 1e-3,
            "a non-crit hit keeps the light shake tier, got {shake}"
        );
        assert_eq!(decay, SHAKE_LIGHT_HIT_DECAY);

        // The far tip without the trait: no crit.
        let (dmg, frozen, shake, _) = swing(false, 180.0);
        assert_eq!(dmg, 21, "without the trait the tip does not crit");
        assert_eq!(frozen, 4);
        assert!((shake - SHAKE_LIGHT_HIT_PX).abs() < 1e-3);
    }

    /// `chain_hammer_pulls` (spec §6, kusarigama): the heavy's connecting hit
    /// pulls the target toward the player; without the trait the same heavy
    /// pushes it away.
    #[test]
    fn chain_hammer_heavy_pulls_instead_of_pushing() {
        let knockback_x = |trait_on: bool| {
            let mut sim = sim(1);
            assert!(sim.equip("kusarigama_std"), "kusarigama_std must equip");
            sim.weapon_traits.chain_hammer_pulls = trait_on;
            let spear = sim
                .content
                .enemies
                .iter()
                .position(|e| e.id == "ashigaru_spear")
                .expect("ashigaru_spear must ship");
            let enemy = sim.spawn_enemy(spear, Vec2::new(30.0, 0.0));
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
                c.brain = None;
            }
            // Kusarigama heavy: 12 startup → the hit lands on frame 13.
            let hp0 = hp_of(&sim, enemy);
            for frame in 1..=16u32 {
                sim.tick(&PlayerInput {
                    heavy: frame == 1,
                    ..PlayerInput::none()
                });
            }
            match sim.entities.get(enemy) {
                Some(Entity::Combatant(c)) => {
                    assert!(c.hp < hp0, "the heavy must connect for the pull to be real");
                    c.body.vel_xy.x
                }
                _ => unreachable!("the enemy must stay in the map"),
            }
        };
        assert!(
            knockback_x(true) < -100.0,
            "the trait pulls the target toward the player"
        );
        assert!(
            knockback_x(false) > 100.0,
            "without the trait the heavy pushes the target away"
        );
    }

    /// The index of the first enemy with `id` in the shipped content.
    fn enemy_index(sim: &Sim, id: &str) -> usize {
        sim.content
            .enemies
            .iter()
            .position(|e| e.id == id)
            .unwrap_or_else(|| panic!("{id} must ship"))
    }

    /// Spawn a crow tengu (hover 110 px, spec §7) at `pos` with no brain —
    /// it holds its hover and never acts — and return its key.
    fn spawn_hovering_tengu(sim: &mut Sim, pos: Vec2) -> EntityKey {
        let idx = enemy_index(sim, "crow_tengu");
        let key = sim.spawn_enemy(idx, pos);
        if let Some(Entity::Combatant(c)) = sim.entities.get_mut(key) {
            c.brain = None;
        }
        key
    }

    /// `drags_airborne_enemies` (spec §6, kusarigama): the heavy slams the
    /// hovering crow tengu (110 px, spec §7) to the ground for a guard-break
    /// stun; the body stays pinned at 0 while stunned, then the hover climb
    /// carries it back to 110 px at most HOVER_CLIMB_SPEED_PX_S per frame —
    /// no snap. Without the trait there is no slam: the tengu falls under
    /// gravity through its hitstun and the same climb restores its hover.
    #[test]
    fn drags_airborne_enemies_slams_then_climbs_back() {
        // Returns (slam frame, stunned at slam, frames pinned at 0 while
        // stunned, mid-climb frames, min z while stunned, final z, saw stun).
        let observe = |trait_on: bool| {
            let mut sim = sim(1);
            assert!(sim.equip("kusarigama_std"), "kusarigama_std must equip");
            sim.weapon_traits.drags_airborne_enemies = trait_on;
            let enemy = spawn_hovering_tengu(&mut sim, Vec2::new(60.0, 0.0));
            let climb_eps = HOVER_CLIMB_SPEED_PX_S * FIXED_DT_SEC + 0.01;
            let mut prev_z = 110.0;
            let mut slam_frame = None;
            let mut stunned_at_slam = false;
            let mut pinned = 0u32;
            let mut mid_climb = 0u32;
            let mut min_stun_z = f32::INFINITY;
            let mut saw_stun = false;
            let mut final_z = 110.0;
            for frame in 1..=140u32 {
                sim.tick(&PlayerInput {
                    heavy: frame == 1,
                    ..PlayerInput::none()
                });
                let (z, stunned, vz) = match sim.entities.get(enemy) {
                    Some(Entity::Combatant(c)) => {
                        (c.body.pos_z, c.fighter.in_hitstun(), c.body.vel_z)
                    }
                    _ => unreachable!("the enemy must stay in the map"),
                };
                saw_stun |= stunned;
                if stunned {
                    min_stun_z = min_stun_z.min(z);
                }
                if slam_frame.is_none() && prev_z - z > 20.0 && z == 0.0 {
                    slam_frame = Some(frame);
                    stunned_at_slam = stunned;
                }
                if slam_frame.is_some() && stunned && z == 0.0 {
                    pinned += 1;
                }
                if slam_frame.is_some() && !stunned && z < 109.9 {
                    // The climb carries it back toward its rest height.
                    let step = (z - prev_z).abs();
                    assert!(
                        step <= climb_eps,
                        "the climb never exceeds the climb speed, got {step} px/frame"
                    );
                    assert_eq!(vz, 0.0, "the hover climb zeroes vel_z");
                    if z > 0.5 {
                        mid_climb += 1;
                    }
                }
                final_z = z;
                prev_z = z;
            }
            (
                slam_frame,
                stunned_at_slam,
                pinned,
                mid_climb,
                min_stun_z,
                final_z,
                saw_stun,
            )
        };

        // With the trait: the hovering tengu is slammed to the ground,
        // pinned there for the guard-break stun, then climbs back to its
        // 110 px rest height at ≤ HOVER_CLIMB_SPEED_PX_S — no snap.
        let (slam, stunned, pinned, mid, min_stun_z, final_z, _) = observe(true);
        let slam = slam.unwrap_or_else(|| panic!("the heavy must slam the hovering tengu"));
        assert!(stunned, "the slam is a guard-break stun");
        assert!(
            pinned >= 20,
            "the body stays pinned at 0 while stunned, got {pinned} frames"
        );
        assert!(
            min_stun_z < 1.0,
            "the slam drops the tengu from its hover, got {min_stun_z}"
        );
        assert!(
            mid >= 5,
            "the climb is smooth, not a snap: {mid} mid-climb frames"
        );
        assert!(
            (final_z - 110.0).abs() < 0.5,
            "the climb settles at the hover, got {final_z}"
        );
        assert!(
            slam <= 20,
            "the slam lands within the swing, got frame {slam}"
        );

        // Without the trait: no slam — the tengu falls under gravity through
        // its hitstun and the hover climb still restores its rest height.
        let (slam, _, _, _, min_stun_z, final_z, saw_stun) = observe(false);
        assert!(slam.is_none(), "without the trait there is no slam");
        assert!(saw_stun, "the heavy still connects and stuns");
        assert!(
            min_stun_z < 100.0,
            "hitstun still falls: the tengu leaves its hover, got {min_stun_z}"
        );
        assert!(
            (final_z - 110.0).abs() < 0.5,
            "the hover survives the stun, got {final_z}"
        );
    }

    /// Spec §7: a crow tengu with its brain intact holds its 110 px hover
    /// while it walks — the hover must not fight the AI. Its attack is the
    /// dive (spec §7, `dive_kick`), which deliberately leaves the hover; 20
    /// frames of approach keep the tengu out of wind-up range (300 px in,
    /// 4 px/frame, seen range 200 px), so the hover is all this test sees.
    /// The dive flight itself is covered by the acceptance tests.
    #[test]
    fn hovering_tengu_with_brain_holds_its_height() {
        let mut sim = sim(3);
        let key = sim.spawn_enemy(enemy_index(&sim, "crow_tengu"), Vec2::new(300.0, 0.0));
        let mut min_z = f32::INFINITY;
        let mut max_z = f32::NEG_INFINITY;
        for _ in 0..20 {
            sim.tick(&PlayerInput::none());
            let z = match sim.entities.get(key) {
                Some(Entity::Combatant(c)) => c.body.pos_z,
                _ => unreachable!("the tengu must stay in the map"),
            };
            min_z = min_z.min(z);
            max_z = max_z.max(z);
        }
        assert!(
            min_z > 109.99 && max_z < 110.01,
            "the hover never wavers during the approach: [{min_z}, {max_z}]"
        );
    }

    /// Spec §4.3 + §7: a yari heavy launch on a hovering tengu makes it rise,
    /// fall under gravity through its hitstun, then the hover climb carries
    /// it back to 110 px — never faster than HOVER_CLIMB_SPEED_PX_S. Launching
    /// a resting floater does not start a juggle chain: hovering is not a
    /// juggle, so `air_juggle_hits` stays 0 throughout.
    #[test]
    fn launched_tengu_falls_then_climbs_back_smoothly() {
        let mut sim = sim(5);
        assert!(sim.equip("yari_cross"), "yari_cross must equip");
        // 60 px from the player: inside the 220 px reach, below the 154 px
        // tip-crit threshold, so the hit is a plain launch.
        let enemy = spawn_hovering_tengu(&mut sim, Vec2::new(60.0, 0.0));
        let climb_eps = HOVER_CLIMB_SPEED_PX_S * FIXED_DT_SEC + 0.01;
        let mut prev_z = 110.0;
        let mut max_z = 0.0f32;
        let mut stun_end_z = f32::NAN;
        let mut was_stunned = false;
        let mut saw_stun = false;
        let mut mid_climb = 0u32;
        let mut juggle_max = 0;
        let mut final_z = 110.0;
        for frame in 1..=120u32 {
            sim.tick(&PlayerInput {
                heavy: frame == 1,
                ..PlayerInput::none()
            });
            let (z, stunned, vz, juggle) = match sim.entities.get(enemy) {
                Some(Entity::Combatant(c)) => (
                    c.body.pos_z,
                    c.fighter.in_hitstun(),
                    c.body.vel_z,
                    c.body.air_juggle_hits,
                ),
                _ => unreachable!("the enemy must stay in the map"),
            };
            saw_stun |= stunned;
            juggle_max = juggle_max.max(juggle);
            if stunned {
                max_z = max_z.max(z);
                was_stunned = true;
            } else if was_stunned {
                if stun_end_z.is_nan() {
                    // First recovered frame: the height the fall ended at.
                    stun_end_z = z;
                }
                if z > 110.1 {
                    // The climb carries it back down toward its rest height.
                    let step = (z - prev_z).abs();
                    assert!(
                        step <= climb_eps,
                        "the climb never exceeds the climb speed, got {step} px/frame"
                    );
                    assert_eq!(vz, 0.0, "the hover climb zeroes vel_z");
                    mid_climb += 1;
                }
            }
            final_z = z;
            prev_z = z;
        }
        assert!(saw_stun, "the heavy must connect for the launch to be real");
        assert!(
            max_z > 130.0,
            "the launch lifts the tengu, got apex {max_z}"
        );
        assert!(
            stun_end_z < max_z - 5.0,
            "gravity pulls it back down during the stun: {stun_end_z} < {max_z}"
        );
        assert!(
            mid_climb >= 3,
            "the climb is smooth, not a snap: {mid_climb} frames"
        );
        assert!(
            (final_z - 110.0).abs() < 0.5,
            "the climb settles at the hover, got {final_z}"
        );
        assert_eq!(juggle_max, 0, "launching a resting floater is not a juggle");
    }

    /// Spec §6 霸体 + kusarigama drag: the slam obeys the same armour rule as
    /// hitstun — an armoured hovering tengu is not dragged unless the swing
    /// breaks armour. With `breaks_super_armor` the slam lands and the climb
    /// restores the hover.
    #[test]
    fn armoured_hovering_tengu_is_not_dragged_unless_armour_breaks() {
        // Returns (slam frame, min z, damage taken, final z).
        let observe = |armour_breaks: bool| {
            let mut sim = sim(2);
            assert!(sim.equip("kusarigama_std"), "kusarigama_std must equip");
            sim.weapon_traits.drags_airborne_enemies = true;
            sim.weapon_traits.breaks_super_armor = armour_breaks;
            let enemy = spawn_hovering_tengu(&mut sim, Vec2::new(60.0, 0.0));
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
                c.armored = true;
            }
            let hp0 = hp_of(&sim, enemy);
            let mut prev_z = 110.0;
            let mut slam_frame = None;
            let mut min_z: f32 = 110.0;
            let mut final_z = 110.0;
            for frame in 1..=120u32 {
                sim.tick(&PlayerInput {
                    heavy: frame == 1,
                    ..PlayerInput::none()
                });
                let z = match sim.entities.get(enemy) {
                    Some(Entity::Combatant(c)) => c.body.pos_z,
                    _ => unreachable!("the enemy must stay in the map"),
                };
                if slam_frame.is_none() && prev_z - z > 20.0 && z == 0.0 {
                    slam_frame = Some(frame);
                }
                min_z = min_z.min(z);
                final_z = z;
                prev_z = z;
            }
            (slam_frame, min_z, hp0 - hp_of(&sim, enemy), final_z)
        };

        // Armour holds: half damage, no hitstun, no slam — the tengu holds
        // its 110 px hover the whole time.
        let (slam, min_z, dmg, final_z) = observe(false);
        assert!(slam.is_none(), "an armoured target is not slammed");
        assert!(
            min_z > 100.0,
            "the tengu never leaves its hover, got {min_z}"
        );
        assert_eq!(dmg, 15, "super armour halves the 30-damage heavy");
        assert!(
            (final_z - 110.0).abs() < 0.5,
            "the hover holds through the swing, got {final_z}"
        );

        // Armour broken: the drag slams through and the climb restores it.
        let (slam, min_z, dmg, final_z) = observe(true);
        let slam = slam.unwrap_or_else(|| panic!("breaks_super_armor lets the slam through"));
        assert!(
            slam <= 20,
            "the slam lands within the swing, got frame {slam}"
        );
        assert!(min_z < 1.0, "the slam pins the tengu to the ground");
        assert_eq!(dmg, 30, "the armour break lands full damage");
        assert!(
            (final_z - 110.0).abs() < 0.5,
            "the climb restores the hover after the slam, got {final_z}"
        );
    }

    /// `third_hit_golden_dragon_pierce` (spec §6, 金墨龍神太刀): the third
    /// light of a chain — the same chain counter as `third_light_pierces`,
    /// but without the dash — sends one piercing golden-dragon bolt on its
    /// first active frame. The bolt flies 900 px/s (15 px/tick) to a 700 px
    /// reach: it hits the near enemy on frame 58, the far one on 78, and
    /// despawns on frame 93.
    #[test]
    fn third_hit_golden_dragon_pierce_sends_one_dragon_on_the_third_light() {
        let mut sim = sim(21);
        assert!(sim.equip("ult_golden_dragon"), "the ult must equip");
        // Ult light = 6+4+10 frames: presses 1/21/41 chain (window 30);
        // light 3's first active frame is 41 + 6 = 47.
        let press = |frame: u32| PlayerInput {
            light: matches!(frame, 1 | 21 | 41),
            ..PlayerInput::none()
        };
        let near = sim.spawn_enemy(red_oni(&sim), Vec2::new(300.0, 0.0));
        let far = sim.spawn_enemy(red_oni(&sim), Vec2::new(600.0, 0.0));
        for key in [near, far] {
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(key) {
                c.brain = None; // never acts; only knockback drift moves it
            }
        }
        let hp0 = hp_of(&sim, near);
        let px = |s: &Sim| s.player().expect("the player must exist").body.pos_xy.x;
        for frame in 1..=100u32 {
            sim.tick(&press(frame));
            match frame {
                1..=46 => assert_eq!(
                    dragon_count(&sim),
                    0,
                    "no bolt before light 3's first active frame"
                ),
                47 => {
                    assert_eq!(dragon_count(&sim), 1, "light 3 sends exactly one bolt");
                    let snap = sim.snapshot();
                    assert_eq!(
                        snap.projectiles
                            .iter()
                            .filter(|p| p.kind == ProjectileKind::Dragon)
                            .count(),
                        1,
                        "the snapshot exposes the bolt as a dragon"
                    );
                }
                // The bolt spawns at x = 62 (player 22 + bolt 40) and moves
                // 15 px/tick; the near circle (24 px at 300) first enters the
                // 55 px swept ray (15 travel + 40 radius) on frame 58.
                57 => assert_eq!(hp_of(&sim, near), hp0, "the bolt must not hit early"),
                58 => assert_eq!(hp_of(&sim, near), hp0 - 46, "the bolt deals the light's 46"),
                77 => assert_eq!(hp_of(&sim, far), hp0, "the far enemy waits its turn"),
                78 => assert_eq!(
                    hp_of(&sim, far),
                    hp0 - 46,
                    "the piercing bolt carries through to the far enemy"
                ),
                92 => assert_eq!(dragon_count(&sim), 1, "the bolt still flies at 690 px"),
                93 => assert_eq!(dragon_count(&sim), 0, "the bolt dies at its 700 px reach"),
                100 => {
                    assert_eq!(dragon_count(&sim), 0);
                    assert_eq!(hp_of(&sim, near), hp0 - 46);
                    assert_eq!(hp_of(&sim, far), hp0 - 46);
                    assert_eq!(px(&sim), 0.0, "the pierce must not dash the player");
                }
                _ => {}
            }
        }
    }

    /// `ultimate_yellow_dragon_5hit_iai` (spec §6, 黃龍斬墨): the 奧義
    /// finisher's first active frame plants five delayed iai zones on the
    /// five nearest living enemies within 600 px. Each zone stays where its
    /// enemy stood and deals 60% of the heavy damage (108 → 65) exactly once;
    /// the delays 20/28/36/44/52 frames land on frames 34/42/50/58/66. With
    /// no enemy in range the finisher swings but plants nothing.
    #[test]
    fn ultimate_yellow_dragon_5hit_iai_places_five_zones_on_five_enemies() {
        // Five enemies, all within 600 px and pairwise pushbox-safe
        // (|dx| >= 90 or |dy| >= 40), nearest-first A(250) B(335) C(403)
        // D(471) E(539) — all past the finisher's 222 px melee reach.
        let spots = [
            Vec2::new(250.0, 0.0),
            Vec2::new(320.0, 100.0),
            Vec2::new(390.0, -100.0),
            Vec2::new(460.0, 100.0),
            Vec2::new(530.0, -100.0),
        ];
        let press = |frame: u32| PlayerInput {
            heavy: frame == 1,
            ..PlayerInput::none()
        };

        {
            // An ordinary heavy (empty gauge) is not the finisher: no zones.
            let mut sim = sim(22);
            assert!(sim.equip("ult_golden_dragon"), "the ult must equip");
            let keys: Vec<EntityKey> = spots
                .iter()
                .map(|&spot| sim.spawn_enemy(red_oni(&sim), spot))
                .collect();
            for key in &keys {
                if let Some(Entity::Combatant(c)) = sim.entities.get_mut(*key) {
                    c.brain = None;
                }
            }
            let hp0 = hp_of(&sim, keys[0]);
            for frame in 1..=45u32 {
                sim.tick(&press(frame));
                if frame == 15 {
                    assert_eq!(
                        zone_count(&sim),
                        0,
                        "an ordinary heavy must not plant iai zones"
                    );
                }
            }
            for key in &keys {
                assert_eq!(hp_of(&sim, *key), hp0, "nothing may reach the spread");
            }
        }

        {
            // Full gauge: the heavy is the 奧義 finisher.
            let mut sim = sim(23);
            assert!(sim.equip("ult_golden_dragon"), "the ult must equip");
            sim.special_gauge = 1.0;
            let keys: Vec<EntityKey> = spots
                .iter()
                .map(|&spot| sim.spawn_enemy(red_oni(&sim), spot))
                .collect();
            for key in &keys {
                if let Some(Entity::Combatant(c)) = sim.entities.get_mut(*key) {
                    c.brain = None;
                }
            }
            let hp0 = hp_of(&sim, keys[0]);
            for frame in 1..=70u32 {
                sim.tick(&press(frame));
                match frame {
                    15 => {
                        assert_eq!(
                            zone_count(&sim),
                            5,
                            "the first active frame plants five zones"
                        );
                        let snap = sim.snapshot();
                        assert!(
                            snap.zones.iter().all(|z| z.kind == ZoneLabel::Iai),
                            "the snapshot labels every zone as an iai burst"
                        );
                    }
                    33 => {
                        for key in &keys {
                            assert_eq!(hp_of(&sim, *key), hp0, "the delay is harmless warm-up");
                        }
                    }
                    34 => {
                        assert_eq!(
                            hp_of(&sim, keys[0]),
                            hp0 - 65,
                            "the nearest enemy takes hit 1 (delay 20)"
                        );
                        for key in &keys[1..] {
                            assert_eq!(hp_of(&sim, *key), hp0, "the others still wait");
                        }
                    }
                    42 => assert_eq!(hp_of(&sim, keys[1]), hp0 - 65, "hit 2 (delay 28)"),
                    50 => assert_eq!(hp_of(&sim, keys[2]), hp0 - 65, "hit 3 (delay 36)"),
                    58 => assert_eq!(hp_of(&sim, keys[3]), hp0 - 65, "hit 4 (delay 44)"),
                    66 => assert_eq!(hp_of(&sim, keys[4]), hp0 - 65, "hit 5 (delay 52)"),
                    68 => {
                        assert_eq!(zone_count(&sim), 0, "every zone expires after firing");
                        for key in &keys {
                            assert_eq!(hp_of(&sim, *key), hp0 - 65, "hit exactly once each");
                        }
                    }
                    _ => {}
                }
            }
        }

        {
            // No enemy in range: the finisher still swings, but plants nothing.
            // A fresh run's wave director spawns enemies of its own, so every
            // tick first pushes all of them past the 600 px iai range — the
            // arena corner sits ~1100 px from the player at the centre, and
            // keeps them living so the wave never re-arms.
            let mut sim = sim(27);
            assert!(sim.equip("ult_golden_dragon"), "the ult must equip");
            sim.special_gauge = 1.0;
            let far = Vec2::new(sim.arena.max_x, sim.arena.max_y);
            for frame in 1..=20u32 {
                let enemies: Vec<EntityKey> = sim
                    .entities
                    .iter()
                    .filter(|(_, e)| matches!(e, Entity::Combatant(c) if c.side != Side::Player))
                    .map(|(key, _)| key)
                    .collect();
                for key in enemies {
                    if let Some(Entity::Combatant(c)) = sim.entities.get_mut(key) {
                        c.body.pos_xy = far;
                    }
                }
                sim.tick(&press(frame));
                if frame == 15 {
                    assert_eq!(zone_count(&sim), 0, "no enemy means no zones");
                }
            }
            assert_eq!(zone_count(&sim), 0, "and none afterwards");
        }
    }

    /// Fewer enemies than five: the target list cycles — the solo enemy takes
    /// all five hits (5 × 65 = 325 of its 560 hp) and survives.
    #[test]
    fn ultimate_yellow_dragon_5hit_iai_cycles_a_solo_enemy_five_times() {
        let mut sim = sim(24);
        assert!(sim.equip("ult_golden_dragon"), "the ult must equip");
        sim.special_gauge = 1.0;
        let enemy = sim.spawn_enemy(red_oni(&sim), Vec2::new(400.0, 0.0));
        if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
            c.brain = None;
        }
        let hp0 = hp_of(&sim, enemy);
        let press = |frame: u32| PlayerInput {
            heavy: frame == 1,
            ..PlayerInput::none()
        };
        for frame in 1..=70u32 {
            sim.tick(&press(frame));
            match frame {
                15 => assert_eq!(
                    zone_count(&sim),
                    5,
                    "all five zones cycle onto the solo enemy"
                ),
                34 => assert_eq!(hp_of(&sim, enemy), hp0 - 65, "hit 1 of 5"),
                42 => assert_eq!(hp_of(&sim, enemy), hp0 - 130, "hit 2 of 5"),
                50 => assert_eq!(hp_of(&sim, enemy), hp0 - 195, "hit 3 of 5"),
                58 => assert_eq!(hp_of(&sim, enemy), hp0 - 260, "hit 4 of 5"),
                66 => assert_eq!(hp_of(&sim, enemy), hp0 - 325, "hit 5 of 5"),
                68 => {
                    assert_eq!(zone_count(&sim), 0, "the cycle ends with the last zone");
                    assert_eq!(hp_of(&sim, enemy), hp0 - 325, "no sixth hit");
                }
                _ => {}
            }
        }
    }

    /// A zone stays where the enemy stood at placement: one that leaves
    /// before its delay ends takes nothing.
    #[test]
    fn ultimate_yellow_dragon_5hit_iai_zones_stay_where_planted() {
        let mut sim = sim(25);
        assert!(sim.equip("ult_golden_dragon"), "the ult must equip");
        sim.special_gauge = 1.0;
        let enemy = sim.spawn_enemy(red_oni(&sim), Vec2::new(400.0, 0.0));
        if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
            c.brain = None;
        }
        let hp0 = hp_of(&sim, enemy);
        let press = |frame: u32| PlayerInput {
            heavy: frame == 1,
            ..PlayerInput::none()
        };
        for frame in 1..=70u32 {
            if frame >= 16 {
                // The zones were planted on frame 15; from here the enemy
                // stands far outside every zone radius.
                if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
                    c.body.pos_xy = Vec2::new(900.0, 0.0);
                }
            }
            sim.tick(&press(frame));
            match frame {
                15 => assert_eq!(zone_count(&sim), 5, "the zones are planted at 400 px"),
                66 => assert_eq!(hp_of(&sim, enemy), hp0, "the last zone finds nobody"),
                68 => assert_eq!(zone_count(&sim), 0, "the zones still expire on schedule"),
                70 => assert_eq!(hp_of(&sim, enemy), hp0, "a walked-away enemy takes nothing"),
                _ => {}
            }
        }
    }

    /// Both mechanics are trait-gated: strip the two flags and the same
    /// presses produce neither the bolt nor the zones.
    #[test]
    fn ult_golden_dragon_traits_gate_the_bolt_and_the_iai_zones() {
        let mut sim = sim(26);
        assert!(sim.equip("ult_golden_dragon"), "the ult must equip");
        sim.weapon_traits.third_hit_golden_dragon_pierce = false;
        sim.weapon_traits.ultimate_yellow_dragon_5hit_iai = false;
        let near = sim.spawn_enemy(red_oni(&sim), Vec2::new(300.0, 0.0));
        let far = sim.spawn_enemy(red_oni(&sim), Vec2::new(600.0, 0.0));
        for key in [near, far] {
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(key) {
                c.brain = None;
            }
        }
        let hp0 = hp_of(&sim, near);
        sim.special_gauge = 1.0;
        // Lights 1/21/41 (the third's first active frame is 47) and a heavy
        // on frame 61 (full gauge → finisher, first active frame 75).
        let press = |frame: u32| PlayerInput {
            light: matches!(frame, 1 | 21 | 41),
            heavy: frame == 61,
            ..PlayerInput::none()
        };
        for frame in 1..=100u32 {
            sim.tick(&press(frame));
            match frame {
                47 => assert_eq!(dragon_count(&sim), 0, "no bolt without the pierce trait"),
                75 => assert_eq!(zone_count(&sim), 0, "no zones without the iai trait"),
                100 => {
                    assert_eq!(dragon_count(&sim), 0);
                    assert_eq!(zone_count(&sim), 0);
                    assert_eq!(hp_of(&sim, near), hp0, "melee cannot reach 300 px");
                    assert_eq!(hp_of(&sim, far), hp0, "melee cannot reach 600 px");
                }
                _ => {}
            }
        }
    }

    /// `ground_slam_z_launch` (spec §6, 紫電虛空金碎棒): the heavy's slam is a
    /// full circle of 1.0x the heavy range around the player — behind included
    /// — while the light keeps its normal forward shape. Without the trait the
    /// same heavy misses from behind.
    #[test]
    fn ult_void_kanabo_heavy_slams_behind_but_light_keeps_its_shape() {
        {
            let mut sim = sim(11);
            assert!(sim.equip("ult_void_kanabo"), "the ult must equip");
            // Behind the player (facing +X) at 150 px: inside the 195 px slam
            // circle but far outside the forward heavy hitbox (centre 97.5 px
            // ahead, radius ~128 px). The red oni (hp 560) survives the 145
            // damage heavy so the same body measures the light phase too.
            let behind = sim.spawn_enemy(red_oni(&sim), Vec2::new(-150.0, 0.0));
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(behind) {
                c.brain = None; // passive: only the swing moves it
            }
            let hp0 = hp_of(&sim, behind);
            // Heavy 18/6/26: first active frame is 19. Light 9/4/13 pressed at
            // 60: active 69-72, after the heavy fully ended (frame 51).
            let press = |frame: u32| PlayerInput {
                heavy: frame == 1,
                light: frame == 60,
                ..PlayerInput::none()
            };
            for frame in 1..=75u32 {
                sim.tick(&press(frame));
                match frame {
                    19 => {
                        assert_eq!(
                            hp_of(&sim, behind),
                            hp0 - 145,
                            "the heavy slam hits the enemy behind the player"
                        );
                        assert!(
                            sim.events.iter().any(|e| e.kind == EventKind::HeavyHit),
                            "the slam registers as a heavy hit"
                        );
                    }
                    25 => assert_eq!(hole_count(&sim), 1, "a hit heavy still leaves its hole"),
                    73 => assert_eq!(
                        hp_of(&sim, behind),
                        hp0 - 145,
                        "the light keeps its normal shape and misses from behind"
                    ),
                    _ => {}
                }
            }
        }
        {
            // Trait removed: the forward heavy can no longer reach behind.
            let mut sim = sim(12);
            assert!(sim.equip("ult_void_kanabo"), "the ult must equip");
            sim.weapon_traits.ground_slam_z_launch = false;
            let behind = sim.spawn_enemy(red_oni(&sim), Vec2::new(-150.0, 0.0));
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(behind) {
                c.brain = None;
            }
            let hp0 = hp_of(&sim, behind);
            let press = |frame: u32| PlayerInput {
                heavy: frame == 1,
                ..PlayerInput::none()
            };
            for frame in 1..=30u32 {
                sim.tick(&press(frame));
            }
            assert_eq!(
                hp0,
                hp_of(&sim, behind),
                "without the trait the heavy cannot hit from behind"
            );
        }
    }

    /// `void_gravity_black_hole` (spec §6, 紫電虛空金碎棒): a heavy that
    /// finishes its active frames — hit or miss — leaves exactly one lingering
    /// VoidHole at the slam point (player position + facing x half the heavy
    /// range), pulling enemies toward its centre for 96 frames — never the
    /// player, never drops, and dealing no damage. A second heavy while one is
    /// alive adds nothing; without the trait the heavy leaves no hole.
    #[test]
    fn ult_void_kanabo_void_hole_pulls_once_and_expires_after_96_frames() {
        {
            let mut sim = sim(13);
            assert!(sim.equip("ult_void_kanabo"), "the ult must equip");
            // 200 px from the slam point (97.5, 0): inside the 220 px hole but
            // beyond the slam's reach (297.5 > 195 + 24), so the heavy misses
            // and the pull is the only force on the victim.
            let victim = sim.spawn_enemy(red_oni(&sim), Vec2::new(297.5, 0.0));
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(victim) {
                c.brain = None; // passive: the hole's pull is the only force
            }
            let hp0 = hp_of(&sim, victim);
            let press = |frame: u32| PlayerInput {
                heavy: frame == 1,
                ..PlayerInput::none()
            };
            for frame in 1..=121u32 {
                // Park every director enemy in the far corner so nothing else
                // interferes with the hole.
                let corner = Vec2::new(sim.arena.max_x, sim.arena.max_y);
                for (key, ent) in sim.entities.iter_mut() {
                    if let Entity::Combatant(c) = ent {
                        if c.side != Side::Player && key != victim {
                            c.body.pos_xy = corner;
                        }
                    }
                }
                sim.tick(&press(frame));
                match frame {
                    25 => {
                        assert_eq!(
                            hole_count(&sim),
                            1,
                            "the heavy leaves exactly one hole even on a miss"
                        );
                        assert_eq!(
                            hole_pos(&sim),
                            Some(Vec2::new(97.5, 0.0)),
                            "the hole sits at the slam point, not on the player"
                        );
                    }
                    70 => {
                        let v = match sim.entities.get(victim) {
                            Some(Entity::Combatant(c)) => c,
                            _ => unreachable!("the victim must exist in the map"),
                        };
                        assert!(
                            v.body.pos_xy.distance(Vec2::new(97.5, 0.0)) < 1.0,
                            "the hole pulls an enemy 200 px away to its centre"
                        );
                    }
                    120 => {
                        assert_eq!(hole_count(&sim), 1, "the hole is still alive at frame 120");
                        assert_eq!(hp_of(&sim, victim), hp0, "the hole deals no damage");
                    }
                    121 => assert_eq!(hole_count(&sim), 0, "the hole expires after 96 frames"),
                    _ => {}
                }
            }
            assert_eq!(
                sim.player_pos(),
                Vec2::ZERO,
                "the hole does not pull the player"
            );
        }
        {
            // A second heavy while the first hole is alive adds nothing.
            let mut sim = sim(14);
            assert!(sim.equip("ult_void_kanabo"), "the ult must equip");
            // Heavy 1 at frame 1 (hole at 25); heavy 2 at frame 55 — its
            // spawn check lands frame 79 while hole 1 is still alive (25-120).
            let press = |frame: u32| PlayerInput {
                heavy: matches!(frame, 1 | 55),
                ..PlayerInput::none()
            };
            for frame in 1..=100u32 {
                sim.tick(&press(frame));
                match frame {
                    25 => assert_eq!(hole_count(&sim), 1),
                    79 => assert_eq!(hole_count(&sim), 1, "the second heavy adds no hole"),
                    100 => assert_eq!(hole_count(&sim), 1),
                    _ => {}
                }
            }
        }
        {
            // Trait removed: the heavy leaves no hole at all.
            let mut sim = sim(15);
            assert!(sim.equip("ult_void_kanabo"), "the ult must equip");
            sim.weapon_traits.void_gravity_black_hole = false;
            let press = |frame: u32| PlayerInput {
                heavy: frame == 1,
                ..PlayerInput::none()
            };
            for frame in 1..=121u32 {
                sim.tick(&press(frame));
                match frame {
                    25 => assert_eq!(hole_count(&sim), 0, "without the trait there is no hole"),
                    121 => assert_eq!(hole_count(&sim), 0),
                    _ => {}
                }
            }
        }
    }

    /// `electrocute_1.6s` (spec §6, 紫電虛空金碎棒): while the hole is alive,
    /// every enemy within 90 px of its centre is kept shocked (`shock_frames`
    /// never below 2 inside), so it cannot attack until the hole ends. The
    /// flag is read separately: without it the hole only pulls.
    #[test]
    fn ult_void_kanabo_electrocute_holds_enemies_until_the_hole_ends() {
        {
            let mut sim = sim(16);
            assert!(sim.equip("ult_void_kanabo"), "the ult must equip");
            let press = |frame: u32| PlayerInput {
                heavy: frame == 1,
                ..PlayerInput::none()
            };
            // Heavy 18/6/26: the hole spawns at (97.5, 0) on frame 25.
            for frame in 1..=25u32 {
                sim.tick(&press(frame));
            }
            assert_eq!(hole_count(&sim), 1, "the hole must be alive");
            // The victim spawns after the active frames, so the swing never
            // strikes it: 30 px from the hole centre (inside the 90 px shock
            // radius) and 127.5 px from the player (inside its 140 px attack
            // range, so its brain wants to swing). Ashigaru: telegraph 26.
            let victim = sim.spawn_enemy(0, Vec2::new(127.5, 0.0));
            let mut swings_while_live = 0;
            let mut swings_after = 0;
            for frame in 26..=170u32 {
                // Park every director enemy in the far corner: the victim is
                // the only possible swing source.
                let corner = Vec2::new(sim.arena.max_x, sim.arena.max_y);
                for (key, ent) in sim.entities.iter_mut() {
                    if let Entity::Combatant(c) = ent {
                        if c.side != Side::Player && key != victim {
                            c.body.pos_xy = corner;
                        }
                    }
                }
                sim.tick(&press(frame));
                let swings = sim
                    .events
                    .iter()
                    .filter(|e| e.kind == EventKind::Swing)
                    .count();
                if frame <= 121 {
                    swings_while_live += swings;
                } else {
                    swings_after += swings;
                }
            }
            assert_eq!(
                swings_while_live, 0,
                "the shocked enemy cannot attack while the hole is alive"
            );
            assert!(
                swings_after > 0,
                "once the hole — and its shock — is gone the enemy swings"
            );
        }
        {
            // Trait removed: the hole only pulls — the enemy attacks as usual.
            let mut sim = sim(17);
            assert!(sim.equip("ult_void_kanabo"), "the ult must equip");
            sim.weapon_traits.electrocute_1_6s = false;
            let press = |frame: u32| PlayerInput {
                heavy: frame == 1,
                ..PlayerInput::none()
            };
            for frame in 1..=25u32 {
                sim.tick(&press(frame));
            }
            assert_eq!(
                hole_count(&sim),
                1,
                "without electrocute the hole still spawns"
            );
            let victim = sim.spawn_enemy(0, Vec2::new(127.5, 0.0));
            let mut swings_while_live = 0;
            for frame in 26..=80u32 {
                let corner = Vec2::new(sim.arena.max_x, sim.arena.max_y);
                for (key, ent) in sim.entities.iter_mut() {
                    if let Entity::Combatant(c) = ent {
                        if c.side != Side::Player && key != victim {
                            c.body.pos_xy = corner;
                        }
                    }
                }
                sim.tick(&press(frame));
                swings_while_live += sim
                    .events
                    .iter()
                    .filter(|e| e.kind == EventKind::Swing)
                    .count();
            }
            assert!(
                swings_while_live > 0,
                "without electrocute the enemy attacks inside the still-alive hole"
            );
            let v = match sim.entities.get(victim) {
                Some(Entity::Combatant(c)) => c,
                _ => unreachable!("the victim must exist in the map"),
            };
            assert!(
                v.body.pos_xy.distance(Vec2::new(97.5, 0.0)) < 50.0,
                "the hole still pulls without electrocute"
            );
        }
    }

    /// The void hole keeps what it was planted with (spec §6): the electrocute
    /// flag is stored in the zone at placement, so swapping weapons while the
    /// hole lives must not stop its shock — the enemy inside the 90 px radius
    /// stays shocked until the hole ends.
    #[test]
    fn void_hole_keeps_electrocute_after_weapon_swap() {
        let mut sim = sim(18);
        assert!(sim.equip("ult_void_kanabo"), "the ult must equip");
        let press = |frame: u32| PlayerInput {
            heavy: frame == 1,
            ..PlayerInput::none()
        };
        // Heavy 18/6/26: the hole spawns at (97.5, 0) on frame 25.
        for frame in 1..=25u32 {
            sim.tick(&press(frame));
        }
        assert_eq!(hole_count(&sim), 1, "the hole must be alive");
        // Swap the weapon while the hole lives: the katana has no electrocute,
        // but the placed hole keeps shocking from the flag it was planted with.
        assert!(sim.equip("katana_iron"), "the swap target must equip");
        assert!(
            !sim.weapon_traits.electrocute_1_6s,
            "the katana has no electrocute"
        );
        // The victim spawns after the active frames, so the swing never
        // strikes it: 30 px from the hole centre (inside the 90 px shock
        // radius) and 127.5 px from the player (inside its 140 px attack
        // range, so its brain wants to swing). Ashigaru: telegraph 26.
        let victim = sim.spawn_enemy(0, Vec2::new(127.5, 0.0));
        let mut swings_while_live = 0;
        let mut swings_after = 0;
        for frame in 26..=170u32 {
            // Park every director enemy in the far corner: the victim is
            // the only possible swing source.
            let corner = Vec2::new(sim.arena.max_x, sim.arena.max_y);
            for (key, ent) in sim.entities.iter_mut() {
                if let Entity::Combatant(c) = ent {
                    if c.side != Side::Player && key != victim {
                        c.body.pos_xy = corner;
                    }
                }
            }
            sim.tick(&press(frame));
            let swings = sim
                .events
                .iter()
                .filter(|e| e.kind == EventKind::Swing)
                .count();
            if frame <= 121 {
                swings_while_live += swings;
            } else {
                swings_after += swings;
            }
        }
        assert_eq!(
            swings_while_live, 0,
            "the placed hole keeps shocking after the weapon swap"
        );
        assert!(
            swings_after > 0,
            "once the hole — and its shock — is gone the enemy swings"
        );
    }
}
