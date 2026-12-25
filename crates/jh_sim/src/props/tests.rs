use super::*;

fn sim() -> Sim {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data");
    let mut s = Sim::new(jh_core::loader::load_content(&path).unwrap(), RunSeed(7));
    s.place_props();
    s.wave.mark_spawned();
    s
}

fn advance(s: &mut Sim, frames: u16) {
    for _ in 0..frames {
        s.frame += 1;
        s.precision_frames = s.precision_frames.saturating_sub(1);
        s.step_props();
    }
}

#[test]
fn swing_hits_a_prop_only_once() {
    let mut s = sim();
    let pos = s.props[4].pos;
    let mut fd = s.weapon_light;
    fd.damage = 10;
    let p = s.player_mut().unwrap();
    p.body.pos_xy = pos;
    assert!(p.fighter.begin_attack(fd));
    for _ in 0..fd.startup_frames {
        p.fighter.tick();
    }
    s.resolve_melee();
    s.resolve_melee();
    assert_eq!(s.props[4].hp, 50);
    assert_eq!(s.special_gauge, 0.0);
    assert!(matches!(
        s.player().unwrap().fighter.action,
        Action::Attack {
            hit_confirmed: false,
            ..
        }
    ));
}

#[test]
fn barrel_chain_gets_a_full_second_fuse() {
    let mut s = sim();
    let center = s.props[2].pos;
    s.props[3].pos = center + Vec2::X * 140.0;
    s.props[0].pos = center - Vec2::X * 140.0;
    s.props[4].pos = center - Vec2::Y * 140.0;
    s.damage_prop(2, 1, center);
    advance(&mut s, 29);
    assert_eq!(s.props[3].state, PropState::Intact);
    advance(&mut s, 1);
    assert_eq!(s.props[3].state, PropState::Fused { progress: 0.0 });
    assert_eq!(s.props[0].state, PropState::Rubble { left: false });
    assert!(matches!(s.props[4].state, PropState::Falling { .. }));
    advance(&mut s, 30);
    assert_eq!(s.props[3].state, PropState::Rubble { left: false });
    assert_eq!(
        s.events
            .iter()
            .filter(|e| e.kind == EventKind::Explosion)
            .count(),
        2
    );
}

#[test]
fn pillar_falls_away_and_hits_only_inside_its_rectangle() {
    let mut s = sim();
    let pos = s.props[5].pos;
    let inside = s.spawn_enemy(0, pos + Vec2::new(-310.0, 55.0));
    let outside = s.spawn_enemy(0, pos + Vec2::new(-310.0, 56.0));
    for key in [inside, outside] {
        let Entity::Combatant(c) = &mut s.entities[key] else {
            unreachable!()
        };
        c.hp = 100;
    }
    s.damage_prop(5, 60, pos + Vec2::X);
    assert_eq!(
        s.props[5].state,
        PropState::Falling {
            progress: 0.0,
            left: true
        }
    );
    advance(&mut s, 24);
    assert!(matches!(&s.entities[inside], Entity::Combatant(c)
        if c.hp == 40 && matches!(c.fighter.action, Action::Hitstun { remaining: GUARD_BREAK_FRAMES })));
    assert!(matches!(&s.entities[outside], Entity::Combatant(c) if c.hp == 100));
    assert!(s.events.contains(&SimEvent {
        kind: EventKind::Collapse,
        pos,
        to: pos - Vec2::X * 320.0
    }));
    assert!(s.shake.length() > 0.0);
}

#[test]
fn dodging_a_collapse_triggers_fault_time_and_slows_the_fuse() {
    let mut s = sim();
    let pos = s.props[5].pos;
    s.damage_prop(5, 60, pos + Vec2::X);
    let at = pos - Vec2::X * 100.0;
    s.player_mut().unwrap().body.pos_xy = at;
    advance(&mut s, 23);
    assert!(s.player_mut().unwrap().fighter.begin_dodge());
    let barrel = s.props[2].pos;
    s.damage_prop(2, 1, barrel);
    advance(&mut s, 1);
    assert_eq!(s.player().unwrap().hp, 100);
    assert_eq!(s.precision_frames, 60);
    assert_eq!(
        s.events
            .iter()
            .filter(|e| e.kind == EventKind::FaultTime)
            .count(),
        1
    );
    assert!(s.events.contains(&SimEvent {
        kind: EventKind::FaultTime,
        pos: at,
        to: at
    }));
    assert_eq!(s.props[2].remaining, 29);
    advance(&mut s, 3);
    assert_eq!(s.props[2].remaining, 29);
    advance(&mut s, 1);
    assert_eq!(s.props[2].remaining, 28);
    advance(&mut s, 56);
    assert_eq!(s.props[2].remaining, 14);
    advance(&mut s, 14);
    assert_eq!(s.props[2].state, PropState::Rubble { left: false });
}

#[test]
fn wave_spawn_preserves_rubble_until_the_next_act() {
    let mut s = sim();
    let pos = s.props[0].pos;
    s.damage_prop(0, 20, pos);
    s.spawn_current_wave();
    assert_eq!(
        s.snapshot().props[0].state,
        PropState::Rubble { left: false }
    );
    s.wave.act_index += 1;
    s.spawn_current_wave();
    assert_eq!(s.snapshot().props[0].state, PropState::Intact);
    assert_eq!(s.snapshot().props[0].since_hit, u32::MAX);
    assert_ne!(s.snapshot().props[0].world_pos, pos);
}

#[test]
fn seeded_props_and_wave_spawns_replay() {
    let mut a = sim();
    let mut b = sim();
    for s in [&mut a, &mut b] {
        s.spawn_current_wave();
        let pos = s.props[2].pos;
        s.damage_prop(2, 1, pos);
    }
    for _ in 0..100 {
        for s in [&mut a, &mut b] {
            s.tick(&PlayerInput::none());
        }
        let a = a.snapshot();
        let b = b.snapshot();
        assert_eq!(a.props, b.props);
        assert_eq!(a.hud.run_medals, b.hud.run_medals);
        assert_eq!(a.events, b.events);
        assert!(
            a.combatants
                .iter()
                .zip(&b.combatants)
                .all(|(a, b)| a.world_pos == b.world_pos)
        );
        assert_eq!(a.combatants.len(), b.combatants.len());
    }
}

#[test]
fn projectile_breaks_a_prop_without_confirming_a_hit() {
    let mut s = sim();
    let pos = s.props[0].pos;
    s.spawn_projectile(pos - Vec2::X * 30.0, Vec2::X, Side::Player, 20);
    s.step_projectiles(FIXED_DT_SEC);
    assert_eq!(s.props[0].state, PropState::Rubble { left: false });
    assert_eq!(s.special_gauge, 0.05);
    assert_eq!(s.wave_review().max_combo, 0);
    assert!(!s.player().unwrap().hitstop.is_frozen());
}

#[test]
fn barrel_damage_counts_for_review_and_dead_enemies_are_reaped() {
    let mut s = sim();
    let pos = s.props[2].pos;
    s.player_mut().unwrap().body.pos_xy = pos;
    let key = s.spawn_enemy(0, pos + Vec2::X);
    let Entity::Combatant(c) = &mut s.entities[key] else {
        unreachable!()
    };
    c.hp = 45;
    s.damage_prop(2, 1, pos);
    advance(&mut s, 30);
    assert_eq!(s.player().unwrap().hp, 85);
    assert_eq!(s.wave_review().damage_taken, 15);
    assert_eq!(s.wave_review().scenery_hits, 1);
    assert_eq!(s.wave_review().broken, 1);
    assert!(s.events.iter().any(|e| e.kind == EventKind::PlayerHurt));
    s.reap_dead();
    assert!(!s.entities.contains_key(key));
    assert!(s.events.iter().any(|e| e.kind == EventKind::EnemyDeath));
    s.update_waves();
    assert!(s.wave_delay > 0);
}

fn rubble(s: &mut Sim, id: usize, pos: Vec2) {
    let p = &mut s.props[id];
    p.pos = pos;
    p.hp = 0;
    p.state = PropState::Rubble { left: false };
}

fn start_finisher(s: &mut Sim) {
    let input = PlayerInput {
        heavy: true,
        move_dir: Vec2::X,
        ..PlayerInput::none()
    };
    s.special_gauge = 1.0;
    s.buffer_input(&input);
    for _ in 0..=s.weapon_heavy.startup_frames {
        s.step_player(&input, FIXED_DT_SEC);
    }
    assert_eq!(s.special_gauge, 0.0);
}

fn sturdy_enemy(s: &mut Sim, pos: Vec2) -> EntityKey {
    let key = s.spawn_enemy(0, pos);
    let Entity::Combatant(c) = &mut s.entities[key] else {
        unreachable!()
    };
    c.hp = 1000;
    c.brain = None;
    key
}

fn hp(s: &Sim, key: EntityKey) -> i32 {
    let Entity::Combatant(c) = &s.entities[key] else {
        unreachable!()
    };
    c.hp
}

#[test]
fn missed_finisher_leaves_rubble() {
    let mut s = sim();
    rubble(&mut s, 0, Vec2::Y * 260.0);
    start_finisher(&mut s);
    s.resolve_melee();
    assert!(matches!(s.props[0].state, PropState::Rubble { .. }));
    assert!(!s.events.iter().any(|e| e.kind == EventKind::RubbleStrike));
}

#[test]
fn finisher_uses_up_to_three_rubble_and_hits_each_target_once() {
    for count in [1, 3, 4] {
        let mut s = sim();
        assert!(s.equip("katana_iron"));
        let positions = [
            Vec2::Y * 260.0,
            -Vec2::Y * 260.0,
            Vec2::Y * 120.0,
            Vec2::Y * 160.0,
        ];
        for (id, pos) in positions.into_iter().take(count).enumerate() {
            rubble(&mut s, id, pos);
        }
        rubble(&mut s, 5, Vec2::Y * 260.01);
        let far = sturdy_enemy(&mut s, Vec2::X * 105.0);
        let near_pos = Vec2::X * 85.0;
        let near = sturdy_enemy(&mut s, near_pos);
        start_finisher(&mut s);
        let mut plain = s.clone();
        for prop in &mut plain.props {
            if matches!(prop.state, PropState::Rubble { .. }) {
                prop.state = PropState::Spent;
            }
        }
        let mut replay = s.clone();
        plain.resolve_melee();
        replay.resolve_melee();
        s.resolve_melee();
        assert_eq!(s.snapshot().props, replay.snapshot().props);
        assert_eq!(s.events, replay.events);
        let used = count.min(3);
        for key in [near, far] {
            assert_eq!(hp(&plain, key) - hp(&s, key), 25 * used as i32);
        }
        assert_eq!(s.wave_review().scenery_hits, 2);
        assert_eq!(s.combo.hits(), plain.combo.hits());
        assert_eq!(s.special_gauge, 0.0);
        let strikes: Vec<_> = s
            .events
            .iter()
            .filter(|e| e.kind == EventKind::RubbleStrike)
            .collect();
        assert_eq!(strikes.len(), used);
        assert!(strikes.iter().all(|event| event.to == near_pos));
        let expected = match count {
            1 => vec![positions[0]],
            3 => vec![positions[2], positions[0], positions[1]],
            _ => vec![positions[2], positions[3], positions[0]],
        };
        assert_eq!(
            strikes.iter().map(|event| event.pos).collect::<Vec<_>>(),
            expected
        );
        assert!(matches!(s.props[5].state, PropState::Rubble { .. }));
        let before = s.events.clone();
        s.resolve_melee();
        assert_eq!(s.events, before);

        s.place_props();
        assert_eq!(s.props[0].state, PropState::Spent);
        s.wave.act_index += 1;
        s.place_props();
        assert_eq!(s.props[0].state, PropState::Intact);
    }
}

#[test]
fn matchlock_finisher_latches_rubble_bonus_on_first_impact() {
    let mut s = sim();
    assert!(s.equip("tanegashima_std"));
    rubble(&mut s, 0, Vec2::Y * 120.0);
    let first_pos = Vec2::X * 150.0;
    let first = sturdy_enemy(&mut s, first_pos);
    let second = sturdy_enemy(&mut s, Vec2::X * 350.0);
    start_finisher(&mut s);
    assert!(matches!(s.props[0].state, PropState::Rubble { .. }));
    for _ in 0..40 {
        s.step_projectiles(FIXED_DT_SEC);
        if hp(&s, first) < 1000 {
            break;
        }
    }
    let damage = 2 * s.weapon_heavy.damage + 25;
    assert_eq!(hp(&s, first), 1000 - damage);
    assert_eq!(hp(&s, second), 1000);
    assert_eq!(s.props[0].state, PropState::Spent);
    rubble(&mut s, 1, -Vec2::Y * 120.0);
    for _ in 0..40 {
        s.step_projectiles(FIXED_DT_SEC);
    }
    assert_eq!(hp(&s, second), 1000 - damage);
    assert_eq!(s.wave_review().scenery_hits, 2);
    assert!(matches!(s.props[1].state, PropState::Rubble { .. }));
    let strikes: Vec<_> = s
        .events
        .iter()
        .filter(|e| e.kind == EventKind::RubbleStrike)
        .collect();
    assert_eq!(strikes.len(), 1);
    assert_eq!(strikes[0].to, first_pos);
    assert_eq!(s.combo.hits(), 2);
    assert_eq!(s.special_gauge, 0.0);
}
