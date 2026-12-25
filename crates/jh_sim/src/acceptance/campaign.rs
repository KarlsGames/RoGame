//! Release-only controller test. Look ahead on disposable copies, then play
//! the selected inputs on one uninterrupted run with the shipped rules.
use super::*;

const STEP: u32 = 12;

fn target(s: &Sim) -> Vec2 {
    let pos = s.player_pos();
    s.entities
        .values()
        .filter_map(|e| match e {
            Entity::Combatant(c) if c.side == Side::Enemy && c.hp > 0 => Some(c.body.pos_xy - pos),
            _ => None,
        })
        .min_by(|a, b| a.length_squared().total_cmp(&b.length_squared()))
        .unwrap_or_default()
}

fn score(s: &Sim, press: bool) -> f32 {
    let hp = s.player().map_or(0, |p| p.hp);
    let enemies: i32 = s
        .entities
        .values()
        .filter_map(|e| match e {
            Entity::Combatant(c) if c.side == Side::Enemy => Some(c.hp.max(0)),
            _ => None,
        })
        .sum();
    let caution = if press { 1 } else { 15 };
    // Losing the run is worse than any damage dealt along the way.
    let risk = if s.player_dead {
        100_000
    } else {
        30_i32.saturating_sub(hp).max(0) * 20
    };
    let distance = target(s).length();
    let spacing = if s.player_gun && enemies > 0 {
        (distance - 240.0).abs()
    } else {
        distance
    };
    (hp * caution - enemies - risk) as f32 - spacing * 0.08
}

fn choose(s: &Sim, press: bool) -> PlayerInput {
    let d = target(s).normalize_or_zero().round();
    let options = [
        PlayerInput {
            move_dir: d,
            light: true,
            ..Default::default()
        },
        PlayerInput {
            move_dir: d,
            heavy: true,
            ..Default::default()
        },
        PlayerInput {
            move_dir: d,
            ..Default::default()
        },
        PlayerInput {
            move_dir: d,
            parry: true,
            ..Default::default()
        },
        PlayerInput {
            move_dir: d,
            dodge: true,
            ..Default::default()
        },
        PlayerInput {
            move_dir: d.perp(),
            dodge: true,
            ..Default::default()
        },
        PlayerInput {
            move_dir: -d,
            dodge: true,
            ..Default::default()
        },
    ];
    // A nearby boss can hide a clear shot at a more distant enemy.
    let gun_shots = s
        .entities
        .values()
        .filter_map(|entity| match entity {
            Entity::Combatant(c) if c.side == Side::Enemy && c.is_alive() && s.player_gun => {
                Some((c.body.pos_xy - s.player_pos()).normalize_or_zero().round())
            }
            _ => None,
        })
        .flat_map(|move_dir| {
            [false, true].map(move |heavy| PlayerInput {
                move_dir,
                heavy,
                light: !heavy,
                ..Default::default()
            })
        });
    let kite = [d.perp(), -d.perp(), -d, Vec2::X * d.x, Vec2::Y * d.y]
        .into_iter()
        .filter(|_| s.player_gun)
        .map(|move_dir| PlayerInput {
            move_dir,
            ..Default::default()
        });
    options
        .into_iter()
        .chain(gun_shots)
        .chain(kite)
        .max_by_key(|input| {
            let mut trial = s.clone();
            let walk = PlayerInput {
                move_dir: input.move_dir,
                ..Default::default()
            };
            for i in 0..3 * STEP {
                trial.tick(if i.is_multiple_of(STEP) { input } else { &walk });
                if trial.run_over || trial.shrine.is_some() {
                    break;
                }
            }
            (score(&trial, press) * 100.0) as i32
        })
        .unwrap()
}

// Try one approach followed by two aimed strikes, then execute the whole
// plan so the next decision cannot repeatedly discard its attack phase.
fn recover(s: &Sim) -> [PlayerInput; 3] {
    let aim = target(s).normalize_or_zero();
    let mut best = (
        f32::NEG_INFINITY,
        std::array::from_fn(|_| PlayerInput::none()),
    );
    for direction in [
        Vec2::ZERO,
        aim,
        aim.perp(),
        -aim.perp(),
        -aim,
        Vec2::X,
        Vec2::NEG_X,
    ] {
        for opening in 0..4 {
            let first = PlayerInput {
                move_dir: direction,
                dodge: opening == 1,
                light: opening == 2,
                heavy: opening == 3,
                ..Default::default()
            };
            for heavy in [false, true] {
                let mut trial = s.clone();
                let mut plan = std::array::from_fn(|_| first.clone());
                for (step, input) in plan.iter_mut().enumerate() {
                    if step > 0 {
                        *input = PlayerInput {
                            move_dir: target(&trial).normalize_or_zero(),
                            light: !heavy,
                            heavy,
                            ..Default::default()
                        };
                    }
                    for i in 0..STEP {
                        let walk = PlayerInput {
                            move_dir: input.move_dir,
                            ..Default::default()
                        };
                        trial.tick(if i == 0 { input } else { &walk });
                    }
                }
                let value = score(&trial, true);
                if value > best.0 {
                    best = (value, plan);
                }
            }
        }
    }
    best.1
}

fn shrine_input(s: &Sim, shrine: Shrine) -> PlayerInput {
    let mut input = PlayerInput::none();
    if shrine.frames.is_multiple_of(2) {
        let best = shrine
            .cards
            .iter()
            .position(|&i| s.content.upgrades[i].id == "affix_keen")
            .unwrap_or(0);
        if s.fox_reward {
            input.light = true;
        } else if shrine.cursor != best && shrine.picked.is_none() {
            input.move_dir.x = if best > shrine.cursor { 1.0 } else { -1.0 };
        } else if matches!(s.snapshot().shrine.unwrap().forge, ForgeStep::Level { .. }) {
            input.heavy = true;
        } else {
            input.light = true;
        }
    }
    input
}

#[test]
#[ignore = "full campaign, run in release mode"]
fn weapon_campaign() {
    let data = content();
    assert_eq!(data.weapons.len(), 11);
    for seed in [20261222, 1] {
        for w in &data.weapons {
            play(seed, &w.id, false);
        }
    }
}

#[test]
#[ignore = "dual arsenal through all thirteen rooms"]
fn dual_campaign() {
    play(20261222, "tanegashima_std", true);
    play(20261222, "katana_iron", true);
}

fn play(seed: u64, id: &str, dual: bool) {
    let mut s = sim(seed);
    assert!(s.equip(id));
    if dual && id == "katana_iron" {
        assert!(s.equip_secondary("yari_cross"));
    }
    let mut queued = false;
    let mut swaps = 0;
    let mut precision = 0;
    let mut reports = 0;
    let mut last_hit = 0;
    let mut movement = Vec2::ZERO;
    let mut recovery = std::collections::VecDeque::new();
    let mut room = None;
    let mut rooms = 0;
    while !s.run_over && s.frame < 54000 {
        let current = (s.wave.act_index, s.wave.wave_index);
        if room != Some(current) {
            rooms += 1;
            queued = false;
            last_hit = s.frame;
            recovery.clear();
            room = Some(current);
            assert_eq!(
                s.wave_review(),
                WaveReview {
                    enemies: s.living_enemies() as u32,
                    ..WaveReview::default()
                }
            );
            println!(
                "{} {}-{} frame={} hp={}",
                id,
                current.0 + 1,
                current.1 + 1,
                s.frame,
                s.player().unwrap().hp
            );
        }
        let mut input = if let Some(shrine) = s.shrine {
            shrine_input(&s, shrine)
        } else if s.frame.is_multiple_of(STEP) {
            let action = if let Some(input) = recovery.pop_front() {
                input
            } else if s.frame - last_hit > 240 {
                recovery = recover(&s).into();
                recovery.pop_front().unwrap()
            } else {
                choose(&s, s.precision_frames > 0)
            };

            movement = action.move_dir;
            action
        } else {
            PlayerInput {
                move_dir: movement,
                ..Default::default()
            }
        };
        if dual
            && !queued
            && s.shrine.is_none()
            && matches!(s.player().unwrap().fighter.action, Action::Attack { .. })
        {
            input.swap = true;
            queued = true;
        }
        let slot = s.active;
        let previously_open = s.shrine.is_some();
        let was_slow = s.precision_frames > 0;
        s.tick(&input);
        if s.events.iter().any(|e| e.kind == EventKind::PlayerHurt) {
            recovery.clear();
        }
        if s.events
            .iter()
            .any(|e| matches!(e.kind, EventKind::LightHit | EventKind::HeavyHit))
        {
            last_hit = s.frame;
        }
        swaps += usize::from(s.active != slot);
        precision += usize::from(!was_slow && s.precision_frames > 0);
        if (!previously_open && s.shrine.is_some()) || s.run_over {
            let hud = s.snapshot().hud;
            let review = hud.review;
            reports += 1;
            println!(
                "review seed={seed} {id} dual={dual} wave={rooms} combo={} damage={} chains={} medal={:?} ticks={} enemies={} scenery_hits={} broken={}",
                review.max_combo,
                review.damage_taken,
                review.continuations,
                hud.medal,
                review.ticks,
                review.enemies,
                review.scenery_hits,
                review.broken
            );
        }
        assert_invariants(&s);
        if !dual {
            assert_eq!(s.content.weapons[s.arsenal[s.active].weapon].id, id);
        }
    }
    if !s.victory {
        println!(
            "FAIL seed={seed} weapon={id} dual={dual} act={} wave={} player_dead={} last_hit={} player={:?}",
            s.wave.act_index + 1,
            s.wave.wave_index + 1,
            s.player_dead,
            last_hit,
            s.player_pos()
        );
        for e in s.entities.values() {
            if let Entity::Combatant(c) = e
                && c.side == Side::Enemy
                && c.is_alive()
            {
                println!(
                    "FAIL enemy={} hp={} pos={:?} action={:?}",
                    c.def_index
                        .map_or("?", |i| s.content.enemies[i].id.as_str()),
                    c.hp,
                    c.body.pos_xy,
                    c.fighter.action
                );
            }
        }
    }
    println!(
        "{id} victory={} ticks={} hp={} remaining={} swaps={swaps} precision={precision} dual={dual}",
        s.victory,
        s.frame,
        s.player().map_or(0, |p| p.hp),
        s.living_enemies()
    );
    assert_eq!(
        rooms,
        13,
        "{id} stopped in act {} wave {}",
        s.wave.act_index + 1,
        s.wave.wave_index + 1
    );
    assert_eq!(reports, 13);
    assert_eq!(swaps, if dual { 13 } else { 0 });
    assert!(s.run_over && s.victory && !s.player_dead && s.living_enemies() == 0);
}
