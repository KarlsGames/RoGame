//! 可破壞場景：每幕固定擺放的燈籠柱、油桶與木柱。

use glam::Vec2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropKind {
    /// 燈籠柱：打破後原地起火。
    Lantern,
    /// 油桶：點燃後倒數爆炸，可連鎖。
    Barrel,
    /// 木柱：打斷後往攻擊方向倒下，砸中整排敵人。
    Pillar,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PropState {
    Intact,
    /// 油桶引信 `progress` 由 0 到 1，1 時爆炸。
    Fused {
        progress: f32,
    },
    /// 木柱倒下 `progress` 由 0 到 1，1 時落地造成傷害。
    Falling {
        progress: f32,
        left: bool,
    },
    /// 殘骸，留到本幕結束。
    Rubble {
        left: bool,
    },
    Spent,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PropSnapshot {
    /// 本幕內固定不變的編號。
    pub id: usize,
    pub kind: PropKind,
    pub state: PropState,
    pub world_pos: Vec2,
    /// 剩餘耐久，0.0 到 1.0。
    pub hp: f32,
    /// 最近一次受擊後經過的模擬格數，供畫面抖動。
    pub since_hit: u32,
}
use super::*;

pub const BARREL_BLAST_RADIUS_PX: f32 = 150.0;
pub const PILLAR_LENGTH_PX: f32 = 320.0;
pub const PILLAR_HALF_WIDTH_PX: f32 = 55.0;

const RUBBLE_STRIKE_RADIUS_PX: f32 = 260.0;
const RUBBLE_STRIKE_LIMIT: usize = 3;
const RUBBLE_STRIKE_DAMAGE: i32 = 25;

pub(super) const PROP_RADIUS: f32 = 24.0;
const LAYOUTS: [[(f32, f32); 6]; 3] = [
    [
        (-220., 155.),
        (235., -165.),
        (-325., -145.),
        (325., 150.),
        (-430., 120.),
        (430., -120.),
    ],
    [
        (-220., -170.),
        (245., 155.),
        (-325., 155.),
        (325., -150.),
        (-435., -120.),
        (435., 120.),
    ],
    [
        (-230., 170.),
        (230., 165.),
        (-325., -155.),
        (325., -160.),
        (-425., 120.),
        (425., -120.),
    ],
];

#[derive(Clone, Debug)]
pub(super) struct Prop {
    pub(super) kind: PropKind,
    pub(super) pos: Vec2,
    pub(super) hp: i32,
    state: PropState,
    last_hit: Option<u32>,
    remaining: u16,
}

impl PropKind {
    fn hp(self) -> i32 {
        match self {
            Self::Lantern => 20,
            Self::Barrel => 1,
            Self::Pillar => 60,
        }
    }
}

impl Sim {
    pub(super) fn place_props(&mut self) {
        let act = self.wave.act_index;
        if self.prop_act == Some(act) {
            return;
        }
        self.prop_act = Some(act);
        self.reset_rift();
        self.props.clear();
        let Some(layout) = LAYOUTS.get(act) else {
            return;
        };
        for (id, &(x, y)) in layout.iter().enumerate() {
            let kind = [PropKind::Lantern, PropKind::Barrel, PropKind::Pillar][id / 2];
            self.props.push(Prop {
                kind,
                pos: Vec2::new(x, y),
                hp: kind.hp(),
                state: PropState::Intact,
                last_hit: None,
                remaining: 0,
            });
        }
    }

    pub(super) fn prop_snapshots(&self) -> Vec<PropSnapshot> {
        self.props
            .iter()
            .enumerate()
            .map(|(id, p)| PropSnapshot {
                id,
                kind: p.kind,
                state: p.state,
                world_pos: p.pos,
                hp: p.hp as f32 / p.kind.hp() as f32,
                since_hit: p
                    .last_hit
                    .map_or(u32::MAX, |hit| self.frame.wrapping_sub(hit)),
            })
            .collect()
    }

    pub(super) fn consume_rubble(&mut self, origin: Vec2, target: Vec2) -> i32 {
        let mut damage = 0;
        for _ in 0..RUBBLE_STRIKE_LIMIT {
            let closest = self
                .props
                .iter_mut()
                .enumerate()
                .filter(|(_, prop)| {
                    matches!(prop.state, PropState::Rubble { .. })
                        && prop.pos.distance_squared(origin) <= RUBBLE_STRIKE_RADIUS_PX.powi(2)
                })
                .min_by(|(a_id, a), (b_id, b)| {
                    a.pos
                        .distance_squared(origin)
                        .total_cmp(&b.pos.distance_squared(origin))
                        .then_with(|| a_id.cmp(b_id))
                });
            let Some((_, prop)) = closest else { break };
            prop.state = PropState::Spent;
            push_event_between(&mut self.events, EventKind::RubbleStrike, prop.pos, target);
            damage += RUBBLE_STRIKE_DAMAGE;
        }
        damage
    }

    pub(super) fn apply_rubble_damage(&mut self, key: EntityKey, damage: i32) {
        if damage > 0
            && let Some(Entity::Combatant(target)) = self.entities.get_mut(key)
            && target.is_alive()
        {
            target.hurt(damage);
            self.review.scenery_hits += 1;
        }
    }

    pub(super) fn swing_props(&mut self, center: Vec2, radius: f32, origin: Vec2, damage: i32) {
        for id in 0..self.props.len() {
            if self.swing_props_hit & (1 << id) == 0
                && self.props[id].hp > 0
                && circle_overlap(center, radius, self.props[id].pos, PROP_RADIUS)
            {
                self.swing_props_hit |= 1 << id;
                self.damage_prop(id, damage, origin);
            }
        }
    }

    pub(super) fn blast_props(&mut self, center: Vec2, radius: f32, damage: i32) {
        for id in 0..self.props.len() {
            if self.props[id].pos.distance_squared(center) <= radius * radius {
                self.damage_prop(id, damage, center);
            }
        }
    }

    pub(super) fn damage_prop(&mut self, id: usize, damage: i32, origin: Vec2) {
        let p = &mut self.props[id];
        if p.hp == 0 || damage <= 0 {
            return;
        }
        p.hp = (p.hp - damage).max(0);
        p.last_hit = Some(self.frame);
        if p.hp > 0 {
            return;
        }
        let pos = p.pos;
        push_event(&mut self.events, EventKind::PropBreak, pos);
        self.review.broken += 1;
        self.special_gauge = (self.special_gauge + 0.05).min(1.0);
        match p.kind {
            PropKind::Lantern => {
                p.state = PropState::Rubble { left: false };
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
            }
            PropKind::Barrel => {
                p.remaining = 30;
                p.state = PropState::Fused { progress: 0.0 };
            }
            PropKind::Pillar => {
                p.remaining = 24;
                p.state = PropState::Falling {
                    progress: 0.0,
                    left: origin.x > pos.x,
                };
            }
        }
    }

    pub(super) fn step_props(&mut self) {
        if self.enemy_tick_paused() {
            return;
        }
        for id in 0..self.props.len() {
            let p = &mut self.props[id];
            if p.remaining == 0 || p.last_hit == Some(self.frame) {
                continue;
            }
            p.remaining -= 1;
            let pos = p.pos;
            match p.state {
                PropState::Fused { .. } if p.remaining == 0 => {
                    p.state = PropState::Rubble { left: false };
                    push_event(&mut self.events, EventKind::Explosion, pos);
                    self.prop_hazard(
                        |at| at.distance_squared(pos) <= BARREL_BLAST_RADIUS_PX.powi(2),
                        45,
                        15,
                        MELEE_HITSTUN_FRAMES,
                    );
                    self.blast_props(pos, BARREL_BLAST_RADIUS_PX, 60);
                }
                PropState::Falling { left, .. } if p.remaining == 0 => {
                    p.state = PropState::Rubble { left };
                    self.reveal_rift(id, pos);
                    let end = pos
                        + Vec2::new(
                            if left {
                                -PILLAR_LENGTH_PX
                            } else {
                                PILLAR_LENGTH_PX
                            },
                            0.0,
                        );
                    let inside = |at: Vec2| {
                        (at.y - pos.y).abs() <= PILLAR_HALF_WIDTH_PX
                            && (pos.x.min(end.x)..=pos.x.max(end.x)).contains(&at.x)
                    };
                    push_event_between(&mut self.events, EventKind::Collapse, pos, end);
                    self.add_shake(SHAKE_HEAVY_HIT_PX, SHAKE_HEAVY_HIT_DECAY);
                    self.prop_hazard(inside, 60, 20, GUARD_BREAK_FRAMES);
                    for other in 0..self.props.len() {
                        if self.props[other].kind == PropKind::Barrel
                            && inside(self.props[other].pos)
                        {
                            self.damage_prop(other, 1, pos);
                        }
                    }
                }
                PropState::Fused { .. } => {
                    p.state = PropState::Fused {
                        progress: 1.0 - f32::from(p.remaining) / 30.0,
                    };
                }
                PropState::Falling { left, .. } => {
                    p.state = PropState::Falling {
                        progress: 1.0 - f32::from(p.remaining) / 24.0,
                        left,
                    };
                }
                _ => {}
            }
        }
    }

    fn prop_hazard(
        &mut self,
        inside: impl Fn(Vec2) -> bool,
        enemy_damage: i32,
        player_damage: i32,
        stun: u16,
    ) {
        for ent in self.entities.values_mut() {
            let Entity::Combatant(c) = ent else { continue };
            if !c.is_alive()
                || !inside(c.body.pos_xy)
                || precision::evaded(c, &mut self.precision_frames, &mut self.events)
            {
                continue;
            }
            if c.side == Side::Player {
                c.hurt(player_damage);
                push_event(&mut self.events, EventKind::PlayerHurt, c.body.pos_xy);
            } else {
                c.hurt(enemy_damage);
                self.review.scenery_hits += 1;
                if c.is_alive() {
                    c.fighter.enter_hitstun(stun);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
