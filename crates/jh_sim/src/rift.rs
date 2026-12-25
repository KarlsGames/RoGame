use super::*;

const CHOICE_FRAMES: u16 = 240;
const TRIAL_FRAMES: u16 = 1500;
const INTERACT_RADIUS: f32 = 90.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rift {
    #[default]
    Hidden,
    Open,
    Trial {
        left: u16,
    },
    Closed {
        won: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RiftSnapshot {
    pub state: Rift,
    pub world_pos: Vec2,
}

#[derive(Clone, Debug)]
pub(super) struct RiftRun {
    seed: RunSeed,
    state: Rift,
    pos: Vec2,
    choice: u16,
    entry_hp: i32,
    review: Option<WaveReview>,
}

impl RiftRun {
    pub(super) fn new(seed: RunSeed) -> Self {
        Self {
            seed,
            state: Rift::Hidden,
            pos: Vec2::ZERO,
            choice: 0,
            entry_hp: 0,
            review: None,
        }
    }
}

impl Sim {
    pub(super) fn reset_rift(&mut self) {
        self.rift = RiftRun::new(self.rift.seed);
    }

    pub(super) fn reveal_rift(&mut self, prop: usize, pos: Vec2) {
        let pillar = 4
            + ((self
                .rift
                .seed
                .0
                .rotate_right((self.wave.act_index % 64) as u32))
                & 1) as usize;
        if self.rift.state == Rift::Hidden && prop == pillar {
            self.rift.state = Rift::Open;
            self.rift.pos = pos;
            push_event(&mut self.events, EventKind::RiftOpen, pos);
        }
    }

    pub(super) fn rift_snapshot(&self) -> Option<RiftSnapshot> {
        (self.rift.state != Rift::Hidden).then_some(RiftSnapshot {
            state: self.rift.state,
            world_pos: self.rift.pos,
        })
    }

    pub(super) fn rift_left(&self) -> Option<u16> {
        match self.rift.state {
            Rift::Trial { left } => Some(left),
            _ => None,
        }
    }

    pub(super) fn rift_choice(&self) -> bool {
        self.rift.choice > 0
            && self.player_pos().distance_squared(self.rift.pos) <= INTERACT_RADIUS.powi(2)
    }

    pub(super) fn offer_rift(&mut self) -> bool {
        if self.rift.state != Rift::Open
            || self.wave.is_final_room(&self.content)
            || !self.player().is_some_and(Combatant::is_alive)
        {
            return false;
        }
        self.rift.choice = CHOICE_FRAMES;
        self.rift.review = Some(self.wave_review());
        true
    }

    /// Handles an active choice or trial in place of regular wave progression.
    pub(super) fn step_rift(&mut self, interact: bool) -> bool {
        if let Some(left) = self.rift_left() {
            let alive = self.player().is_some_and(Combatant::is_alive);
            let won = alive && self.living_enemies() == 0;
            if won || !alive || left <= 1 {
                self.finish_rift(won, alive);
            } else {
                self.rift.state = Rift::Trial { left: left - 1 };
                self.reap_dead();
            }
        } else if self.rift.choice > 0 {
            self.reap_dead();
            if self.player().is_some_and(Combatant::is_alive) {
                if interact && self.rift_choice() && self.start_rift() {
                    self.rift.choice = 0;
                } else {
                    self.rift.choice -= 1;
                    if self.rift.choice == 0 {
                        self.restore_rift_review();
                        self.rift.review = None;
                        self.finish_wave();
                    }
                }
            }
        } else {
            return false;
        }
        self.restore_rift_review();
        true
    }

    fn restore_rift_review(&mut self) {
        if let Some(review) = self.rift.review {
            self.review = review;
            if let Some(p) = self.player_mut() {
                p.wave_damage = review.damage_taken;
            }
        }
    }

    fn start_rift(&mut self) -> bool {
        let mut enemies = self.content.acts[self.wave.act_index]
            .waves
            .iter()
            .flat_map(|wave| &wave.spawns)
            .filter_map(|spawn| {
                self.content.enemies.iter().position(|enemy| {
                    enemy.id == spawn.enemy_id
                        && matches!(enemy.category, jh_core::model::EnemyCategory::Regular)
                })
            })
            .cycle();
        let picks: [Option<usize>; 4] = std::array::from_fn(|_| enemies.next());
        if picks[0].is_none() {
            return false;
        }
        let pos = self.rift.pos;
        for (enemy, offset) in
            picks
                .into_iter()
                .flatten()
                .zip([Vec2::X, Vec2::Y, Vec2::NEG_X, Vec2::NEG_Y])
        {
            self.spawn_enemy(enemy, pos + offset * 210.0);
        }
        self.rift.entry_hp = self.player().map_or(1, |p| p.hp);
        self.rift.state = Rift::Trial { left: TRIAL_FRAMES };
        push_event(&mut self.events, EventKind::RiftStart, pos);
        true
    }

    fn finish_rift(&mut self, won: bool, alive: bool) {
        let recovery_hp = (self.rift.entry_hp / 2).max(1);
        if won {
            self.reap_dead();
            self.shards += 1;
            self.economy.koban += 40;
            self.special_gauge = (self.special_gauge + 0.5).min(1.0);
            if let Some(p) = self.player_mut() {
                p.hp = (p.hp + 25).min(p.max_hp);
            }
        } else if !alive && let Some(p) = self.player_mut() {
            p.hp = recovery_hp;
            p.fighter = FighterState::new();
            p.burn_frames = 0;
            p.shock_frames = 0;
        }
        self.entities.retain(|_, e| match e {
            Entity::Combatant(c) => c.side != Side::Enemy,
            Entity::Projectile(p) => p.side != Side::Enemy,
            Entity::Zone(z) => z.owner != Side::Enemy,
            Entity::Drop(_) => true,
        });
        self.tokens = AttackTokens::new();
        self.rift.state = Rift::Closed { won };
        let kind = if won {
            EventKind::RiftWon
        } else {
            EventKind::RiftLost
        };
        push_event(&mut self.events, kind, self.rift.pos);
        self.restore_rift_review();
        self.rift.review = None;
        self.finish_wave();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sim(seed: u64) -> Sim {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data");
        Sim::new(jh_core::loader::load_content(&path).unwrap(), RunSeed(seed))
    }

    fn offer(s: &mut Sim) {
        s.wave.mark_spawned();
        s.reveal_rift(4, Vec2::ZERO);
        s.wave_delay = 1;
        s.tick(&PlayerInput::none());
        assert!(s.rift_choice());
        assert!(s.run_medals()[0].is_some());
    }

    fn enter(s: &mut Sim) {
        offer(s);
        s.tick(&PlayerInput {
            interact: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.rift_left(), Some(TRIAL_FRAMES));
        assert_eq!(s.living_enemies(), 4);
    }

    #[test]
    fn only_the_seeded_pillar_reveals_the_rift_on_collapse() {
        let mut s = sim(1);
        s.place_props();
        for id in [4, 5] {
            let pos = s.props[id].pos;
            s.damage_prop(id, 60, pos);
            assert!(s.rift_snapshot().is_none());
            for _ in 0..24 {
                s.frame += 1;
                s.step_props();
            }
        }
        assert_eq!(s.rift_snapshot().unwrap().world_pos, s.props[5].pos);
        assert_eq!(
            s.events
                .iter()
                .filter(|e| e.kind == EventKind::RiftOpen)
                .count(),
            1
        );
        s.wave.act_index += 1;
        s.place_props();
        assert!(s.rift_snapshot().is_none());
    }

    #[test]
    fn ignored_choice_expires_without_closing_rift_and_final_room_skips_choice() {
        let mut s = sim(0);
        offer(&mut s);
        s.player_mut().unwrap().body.pos_xy = Vec2::X * 91.0;
        s.tick(&PlayerInput {
            interact: true,
            ..PlayerInput::none()
        });
        assert!(s.rift_left().is_none());
        for _ in 1..CHOICE_FRAMES {
            s.tick(&PlayerInput::none());
        }
        assert!(s.shrine.is_some());
        assert_eq!(s.rift.state, Rift::Open);

        let mut s = sim(0);
        s.wave.act_index = s.content.acts.len() - 1;
        s.wave.wave_index = s.wave.act_wave_count(&s.content) - 1;
        s.reveal_rift(4, Vec2::ZERO);
        s.wave.mark_spawned();
        s.wave_delay = 1;
        s.tick(&PlayerInput::none());
        assert!(s.victory);
        assert!(!s.rift_choice());
    }

    #[test]
    fn trial_death_restores_half_entry_hp_and_cleans_hostile_hazards() {
        let mut s = sim(0);
        s.player_mut().unwrap().hp = 61;
        enter(&mut s);
        let review = s.wave_review();
        let medals = *s.run_medals();
        s.spawn_projectile(Vec2::X * 500.0, Vec2::X, Side::Enemy, 5);
        s.spawn_zone(ZoneKind::Fire, Vec2::ZERO, 30.0, 5, 30, 3, 1, Side::Enemy);
        s.player_mut().unwrap().hurt(1000);
        s.tick(&PlayerInput::none());
        assert_eq!(s.player().unwrap().hp, 30);
        assert!(!s.run_over);
        assert_eq!(s.rift.state, Rift::Closed { won: false });
        assert_eq!(s.living_enemies(), 0);
        assert!(
            !s.entities
                .values()
                .any(|e| matches!(e, Entity::Projectile(_) | Entity::Zone(_)))
        );
        assert!(s.shrine.is_some());
        assert_eq!(s.wave_review(), review);
        assert_eq!(*s.run_medals(), medals);
    }

    #[test]
    fn trial_death_restores_at_least_one_hp() {
        let mut s = sim(0);
        s.player_mut().unwrap().hp = 1;
        enter(&mut s);
        s.player_mut().unwrap().hurt(1);
        s.tick(&PlayerInput::none());
        assert_eq!(s.player().unwrap().hp, 1);
        assert!(!s.run_over);
    }

    #[test]
    fn fault_time_does_not_extend_trial_and_timeout_does_not_drop_loot() {
        let mut s = sim(0);
        enter(&mut s);
        s.rift.state = Rift::Trial { left: 2 };
        s.precision_frames = 60;
        s.tick(&PlayerInput::none());
        assert_eq!(s.rift_left(), Some(1));
        s.tick(&PlayerInput::none());
        assert_eq!(s.rift.state, Rift::Closed { won: false });
        assert!(!s.entities.values().any(|e| matches!(e, Entity::Drop(_))));
    }

    #[test]
    fn winning_rewards_once_and_keeps_wave_review_and_medals() {
        let mut s = sim(0);
        enter(&mut s);
        let mut replay = s.clone();
        let review = s.wave_review();
        let medals = *s.run_medals();
        for trial in [&mut s, &mut replay] {
            trial.special_gauge = 0.8;
            trial.player_mut().unwrap().hp = 80;
            for entity in trial.entities.values_mut() {
                if let Entity::Combatant(c) = entity
                    && c.side == Side::Enemy
                {
                    c.hurt(c.hp);
                }
            }
            trial.tick(&PlayerInput::none());
        }
        assert_eq!(s.events, replay.events);
        assert_eq!(s.rift.state, Rift::Closed { won: true });
        assert_eq!(s.player().unwrap().hp, 100);
        assert_eq!(s.special_gauge, 1.0);
        assert_eq!(s.economy.koban, 40);
        assert_eq!(s.shards, 1);
        assert_eq!(s.wave_review(), review);
        assert_eq!(*s.run_medals(), medals);
        assert!(s.shrine.is_some());
        for _ in 0..60 {
            s.tick(&PlayerInput::none());
        }
        assert_eq!(s.shards, 1);
    }

    #[test]
    fn hidden_rift_preserves_rng_and_clear_timing_on_replay() {
        let mut a = sim(7);
        let mut b = sim(7);
        b.rift.seed = RunSeed(8);
        for _ in 0..WAVE_CLEAR_DELAY_FRAMES + 2 {
            for s in [&mut a, &mut b] {
                s.tick(&PlayerInput::none());
                for e in s.entities.values_mut() {
                    if let Entity::Combatant(c) = e
                        && c.side == Side::Enemy
                    {
                        c.hurt(c.hp);
                    }
                }
            }
            assert_eq!(a.events, b.events);
            assert_eq!(a.snapshot().props, b.snapshot().props);
            assert_eq!(a.wave_review(), b.wave_review());
            assert_eq!(a.run_medals(), b.run_medals());
            assert_eq!(a.rng.clone().random::<u64>(), b.rng.clone().random::<u64>());
        }
        assert!(a.shrine.is_some());
        assert!(a.run_medals()[0].is_some());
    }
}
