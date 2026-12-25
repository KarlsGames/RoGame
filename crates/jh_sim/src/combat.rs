//! Combat resolution for the simulation (spec §4.3, §5, §9).
//!
//! Melee is a circle hitbox with the 95 px Z-gate; projectiles are resolved by
//! **swept ray** (`ray_circle`, nearest-wins) so a 680 px matchlock ball can
//! never tunnel through a target. A player perfect-parry reflects an enemy lead
//! ball (flipping its side) so it can kill the ashigaru that fired it.
//!
//! This is an `impl Sim` block split from `lib.rs` for readability; it obeys the
//! §8.1 hot-path rules (no `unwrap`/`expect`, reusable buffers, no per-frame
//! allocation).

use glam::Vec2;
use jh_combat::{
    Action, FrameData, ParryQuality, compute_damage, knockback_magnitude, resolve_hit,
};
use jh_core::EntityKey;
use jh_core::constants::{
    FIXED_DT_SEC, HITSTOP_CRIT_FRAMES, HITSTOP_LIGHT_FRAMES, PARRY_HEAL_FRACTION,
    PARRY_SLOWMO_DURATION_SEC, PARRY_SPECIAL_GAIN,
};
use jh_physics::{circle_overlap, ray_circle};

use crate::specials::{
    DIVE_BODY_HITBOX_BONUS_PX, DIVE_PARRY_HITSTUN_FRAMES, EnemySpecial,
    ROLLING_BODY_HITBOX_BONUS_PX, ROLLING_PARRY_TUMBLE_FRAMES, THRUST_REACH_PX, blocks_hit,
    thrust_circle_touches_line, windmill_circle_touches_half_disc,
};
use crate::{
    BURN_DAMAGE, BURN_TICK_FRAMES, CHAIN_DAMAGE_SCALE, CHAIN_JUMP_COUNT, CHAIN_JUMP_PX,
    COMBO_DECAY_PER_HIT, Combatant, DETONATE_BURN_SCALE, DUAL_WIELD_SECOND_HIT_FRAMES, Entity,
    EventKind, FINISHER_DAMAGE_SCALE, FINISHER_HITSTOP_FRAMES, FINISHER_SHAKE_PX,
    GOLDEN_FIRE_EXECUTE_HP_FRACTION, GOLDEN_FIRE_EXECUTE_MAX_HP, GUARD_BREAK_FRAMES,
    HEAT_WAVE_PUSH_SCALE, HEAVY_WALL_BOUNCE_SPEED_PX_S, HITBOX_FORWARD_SCALE, HITBOX_RADIUS_SCALE,
    IGNITE_FRAMES, MELEE_HITSTUN_FRAMES, MELEE_Z_GATE_PX, PARALYSIS_FRAMES, PARRY_STAGGER_FRAMES,
    PROJECTILE_LIFE_FRAMES, SHAKE_CRIT_DECAY, SHAKE_CRIT_PX, SHAKE_HEAVY_HIT_DECAY,
    SHAKE_HEAVY_HIT_PX, SHAKE_LIGHT_HIT_DECAY, SHAKE_LIGHT_HIT_PX, SHAKE_PARRY_DECAY,
    SHAKE_PARRY_PX, SPECIAL_GAIN_PER_HIT, Side, SwingSnapshot, TALISMAN_BLOCK_RADIUS_PX,
    TALISMAN_COOLDOWN_FRAMES, TALISMAN_ORBIT_PX, TALISMAN_SPIN_DEG_PER_FRAME,
    TIP_CRIT_DAMAGE_SCALE, push_event, push_event_between,
};

/// 奧義 damage (spec §1): the finisher's hits deal double damage — ours, the
/// manual gives no number. Applied to the damage the hit would otherwise deal
/// (post-parry), so a negated hit stays negated.
fn finisher_damage(damage: i32, finisher: bool) -> i32 {
    if finisher {
        (damage as f32 * FINISHER_DAMAGE_SCALE).round() as i32
    } else {
        damage
    }
}

/// `heavy_soul_to_golden_fire_heal` (spec §6, 天照日輪戟): resolve the heavy's
/// kill on `t`. A non-boss — max hp above [`GOLDEN_FIRE_EXECUTE_MAX_HP`] is
/// the boss line, ours — left alive at or below
/// [`GOLDEN_FIRE_EXECUTE_HP_FRACTION`] of max hp (ours) dies at once; a heavy
/// that killed by its own damage latches too. The latch dies with the corpse:
/// the reap drops exactly one [`crate::DropPayload::GoldenFire`] beside the
/// normal drops.
fn golden_fire_kill(t: &mut Combatant) {
    // The execution: alive, non-boss, at or below the line → hp to zero.
    // `hurt` clamps and flags death, so this is the same primitive as any
    // lethal hit.
    if t.is_alive()
        && t.max_hp <= GOLDEN_FIRE_EXECUTE_MAX_HP
        && (t.hp as f32) <= t.max_hp as f32 * GOLDEN_FIRE_EXECUTE_HP_FRACTION
    {
        t.hurt(t.hp);
    }
    // Dead by damage or by the execution: latch the one golden-fire drop.
    if !t.is_alive() {
        t.golden_fire = true;
    }
}

/// World positions of the six 天照日輪戟 talismans for this frame
/// (`six_talismans_block_barrage`, spec §6): talisman `i` rides a
/// [`TALISMAN_ORBIT_PX`] circle around `origin` at angle
/// `frame * TALISMAN_SPIN_DEG_PER_FRAME + i * 60°`, the six 60° apart.
/// Derived from the frame counter — the angle is never stored.
pub(crate) fn talisman_ring(frame: u32, origin: Vec2) -> [Vec2; 6] {
    let base = frame as f32 * TALISMAN_SPIN_DEG_PER_FRAME;
    std::array::from_fn(|i| {
        let angle = (base + i as f32 * 60.0).to_radians();
        origin + Vec2::new(angle.cos(), angle.sin()) * TALISMAN_ORBIT_PX
    })
}

/// Index of the lowest-index ready talisman whose position lies within
/// [`TALISMAN_BLOCK_RADIUS_PX`] of the sweep segment `origin → origin +
/// travel`, or `None` when the sweep is empty or every talisman rests. One
/// talisman stops one projectile: the caller parks the blocker on cooldown
/// before the next sweep sees it.
fn talisman_blocked_by(
    cooldowns: &[u16; 6],
    ring: &[Vec2; 6],
    origin: Vec2,
    travel: Vec2,
) -> Option<usize> {
    let dist = travel.length();
    if dist <= 1e-4 {
        return None; // no sweep this frame — nothing to stop
    }
    let dir = travel / dist;
    for (i, &pos) in ring.iter().enumerate() {
        if cooldowns[i] != 0 {
            continue; // a resting talisman stops nothing
        }
        // Point-to-segment distance: clamp the talisman's projection onto
        // the sweep, then measure from the clamped point.
        let t = (pos - origin).dot(dir).clamp(0.0, dist);
        if (origin + dir * t - pos).length() <= TALISMAN_BLOCK_RADIUS_PX {
            return Some(i);
        }
    }
    None
}

impl crate::Sim {
    /// Resolve every active melee swing this frame (one hit-volley per swing).
    pub fn resolve_melee(&mut self) {
        let mut attackers = std::mem::take(&mut self.melee_attackers);
        attackers.clear();
        let mut prop_swing = None;
        for (key, ent) in self.entities.iter() {
            if let Entity::Combatant(c) = ent {
                if !c.is_alive() || (c.side == Side::Enemy && self.enemy_tick_paused()) {
                    continue;
                }
                // A gun never swings: its attack fires a piercing ball
                // instead (spec §6.1), so the melee hit test does not apply.
                if c.side == Side::Player && self.player_gun {
                    continue;
                }
                if let Action::Attack {
                    frame_data,
                    elapsed,
                    hit_confirmed,
                } = &c.fighter.action
                {
                    if frame_data.is_active(*elapsed) {
                        if c.side == Side::Player {
                            let (center, radius) = self.melee_hitbox(
                                frame_data,
                                c.body.pos_xy,
                                c.facing,
                                c.radius,
                                c.side,
                            );
                            prop_swing = Some((center, radius, c.body.pos_xy, frame_data.damage));
                        }
                        if !*hit_confirmed {
                            attackers.push(key);
                        }
                    }
                }
            }
        }
        if let Some((center, radius, origin, damage)) = prop_swing {
            self.swing_props(center, radius, origin, damage);
        }
        for key in attackers.drain(..) {
            self.resolve_swing(key);
        }
        self.melee_attackers = attackers;
    }

    /// The melee hitbox circle one swing tests targets against (spec §4.3):
    /// a circle centred `reach × HITBOX_FORWARD_SCALE` ahead of the attacker
    /// with radius `reach × HITBOX_RADIUS_SCALE + radius/2`, widened ×1.25 by
    /// `ultra_wide_arc` (spec §6, odachi — player melee only). The player's
    /// `ground_slam_z_launch` heavy (spec §6, 紫電虛空金碎棒) is the
    /// exception: a full circle of 1.0× the reach centred on the attacker —
    /// every enemy around, behind included; the light keeps the normal
    /// shape. `resolve_swing` and [`Sim::swing_snapshot`] share this one
    /// formula, so the drawn arc and the hit test can never disagree.
    pub(crate) fn melee_hitbox(
        &self,
        fd: &FrameData,
        atk_pos: Vec2,
        atk_facing: Vec2,
        atk_radius: f32,
        atk_side: Side,
    ) -> (Vec2, f32) {
        if self.is_player_heavy(fd, atk_side) && self.weapon_traits.ground_slam_z_launch {
            return (atk_pos, fd.hitbox_extent.x);
        }
        let reach = fd.hitbox_extent.x;
        let hb_center = atk_pos + atk_facing * (reach * HITBOX_FORWARD_SCALE);
        let hb_radius =
            (reach * HITBOX_RADIUS_SCALE + atk_radius * 0.5) * self.ultra_wide_arc_scale(atk_side);
        (hb_center, hb_radius)
    }

    /// The render-facing view of the combatant's in-flight swing (spec §2.6):
    /// `Some` only while in `Action::Attack`, carrying everything the renderer
    /// needs to draw the right slash from the FIRST frame. Plain copies of
    /// the running attack — no new state, no allocation.
    pub(crate) fn swing_snapshot(&self, c: &Combatant) -> Option<SwingSnapshot> {
        let Action::Attack {
            frame_data,
            elapsed,
            ..
        } = &c.fighter.action
        else {
            return None;
        };
        let fd = *frame_data;
        let reach_px = if c.side == Side::Player && self.player_gun {
            // The matchlock (spec §6.1) never swings: its reach is the ball's
            // max travel, the same envelope the shot despawns on.
            fd.hitbox_extent.x
        } else if matches!(c.special, Some(EnemySpecial::Thrust)) {
            // The spearman's thrust (spec §7) is a straight narrow line, not
            // the melee circle: the snapshot's reach is the line's length —
            // the very rectangle `resolve_swing` tests targets against.
            THRUST_REACH_PX
        } else if matches!(c.special, Some(EnemySpecial::WindmillSweep)) {
            // The 僧兵's windmill sweep (spec §7, `windmill_sweep`) is the
            // front half-disc of his own attack range, not the melee circle:
            // the snapshot's reach is that radius — the very disc
            // `resolve_swing` tests targets against.
            c.attack_range_px
        } else {
            // Farthest point the melee hit test can reach from the attacker's
            // centre — the very circle `resolve_swing` tests targets against,
            // traits that widen the swing included.
            let (hb_center, hb_radius) =
                self.melee_hitbox(&fd, c.body.pos_xy, c.facing, c.radius, c.side);
            (hb_center - c.body.pos_xy).length() + hb_radius
        };
        Some(SwingSnapshot {
            heavy: self.is_player_heavy(&fd, c.side),
            // 奧義 (spec §1): the latch is the player's; an enemy swinging
            // mid-finisher never reports it.
            finisher: self.finisher && c.side == Side::Player,
            reach_px,
            elapsed: *elapsed,
            startup: fd.startup_frames,
            active: fd.active_frames,
            recovery: fd.recovery_frames,
        })
    }

    /// Resolve one attacker's active swing against every target in its hitbox.
    fn resolve_swing(&mut self, atk_key: EntityKey) {
        // Snapshot the attacker (copies) so no borrow is held across the target
        // iteration below.
        let (atk_side, fd, atk_pos, atk_facing, atk_radius, atk_special, atk_range_px) = {
            let Some(Entity::Combatant(a)) = self.entities.get(atk_key) else {
                return;
            };
            let Action::Attack {
                frame_data,
                elapsed,
                hit_confirmed,
            } = &a.fighter.action
            else {
                return;
            };
            if *hit_confirmed || !frame_data.is_active(*elapsed) {
                return;
            }
            (
                a.side,
                *frame_data,
                a.body.pos_xy,
                a.facing,
                a.radius,
                a.special,
                a.attack_range_px,
            )
        };

        // Hitbox: a circle centred in front of the attacker, from the one
        // helper the render snapshot reads through — arc and hit test can
        // never disagree. The spearman's thrust (spec §7) is one exception:
        // its targets are tested against a straight narrow line instead (see
        // [`thrust_circle_touches_line`]). The 僧兵's windmill sweep
        // (spec §7, `windmill_sweep`) is the other: its targets are tested
        // against the front half-disc of its own attack range (see
        // [`windmill_circle_touches_half_disc`]).
        let thrust = matches!(atk_special, Some(EnemySpecial::Thrust));
        let windmill = matches!(atk_special, Some(EnemySpecial::WindmillSweep));
        // 鴉天狗 (spec §7, `dive_kick`): the dive hits with the tengu's own
        // body circle widened by [`DIVE_BODY_HITBOX_BONUS_PX`] — no swing
        // arc — and reaches the player at any height (the Z gate is a
        // ground-slash rule).
        let dive = matches!(atk_special, Some(EnemySpecial::DiveKick));
        // 輪入道 (spec §7, `rolling_charge_wall_bounce_x2`): the charge hits
        // with the 輪入道's own body circle widened by
        // [`ROLLING_BODY_HITBOX_BONUS_PX`] — the rolling wheel is the
        // hitbox, not a swing arc. The Z gate stays: the charge rolls the
        // ground.
        let rolling = matches!(atk_special, Some(EnemySpecial::RollingChargeWallBounceX2));
        let (hb_center, hb_radius) =
            self.melee_hitbox(&fd, atk_pos, atk_facing, atk_radius, atk_side);

        // Collect targets inside the hitbox (read-only pass).
        let mut targets = std::mem::take(&mut self.key_buffer);
        targets.clear();
        let mut evaded = false;
        for (key, ent) in self.entities.iter() {
            let Entity::Combatant(t) = ent else { continue };
            if t.side == atk_side || !t.is_alive() {
                continue;
            }
            // Spec §9: an enemy's ground-hugging slash misses a player airborne
            // above 95 px. The player's own swings reach every enemy (so a
            // hovering 鴉天狗 stays killable and juggles connect). The dive
            // (spec §7, `dive_kick`) is the flight itself — it reaches the
            // player at any height.
            if atk_side == Side::Enemy
                && t.side == Side::Player
                && !dive
                && t.body.pos_z > MELEE_Z_GATE_PX
            {
                continue;
            }
            let touches = if thrust {
                thrust_circle_touches_line(atk_pos, atk_facing, t.body.pos_xy, t.radius)
            } else if windmill {
                windmill_circle_touches_half_disc(
                    atk_pos,
                    atk_facing,
                    t.body.pos_xy,
                    t.radius,
                    atk_range_px,
                )
            } else if dive {
                circle_overlap(
                    atk_pos,
                    atk_radius + DIVE_BODY_HITBOX_BONUS_PX,
                    t.body.pos_xy,
                    t.radius,
                )
            } else if rolling {
                // 輪入道 (spec §7, `rolling_charge_wall_bounce_x2`): the
                // charge's own body circle — the rolling wheel is the
                // hitbox, widened by the bonus, tested every active frame.
                circle_overlap(
                    atk_pos,
                    atk_radius + ROLLING_BODY_HITBOX_BONUS_PX,
                    t.body.pos_xy,
                    t.radius,
                )
            } else {
                circle_overlap(hb_center, hb_radius, t.body.pos_xy, t.radius)
            };
            if touches {
                if crate::precision::evaded(t, &mut self.precision_frames, &mut self.events) {
                    evaded = true;
                } else {
                    targets.push(key);
                }
            }
        }

        // Chain-lightning exclusion set (spec §6.2): every target of this
        // swing is off-limits to the bolt, so a multi-target swing cannot
        // have its hits jump back onto each other.
        let mut excluded = std::mem::take(&mut self.chain_excluded);
        excluded.clear();
        excluded.extend(targets.iter().copied());
        self.chain_excluded = excluded;
        // The first connecting target anchors this swing's bolt and tornado:
        // one chain-lightning bolt and one micro tornado per swing, not one
        // per target (spec §6.2).
        self.swing_first_target = None;

        // Player melee (§5.1), the windmill sweep (spec §7, `windmill_sweep`), the dive (spec §7,
        // `dive_kick`) and the rolling charge (spec §7,
        // `rolling_charge_wall_bounce_x2`) keep their hitbox live for their
        // whole active window and confirm only once they have actually struck
        // something — one sweep, one dive, one leg of the charge hits the
        // player at most once, and one that connects with nothing simply
        // expires.
        let struck = !targets.is_empty();
        let finisher = self.finisher && atk_side == Side::Player;
        targets.retain(|&tgt_key| self.apply_melee_hit(atk_key, tgt_key, &fd, atk_side));
        if finisher
            && let Some(target) = self.nearest_hit_position(atk_pos, targets.iter().copied())
        {
            let damage = self.consume_rubble(atk_pos, target);
            for &key in &targets {
                self.apply_rubble_damage(key, damage);
            }
        }
        targets.clear();
        self.key_buffer = targets;

        // Confirm the swing: one hit-volley per swing, opening the cancel window.
        // The charge's confirm is cleared by its wall bounces, so each leg
        // may strike again (spec §7, `rolling_charge_wall_bounce_x2`).
        // Consume a dodged contact so a lingering charge cannot also be parried.
        if struck || evaded || (atk_side == Side::Enemy && !(windmill || dive || rolling)) {
            if let Some(Entity::Combatant(a)) = self.entities.get_mut(atk_key) {
                a.fighter.confirm_hit();
            }
        }
    }

    /// Apply one resolved melee hit to its target, then the attacker-side
    /// consequences (combo, gauge, shake) and any parry reward.
    fn apply_melee_hit(
        &mut self,
        atk_key: EntityKey,
        tgt_key: EntityKey,
        fd: &FrameData,
        atk_side: Side,
    ) -> bool {
        // Resolve against the defender's state (read-only borrows of both).
        // The defender's position and side ride along for the event emission
        // below (the mutable borrow that applies the hit cannot read them).
        let (result, tgt_pos, tgt_is_player, tip_crit, pull, slam) = {
            let (Some(Entity::Combatant(a)), Some(Entity::Combatant(t))) =
                (self.entities.get(atk_key), self.entities.get(tgt_key))
            else {
                return false;
            };
            let hit_dir = (t.body.pos_xy - a.body.pos_xy).normalize_or_zero();
            let combo_decay = (1.0 - self.combo.hits() as f32 * COMBO_DECAY_PER_HIT).max(0.5);
            let distance_px = (t.body.pos_xy - a.body.pos_xy).length();
            // Weapon traits (spec §6) read off the snapshot: the yari tip
            // crit needs the distance to the target; the kusarigama heavy
            // either pulls (`chain_hammer_pulls`) or slams an airborne target
            // to the ground (`drags_airborne_enemies`) — the hover climb in
            // `step_enemies` carries a floater back once the slam stun ends.
            let tip_crit = self.tip_crit(fd, atk_side, distance_px);
            let pull = self.chain_hammer_pulls(fd, atk_side);
            let slam = self.drags_airborne_enemies(fd, atk_side, t.body.pos_z);
            (
                resolve_hit(fd, hit_dir, &t.fighter, t.body.mass, combo_decay),
                t.body.pos_xy,
                t.side == Side::Player,
                tip_crit,
                pull,
                slam,
            )
        };

        // Weapon traits (spec §6, odachi), computed before the mutable borrow:
        // `breaks_super_armor` ignores 霸体; `heavy_forces_wall_bounce` throws ≥480 px/s.
        let ignores_armor = self.breaks_super_armor(fd, atk_side);
        let throw_speed = if self.forces_wall_bounce(fd, atk_side) {
            HEAVY_WALL_BOUNCE_SPEED_PX_S
        } else {
            0.0
        };
        // Fire-fan traits (spec §6.2), likewise read before the mutable borrow:
        // `heat_wave_wall_slam` pushes the heavy 1.5× harder; `detonate_burn`
        // and `ignites_boards_3s` resolve the target's burn after the hit.
        let heavy = self.is_player_heavy(fd, atk_side);
        // 奧義 (spec §1): the latch marks the player's current swing as the
        // gauge-spending finisher — its hits deal double damage (ours),
        // freeze 12 frames, shake 15 px, and never refill the gauge.
        let finisher_hit = self.finisher && atk_side == Side::Player;
        let heat_wave = heavy && self.weapon_traits.heat_wave_wall_slam;
        // `detonate_burn` (炎刃引爆灼燒) is a heavy-only detonation: a light
        // hit only refreshes the burn through `ignites_boards_3s` below.
        let (detonate_burn, ignites_boards) = (
            self.weapon_traits.detonate_burn && heavy,
            self.weapon_traits.ignites_boards_3s,
        );
        // `paralysis_18f` (spec §6.2, 雷鳴薙刀): 命中觸發麻痺 — the swing's own
        // struck target is shocked for [`PARALYSIS_FRAMES`], not only the
        // enemies the bolt jumps to.
        let paralysis = self.weapon_traits.paralysis_18f;
        // `heavy_soul_to_golden_fire_heal` (spec §6, 天照日輪戟): a connecting
        // heavy — 奧義 included, it swings the heavy frame data — kills or
        // executes; the execution spares bosses (max hp over the boss line).
        // A perfect parry negates the hit (damage 0) → no latch.
        let golden_fire_heavy =
            heavy && self.weapon_traits.heavy_soul_to_golden_fire_heal && result.damage > 0;
        let mut detonated = false;
        // The damage this hit actually dealt (post-armour): the `dual_wield`
        // tail replays it verbatim. Assigned below on every path that reaches
        // the trait section, so no dummy initialiser is needed.
        let damage_dealt;

        // Apply to the defender.
        {
            let Some(Entity::Combatant(t)) = self.entities.get_mut(tgt_key) else {
                return false;
            };
            // 骸骨武士 (spec §7, `block_first`): the raised guard stops a
            // LIGHT hit dead — no damage, no hitstun, no knockback, none of
            // the weapon's extra effects (burn, shock, chain, tornado, pull)
            // — and drops for [`BLOCK_GUARD_DOWN_FRAMES`] frames; a HEAVY
            // hit or 奧義 breaks the guard instead and lands in full. The
            // blocked hit gives no combo hit and no gauge (ours): one `Block`
            // event, nothing else.
            let guard_up = t.is_guarding();
            if blocks_hit(t, heavy || finisher_hit) {
                push_event(&mut self.events, EventKind::Block, tgt_pos);
                return false;
            }
            // 霸体 super armour: an armoured target takes half damage and no
            // hitstun — unless the swing breaks super armour.
            let armoured = t.armored && !ignores_armor;
            // `tip_30pct_crit_plus_35`: the tip crit's +35% scales the base
            // damage (rounded to whole HP) before the super-armour halving;
            // the 奧義 finisher (spec §1) doubles it first (ours).
            let swing_damage = finisher_damage(result.damage, finisher_hit);
            let base_damage = if tip_crit {
                (swing_damage as f32 * TIP_CRIT_DAMAGE_SCALE).round() as i32
            } else {
                swing_damage
            };
            let damage = if armoured {
                base_damage / 2
            } else {
                base_damage
            };
            t.last_hit_damage = damage;
            t.hurt(damage);
            damage_dealt = damage;
            // `heavy_soul_to_golden_fire_heal` (spec §6, 天照日輪戟): the
            // heavy's kill — or the execution of a non-boss left at or below
            // 15% hp — latches the corpse for its one golden-fire drop.
            if golden_fire_heavy {
                golden_fire_kill(t);
            }
            // `chain_hammer_pulls`: the heavy's 牽引 pulls the target toward
            // the attacker instead of pushing it away.
            t.body.vel_xy = if pull {
                -result.knockback
            } else {
                result.knockback
            };
            // `heavy_forces_wall_bounce`: guarantee the throw clears the
            // wall-rule minimum speed so 壁咚 can fire off a heavy.
            if throw_speed > 0.0 && t.body.vel_xy.length() < throw_speed {
                t.body.vel_xy = t.body.vel_xy.normalize_or_zero() * throw_speed;
            }
            // `heat_wave_wall_slam` (spec §6.2, 烈焰鐵扇): the fan's heavy
            // pushes 1.5× harder so the 壁咚 crash carries further.
            if heat_wave {
                t.body.vel_xy *= HEAT_WAVE_PUSH_SCALE;
            }
            if result.launch_z > 0.0 {
                t.body.launch(result.launch_z);
                // Hovering is not a juggle: a launch on a resting floater
                // starts its fall clean, like a grounded target. Only a body
                // already in hitstun (a true air juggle) escalates the count.
                if t.fighter.in_hitstun() || t.hover_z == 0.0 {
                    t.body.register_air_juggle_hit();
                }
            }
            // `tip_30pct_crit_plus_35`: a tip crit freezes the target for the
            // spec §5.2 crit tier instead of the swing's own hitstop; the
            // 奧義 finisher (spec §1) outranks both with its 12 frames (ours).
            t.hitstop.apply(if finisher_hit {
                FINISHER_HITSTOP_FRAMES
            } else if tip_crit {
                HITSTOP_CRIT_FRAMES
            } else {
                result.hitstop_frames
            });
            if result.parry != ParryQuality::Perfect && !armoured {
                // A guard this hit broke (spec §7, `block_first`) carries the
                // guard-break stun, not the light melee one — `guard_up` is
                // only true here when the hit broke the raised guard.
                let stun = if guard_up {
                    GUARD_BREAK_FRAMES
                } else {
                    MELEE_HITSTUN_FRAMES
                };
                t.fighter.enter_hitstun(stun);
                t.body.in_hitstun = true;
            }
            // 韌性 poise / guard break.
            t.poise -= result.poise_damage;
            if t.poise <= 0.0 && t.side == Side::Enemy {
                // An armoured target still has its guard broken (poise reset),
                // but the break stun is skipped unless the swing breaks armour.
                if !armoured {
                    t.fighter.enter_hitstun(t.guard_break_frames());
                    t.body.in_hitstun = true;
                }
                t.poise = t.max_poise;
            }
            // `drags_airborne_enemies`: the 鏈錘 drags an airborne target to
            // the ground — a guard-break stun that outranks the melee one,
            // skipped on an armoured target unless the swing breaks armour
            // (the hitstun rule). The hover climb carries a floater back to
            // its rest height once the stun ends.
            if slam && !armoured {
                t.body.pos_z = 0.0;
                t.body.vel_z = 0.0;
                t.fighter.enter_hitstun(t.guard_break_frames());
                t.body.in_hitstun = true;
            }
            // `paralysis_18f` (spec §6.2, 雷鳴薙刀): a connecting player swing
            // shocks its own struck target — the chain bolt carries the same
            // shock to the enemies it jumps to; the swing lands it directly.
            // A perfect parry negates the hit (`result.damage == 0`) → no shock.
            if atk_side == Side::Player && result.damage > 0 && paralysis {
                t.shock(PARALYSIS_FRAMES);
            }
            // `detonate_burn` + `ignites_boards_3s` (spec §6.2, 烈焰鐵扇・炎刃):
            // a connecting hit first detonates any burn still on the target —
            // 炎刃引爆灼燒: the burst deals [`DETONATE_BURN_SCALE`]× the damage
            // the burn still has left — then re-ignites for [`IGNITE_FRAMES`]
            // (3 s) and latches the wall-bounce board ignition, consumed by
            // the 壁咚 bounce in `step_enemies`.
            if atk_side == Side::Player && result.damage > 0 && (detonate_burn || ignites_boards) {
                if detonate_burn && t.burn_frames > 0 {
                    // Ticks still pending: the next lands in `burn_cd` frames,
                    // then every `BURN_TICK_FRAMES` while the burn lives.
                    let ticks_left = if t.burn_cd > t.burn_frames {
                        0
                    } else {
                        (t.burn_frames - t.burn_cd) / BURN_TICK_FRAMES + 1
                    };
                    let burst =
                        t.burn_damage(ticks_left as i32 * BURN_DAMAGE * DETONATE_BURN_SCALE);
                    t.burn_frames = 0;
                    t.burn_cd = 0;
                    if burst > 0 {
                        t.hurt(burst);
                        detonated = true;
                    }
                }
                if ignites_boards {
                    t.ignite(IGNITE_FRAMES);
                    t.wall_ignite = true;
                }
            }
        }

        // The burn this hit detonated: one `Detonate` event at the target's
        // position (the event feed's 引爆 tell).
        if detonated {
            push_event(&mut self.events, EventKind::Detonate, tgt_pos);
        }

        // Player trait payload on a connecting hit (spec §6.2). The FIRST
        // connecting target anchors the swing's bolt and tornado — one chain
        // per swing, not one per target — while `dual_wield` records a pending
        // second hit per connecting target.
        if atk_side == Side::Player && result.damage > 0 {
            if self.swing_first_target.is_none() {
                self.swing_first_target = Some(tgt_key);
                // `chain_lightning_3_targets` (雷鳴薙刀・轟天): the bolt leaps
                // from the struck target to nearby enemies (跳躍 3 敵), even
                // when the strike killed it — it launches from the target's
                // last position. The exclusion buffer carries this swing's
                // targets plus every enemy the bolt already struck, so no
                // enemy is jumped to twice.
                if self.weapon_traits.chain_lightning_3_targets {
                    self.chain_lightning(tgt_key, fd.damage);
                }
                // `micro_tornado_pull_140px` (翠嵐雙脇差・吸聚): a 140 px micro
                // tornado spawns at the first target and gathers enemies and
                // drops — never two at once.
                if self.weapon_traits.micro_tornado_pull_140px {
                    self.spawn_micro_tornado(tgt_pos);
                }
            }
            // `dual_wield` (spec §6.2, jade 疾風双段斬): record the swing's
            // second hit per connecting target with its own due frame, so a
            // faster second swing never loses a pending tail.
            if self.weapon_traits.dual_wield {
                let tier = if heavy {
                    EventKind::HeavyHit
                } else {
                    EventKind::LightHit
                };
                self.dual_wield_hits.push((
                    tgt_key,
                    damage_dealt,
                    self.frame + DUAL_WIELD_SECOND_HIT_FRAMES,
                    tier,
                ));
            }
        }

        // A successful parry rewards the defender and staggers the attacker.
        if result.parry == ParryQuality::Perfect || result.parry == ParryQuality::Tail {
            self.on_successful_parry(tgt_key, atk_key);
        }

        // Attacker-side consequences.
        if atk_side == Side::Player {
            self.combo.register_hit(self.frame);
            self.review.max_combo = self.review.max_combo.max(self.combo.hits());
            if std::mem::take(&mut self.resumed_light) {
                self.review.continuations += 1;
            }
            // 奧義 (spec §1): the finisher's own hits never refill the gauge —
            // it was spent when the swing started.
            if !finisher_hit {
                self.special_gauge = (self.special_gauge + SPECIAL_GAIN_PER_HIT).min(1.0);
            }
            // `tip_30pct_crit_plus_35`: the crit tier outranks the heavy and
            // light tiers — `add_shake` keeps the strongest impulse.
            if tip_crit {
                self.add_shake(SHAKE_CRIT_PX, SHAKE_CRIT_DECAY);
            }
            // Spec §5.2 shake tier: the swing carries a copy of the equipped
            // weapon's envelope, so equality against the heavy frame data marks
            // a heavy hit (the defensive fallback pair is identical → light).
            if fd == &self.weapon_heavy && fd != &self.weapon_light {
                self.add_shake(SHAKE_HEAVY_HIT_PX, SHAKE_HEAVY_HIT_DECAY);
                push_event(&mut self.events, EventKind::HeavyHit, tgt_pos);
            } else {
                self.add_shake(SHAKE_LIGHT_HIT_PX, SHAKE_LIGHT_HIT_DECAY);
                push_event(&mut self.events, EventKind::LightHit, tgt_pos);
            }
            // 奧義 (spec §1): the finisher's hits shake at 15 px (ours) with
            // the heavy row's decay — the strongest impulse wins in
            // `add_shake` — and each struck target gets a `Finisher` event.
            if finisher_hit {
                self.add_shake(FINISHER_SHAKE_PX, SHAKE_HEAVY_HIT_DECAY);
                push_event(&mut self.events, EventKind::Finisher, tgt_pos);
            }
        } else if result.parry == ParryQuality::Expired {
            // An enemy landed a clean hit on the player: the combo breaks.
            self.combo.reset();
            self.add_shake(SHAKE_LIGHT_HIT_PX, SHAKE_LIGHT_HIT_DECAY);
        }
        // The player took damage (a perfect parry negates it → no event).
        if tgt_is_player && result.damage > 0 {
            push_event(&mut self.events, EventKind::PlayerHurt, tgt_pos);
        }
        damage_dealt > 0
    }

    /// `chain_lightning_3_targets` (spec §6.2, 雷鳴薙刀・轟天): the bolt from
    /// a connecting hit leaps from the struck target to the nearest
    /// not-yet-struck enemy within [`CHAIN_JUMP_PX`], up to
    /// [`CHAIN_JUMP_COUNT`] jumps (跳躍 3 敵). Each jump deals
    /// [`CHAIN_DAMAGE_SCALE`] of the swing's damage and, with `paralysis_18f`,
    /// locks the jumped enemy in [`PARALYSIS_FRAMES`] frames of shock. The
    /// exclusion buffer carries the swing's targets plus every enemy the bolt
    /// already struck, so no enemy is jumped to twice per swing. The strike's
    /// own kill does not fizzle the bolt: it launches from the dead target's
    /// last position.
    fn chain_lightning(&mut self, from_key: EntityKey, swing_damage: i32) {
        // The anchor may already be dead — the swing's own hit can kill it —
        // so the bolt still launches from its last position; only living
        // enemies can be jumped to.
        let mut from_pos = match self.entities.get(from_key) {
            Some(Entity::Combatant(c)) => c.body.pos_xy,
            _ => return,
        };
        let mut excluded = std::mem::take(&mut self.chain_excluded);
        let jump_damage = ((swing_damage as f32) * CHAIN_DAMAGE_SCALE).round() as i32;
        let paralysis = self.weapon_traits.paralysis_18f;
        for _ in 0..CHAIN_JUMP_COUNT {
            // Nearest living, non-invulnerable, not-yet-struck enemy within
            // jump reach of the last struck target.
            let mut best_key: Option<EntityKey> = None;
            let mut best_dist = f32::INFINITY;
            for (key, ent) in self.entities.iter() {
                let Entity::Combatant(c) = ent else {
                    continue;
                };
                if c.side == Side::Player
                    || !c.is_alive()
                    || c.fighter.is_invulnerable()
                    || excluded.contains(&key)
                {
                    continue;
                }
                let d = (c.body.pos_xy - from_pos).length();
                if d <= CHAIN_JUMP_PX && d < best_dist {
                    best_dist = d;
                    best_key = Some(key);
                }
            }
            let Some(key) = best_key else {
                break;
            };
            excluded.push(key);
            if let Some(Entity::Combatant(c)) = self.entities.get_mut(key) {
                c.hurt(jump_damage);
                if paralysis {
                    c.shock(PARALYSIS_FRAMES);
                }
                let to_pos = c.body.pos_xy;
                push_event_between(&mut self.events, EventKind::ChainJump, from_pos, to_pos);
                from_pos = to_pos;
            }
        }
        self.chain_excluded = excluded;
    }

    /// `dual_wield` (spec §6.2, jade 疾風双段斬): resolve the pending second
    /// hits of connecting swings. Each entry carries its own due frame, so a
    /// second swing recorded before the first tail lands never loses a
    /// pending hit; entries due this frame replay the recorded damage (the
    /// hit's own, post-armour) and emit the matching hit event, then are
    /// removed. Runs every tick — even while the player is frozen in hitstop —
    /// and before `reap_dead`, so a tail kill drops its loot the same frame.
    /// A target that died in the meantime is skipped.
    pub(crate) fn step_dual_wield(&mut self) {
        if self.dual_wield_hits.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.dual_wield_hits.len() {
            let (key, damage, due, tier) = self.dual_wield_hits[i];
            if self.frame < due {
                i += 1;
                continue;
            }
            // `swap_remove` keeps the buffer allocation-free; whatever the
            // removal swaps into `i` is processed by the next loop pass.
            self.dual_wield_hits.swap_remove(i);
            if let Some(Entity::Combatant(t)) = self.entities.get_mut(key) {
                if t.is_alive() {
                    t.hurt(damage);
                    push_event(&mut self.events, tier, t.body.pos_xy);
                }
            }
        }
    }

    /// Parry reward (spec §5.3, §9): special gauge +25%, HP recovery 6% of max,
    /// and slow-motion. Only the player earns these.
    fn parry_rewards(&mut self, defender_key: EntityKey) {
        let is_player = matches!(
            self.entities.get(defender_key),
            Some(Entity::Combatant(c)) if c.side == Side::Player
        );
        if !is_player {
            return;
        }
        self.special_gauge = (self.special_gauge + PARRY_SPECIAL_GAIN).min(1.0);
        let player_gun = self.player_gun;
        if let Some(p) = self.player_mut() {
            let heal = (p.max_hp as f32 * PARRY_HEAL_FRACTION).round() as i32;
            p.hp = (p.hp + heal).min(p.max_hp);
            // 彈反瞬裝填 (spec §6.1, `parry_instant_reload`): a perfect parry
            // with a gun cancels the remaining parry frames into Idle, so the
            // player can fire at once. Other weapons keep the full window.
            if player_gun && matches!(p.fighter.action, Action::Parry { .. }) {
                p.fighter.action = Action::Idle;
            }
        }
        self.slowmo_frames = (PARRY_SLOWMO_DURATION_SEC / FIXED_DT_SEC).round() as u32;
        self.add_shake(SHAKE_PARRY_PX, SHAKE_PARRY_DECAY);
    }

    /// Successful parry: reward the defender and stagger the attacker (彈劍破勢).
    fn on_successful_parry(&mut self, defender_key: EntityKey, attacker_key: EntityKey) {
        self.parry_rewards(defender_key);
        if let Some(Entity::Combatant(d)) = self.entities.get(defender_key) {
            push_event(&mut self.events, EventKind::Parry, d.body.pos_xy);
        }
        if let Some(Entity::Combatant(a)) = self.entities.get_mut(attacker_key) {
            // 鴉天狗 (spec §7, `dive_kick`): a parried dive grounds the
            // tengu — Z 0 and the long grounding hitstun (ours) instead of
            // the usual stagger, so the floater lies where it landed.
            let stagger = if matches!(a.special, Some(EnemySpecial::DiveKick)) {
                a.body.pos_z = 0.0;
                a.body.vel_z = 0.0;
                DIVE_PARRY_HITSTUN_FRAMES
            } else if matches!(a.special, Some(EnemySpecial::RollingChargeWallBounceX2)) {
                // 輪入道 (spec §7, `rolling_charge_wall_bounce_x2`): a perfect
                // parry derails the charge — the wheel tumbles away from the
                // player for the tumble window (ours), in hitstun the whole
                // way: both counters are armed together and hitstop pauses
                // them together, so they stay in step. The contact pass in
                // `step_enemies` deals the body damage. The wheel's previous
                // victim list is spent — each enemy may be struck at most
                // once per tumble.
                self.tumble_victims.retain(|(w, _)| *w != attacker_key);
                a.tumble_frames = ROLLING_PARRY_TUMBLE_FRAMES;
                ROLLING_PARRY_TUMBLE_FRAMES
            } else {
                PARRY_STAGGER_FRAMES
            };
            a.fighter.enter_hitstun(stagger);
            a.body.in_hitstun = true;
            a.hitstop.apply(HITSTOP_CRIT_FRAMES);
        }
    }

    /// Advance every projectile with swept-ray hit detection (spec §9
    /// zero-tunneling). Three passes keep the `SlotMap` borrow legal: snapshot
    /// targets → move + detect → apply impacts.
    pub fn step_projectiles(&mut self, dt: f32) {
        // `six_talismans_block_barrage` (spec §6): talisman rests count down
        // every frame — equipped weapon or not, so a swap never freezes a
        // rest.
        for cd in &mut self.talismans {
            *cd = cd.saturating_sub(1);
        }
        // Pass 1: snapshot living combatants into the reusable buffer.
        let mut targets = std::mem::take(&mut self.proj_targets);
        targets.clear();
        for (key, ent) in self.entities.iter() {
            if let Entity::Combatant(c) = ent {
                if c.is_alive() {
                    targets.push((key, c.body.pos_xy, c.radius, c.side));
                }
            }
        }

        // Pass 2: move each projectile. A piercing ball (the player matchlock)
        // crosses every enemy this tick — nearest first, each at most once —
        // and keeps flying until its travel envelope runs out; a solid ball
        // stops at the nearest crossing (today's behaviour).
        let mut events = std::mem::take(&mut self.proj_events);
        events.clear();
        let mut remove = std::mem::take(&mut self.key_buffer);
        remove.clear();
        let mut crossed = std::mem::take(&mut self.proj_crossed);
        crossed.clear();
        // `six_talismans_block_barrage` (spec §6): this frame's talisman ring
        // around the player — derived from the frame counter, computed once
        // per frame on the stack (no allocation, spec §8.1).
        let ring = if self.weapon_traits.six_talismans_block_barrage {
            Some(talisman_ring(self.frame, self.player_pos()))
        } else {
            None
        };
        let paused = self.enemy_tick_paused();
        for (key, ent) in self.entities.iter_mut() {
            let Entity::Projectile(p) = ent else { continue };
            if paused && p.side == Side::Enemy {
                continue;
            }
            let origin = p.pos_xy;
            let travel = p.vel_xy * dt;
            let dist = travel.length();

            // `six_talismans_block_barrage` (spec §6): before this shot can
            // reach a hit, a ready talisman stops one enemy ball whose sweep
            // passes within its block radius — the ball dies here and that
            // one talisman rests; the other five stay ready. No damage, no
            // hitstop: only the block event at the talisman's spot.
            if p.side == Side::Enemy {
                if let Some(ring) = ring.as_ref() {
                    if let Some(i) = talisman_blocked_by(&self.talismans, ring, origin, travel) {
                        self.talismans[i] = TALISMAN_COOLDOWN_FRAMES;
                        push_event(&mut self.events, EventKind::TalismanBlock, ring[i]);
                        remove.push(key);
                        continue;
                    }
                }
            }

            if p.piercing {
                if p.side == Side::Player && dist > 1e-4 {
                    for (id, prop) in self.props.iter().enumerate() {
                        if prop.hp > 0
                            && p.props_pierced & (1 << id) == 0
                            && ray_circle(
                                origin,
                                travel / dist,
                                dist,
                                prop.pos,
                                crate::props::PROP_RADIUS + p.radius_px,
                            )
                            .is_some()
                        {
                            p.props_pierced |= 1 << id;
                            self.prop_shot_hits.push((id, p.damage, origin));
                        }
                    }
                }

                if dist > 1e-4 {
                    // Collect every un-pierced crossing, then hit nearest-first.
                    // True swept circle (spec §9): the ray keeps this tick's
                    // travel and each target's radius grows by the shot's own
                    // `radius_px`, so the bolt hurts beside its path too, not
                    // only head-on along it.
                    crossed.clear();
                    let dir = travel / dist;
                    for (i, &(_, tcenter, trad, tside)) in targets.iter().enumerate() {
                        if tside == p.side {
                            continue; // never hit own side
                        }
                        let id = slotmap::Key::data(&targets[i].0).as_ffi();
                        if p.pierced.contains(&id) {
                            continue; // each enemy is pierced at most once
                        }
                        if let Some(d) = ray_circle(origin, dir, dist, tcenter, trad + p.radius_px)
                        {
                            crossed.push((d, i));
                        }
                    }
                    crossed.sort_by(|a, b| a.0.total_cmp(&b.0));
                    for &(_, i) in crossed.iter() {
                        let id = slotmap::Key::data(&targets[i].0).as_ffi();
                        // Only a free slot confirms the hit: with every slot
                        // taken the ball simply passes through without
                        // damage, so a long line can never take extra hits.
                        if let Some(slot) = p.pierced.iter_mut().find(|s| **s == u64::MAX) {
                            *slot = id;
                            events.push((key, targets[i].0));
                        }
                    }
                }
                // The ball flies on through whatever it crossed; it dies on
                // its travel envelope (or, defensively, on its life frames).
                p.pos_xy = origin + travel;
                p.travelled += dist;
                p.life_frames = p.life_frames.saturating_sub(1);
                if p.life_frames == 0 || p.travelled >= p.max_travel {
                    remove.push(key);
                }
                continue;
            }

            let mut hit_idx = usize::MAX;
            let mut hit_dist = 0.0f32;
            if dist > 1e-4 {
                let dir = travel / dist;
                let mut best = f32::MAX;
                for (i, &(_, tcenter, trad, tside)) in targets.iter().enumerate() {
                    if tside == p.side {
                        continue; // never hit own side
                    }
                    // Same true swept circle as the piercing branch: this
                    // tick's travel, target radii widened by `radius_px`.
                    if let Some(d) = ray_circle(origin, dir, dist, tcenter, trad + p.radius_px) {
                        if d < best {
                            best = d;
                            hit_idx = i;
                        }
                    }
                }
                if p.side == Side::Player {
                    let prop = self
                        .props
                        .iter()
                        .enumerate()
                        .filter(|(_, prop)| prop.hp > 0)
                        .filter_map(|(id, prop)| {
                            ray_circle(
                                origin,
                                dir,
                                dist,
                                prop.pos,
                                crate::props::PROP_RADIUS + p.radius_px,
                            )
                            .map(|d| (id, d))
                        })
                        .min_by(|a, b| a.1.total_cmp(&b.1));
                    if let Some((id, distance)) = prop
                        && distance < best
                    {
                        self.prop_shot_hits.push((id, p.damage, origin));
                        remove.push(key);
                        continue;
                    }
                }
                if hit_idx != usize::MAX {
                    hit_dist = best;
                }
            }

            if hit_idx != usize::MAX {
                // Park at the impact point; pass 3 applies the hit.
                p.pos_xy = origin + (travel / dist).normalize_or_zero() * hit_dist;
                events.push((key, targets[hit_idx].0));
            } else {
                p.pos_xy = origin + travel;
                p.travelled += dist;
                p.life_frames = p.life_frames.saturating_sub(1);
                if p.life_frames == 0 || p.travelled >= p.max_travel {
                    remove.push(key);
                }
            }
        }

        let mut prop_hits = std::mem::take(&mut self.prop_shot_hits);
        for (id, damage, origin) in prop_hits.drain(..) {
            self.damage_prop(id, damage, origin);
        }
        self.prop_shot_hits = prop_hits;

        // Pass 3: apply impacts (damage / reflect / remove).
        for (i, &(proj_key, tgt_key)) in events.iter().enumerate() {
            if matches!(self.entities.get(proj_key), Some(Entity::Projectile(p))
                if p.finisher && p.side == Side::Player && p.rubble_damage.is_none() && p.damage > 0)
                && self.rubble_projectile_target(tgt_key)
            {
                let origin = self.player_pos();
                // All crossings from this projectile on this tick are contiguous.
                let hit_keys = events[i..]
                    .iter()
                    .take_while(|&&(key, _)| key == proj_key)
                    .map(|&(_, target)| target)
                    .take_while(|&key| {
                        matches!(self.entities.get(key), Some(Entity::Combatant(c))
                        if !c.fighter.is_invulnerable())
                    })
                    .filter(|&key| self.rubble_projectile_target(key));
                if let Some(target) = self.nearest_hit_position(origin, hit_keys) {
                    let damage = self.consume_rubble(origin, target);
                    if let Some(Entity::Projectile(p)) = self.entities.get_mut(proj_key) {
                        p.rubble_damage = Some(damage);
                    }
                }
            }
            self.resolve_projectile_hit(proj_key, tgt_key);
        }
        events.clear();
        for key in remove.drain(..) {
            self.entities.remove(key);
        }

        self.key_buffer = remove;
        self.proj_targets = targets;
        self.proj_events = events;
        self.proj_crossed = crossed;
    }

    fn nearest_hit_position(
        &self,
        origin: Vec2,
        keys: impl Iterator<Item = EntityKey>,
    ) -> Option<Vec2> {
        keys.filter_map(|key| match self.entities.get(key) {
            Some(Entity::Combatant(c)) => Some(c.body.pos_xy),
            _ => None,
        })
        .min_by(|a, b| {
            a.distance_squared(origin)
                .total_cmp(&b.distance_squared(origin))
        })
    }

    fn rubble_projectile_target(&self, key: EntityKey) -> bool {
        matches!(self.entities.get(key), Some(Entity::Combatant(c))
            if c.side == Side::Enemy && c.is_alive() && !c.fighter.is_invulnerable()
                && c.fighter.parry_quality() != ParryQuality::Perfect)
    }

    /// Apply one projectile impact: reflect on a player perfect-parry (flipping
    /// its side so it can kill its former owner), otherwise deal damage. A
    /// piercing ball keeps flying (it is removed only when its travel envelope
    /// runs out); a solid ball stops at the first hit.
    fn resolve_projectile_hit(&mut self, proj_key: EntityKey, tgt_key: EntityKey) {
        let (tgt_side, parry) = match self.entities.get(tgt_key) {
            Some(Entity::Combatant(c))
                if crate::precision::evaded(c, &mut self.precision_frames, &mut self.events) =>
            {
                self.entities.remove(proj_key);
                return;
            }
            Some(Entity::Combatant(c)) => (c.side, c.fighter.parry_quality()),
            _ => {
                // Target already gone: the shot fizzes.
                self.entities.remove(proj_key);
                return;
            }
        };

        if tgt_side == Side::Player && parry == ParryQuality::Perfect {
            // 彈反瞬 reloading: reverse the ball, flip it to the player side.
            if let Some(Entity::Projectile(p)) = self.entities.get_mut(proj_key) {
                p.vel_xy = -p.vel_xy;
                p.side = Side::Player;
                p.life_frames = PROJECTILE_LIFE_FRAMES;
            }
            self.parry_rewards(tgt_key);
            let ppos = self.player_pos();
            push_event(&mut self.events, EventKind::Parry, ppos);
            return;
        }

        let rubble_damage = match self.entities.get(proj_key) {
            Some(Entity::Projectile(p)) => p.rubble_damage.unwrap_or(0),
            _ => 0,
        };
        // Snapshot the ball's carried profile: a piercing ball stays alive
        // across the target mutation below, so nothing may borrow it then.
        let (base, ball_dir, knockback, poise_damage, hitstop_frames, heavy, piercing, finisher) =
            match self.entities.get(proj_key) {
                Some(Entity::Projectile(p)) => (
                    p.damage,
                    p.vel_xy.normalize_or_zero(),
                    p.knockback,
                    p.poise_damage,
                    p.hitstop_frames,
                    p.heavy,
                    p.piercing,
                    p.finisher,
                ),
                _ => (
                    0,
                    Vec2::ZERO,
                    0.0,
                    0.0,
                    HITSTOP_LIGHT_FRAMES,
                    false,
                    false,
                    false,
                ),
            };
        // 奧義 (spec §1): a finisher ball's hit deals double damage (ours).
        let dmg = finisher_damage(compute_damage(base, parry, false), finisher);
        let mut tgt_pos = Vec2::ZERO;
        // 骸骨武士 (spec §7, `block_first`): a player ball counts as light
        // unless it carries `heavy` or `finisher` — the raised guard stops
        // the light ball dead (no damage, no hitstun, no knockback, no
        // combo, no gauge; one `Block` event) and drops for
        // [`BLOCK_GUARD_DOWN_FRAMES`] frames; the heavy/finisher ball breaks
        // the guard and lands in full.
        let mut blocked = false;
        if let Some(Entity::Combatant(t)) = self.entities.get_mut(tgt_key) {
            tgt_pos = t.body.pos_xy;
            let guard_up = t.is_guarding();
            blocked = blocks_hit(t, heavy || finisher);
            if !blocked {
                t.last_hit_damage = dmg;
                t.hurt(dmg);
                // Knockback along the ball's flight, the melee formula (spec §4.3).
                if knockback > 0.0 && parry != ParryQuality::Perfect {
                    let combo_decay =
                        (1.0 - self.combo.hits() as f32 * COMBO_DECAY_PER_HIT).max(0.5);
                    t.body.vel_xy =
                        ball_dir * knockback_magnitude(knockback, t.body.mass, combo_decay);
                }
                // The shot carries its own profile hitstop (spec §5.2); the
                // 奧義 finisher ball freezes 12 frames (ours), outranking it.
                t.hitstop.apply(if finisher {
                    FINISHER_HITSTOP_FRAMES
                } else {
                    hitstop_frames
                });
                if dmg > 0 && parry != ParryQuality::Perfect {
                    // A guard this ball broke (spec §7, `block_first`)
                    // carries the guard-break stun, not the light melee one —
                    // `guard_up` is only true here when the ball broke the
                    // raised guard.
                    let stun = if guard_up {
                        GUARD_BREAK_FRAMES
                    } else {
                        MELEE_HITSTUN_FRAMES
                    };
                    t.fighter.enter_hitstun(stun);
                    t.body.in_hitstun = true;
                }
                // 韌性 poise / guard break — the ball carries the firing swing's
                // poise damage, applied exactly like the melee hit.
                t.poise -= poise_damage;
                if t.poise <= 0.0 && tgt_side == Side::Enemy {
                    t.fighter.enter_hitstun(t.guard_break_frames());
                    t.body.in_hitstun = true;
                    t.poise = t.max_poise;
                }
            }
        }
        if !piercing {
            // A solid ball stops at the first hit; a piercing ball keeps
            // flying and dies on its travel envelope instead.
            self.entities.remove(proj_key);
        }

        if tgt_side == Side::Player {
            if parry == ParryQuality::Expired {
                self.combo.reset();
            }
            self.add_shake(SHAKE_LIGHT_HIT_PX, SHAKE_LIGHT_HIT_DECAY);
            // The player took ball damage (a perfect parry negates it → the
            // reflect branch above reports Parry instead).
            if dmg > 0 {
                push_event(&mut self.events, EventKind::PlayerHurt, tgt_pos);
            }
        } else if blocked {
            // The guard stopped the ball (spec §7, `block_first`): no combo
            // hit, no gauge, no hit tier — one `Block` event at the target.
            push_event(&mut self.events, EventKind::Block, tgt_pos);
        } else {
            if dmg > 0 {
                self.apply_rubble_damage(tgt_key, rubble_damage);
            }
            // The ball connected on an enemy (a reflected ball included):
            // combo + gauge, and the shake tier follows the shot's weight
            // (spec §5.2) — reflected hits are never heavy, so they shake
            // like a light melee hit.
            self.combo.register_hit(self.frame);
            self.review.max_combo = self.review.max_combo.max(self.combo.hits());
            // 奧義 (spec §1): the finisher ball's own hit never refills the
            // gauge — it was spent when the swing started.
            if !finisher {
                self.special_gauge = (self.special_gauge + SPECIAL_GAIN_PER_HIT).min(1.0);
            }
            if heavy {
                self.add_shake(SHAKE_HEAVY_HIT_PX, SHAKE_HEAVY_HIT_DECAY);
                push_event(&mut self.events, EventKind::HeavyHit, tgt_pos);
            } else {
                self.add_shake(SHAKE_LIGHT_HIT_PX, SHAKE_LIGHT_HIT_DECAY);
                push_event(&mut self.events, EventKind::LightHit, tgt_pos);
            }
            // 奧義 (spec §1): the finisher ball shakes at 15 px (ours) with
            // the heavy row's decay — the strongest impulse wins — and the
            // struck target gets a `Finisher` event.
            if finisher {
                self.add_shake(FINISHER_SHAKE_PX, SHAKE_HEAVY_HIT_DECAY);
                push_event(&mut self.events, EventKind::Finisher, tgt_pos);
            }
        }
    }
}
