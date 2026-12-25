use super::*;

fn swing(s: &mut Sim, id: &str, pos: Vec2) -> EntityKey {
    let index = s.content.enemies.iter().position(|e| e.id == id).unwrap();
    let key = s.spawn_enemy(index, pos);
    let Entity::Combatant(c) = &mut s.entities[key] else {
        unreachable!()
    };
    c.brain = None;
    c.facing = Vec2::NEG_X;
    let mut fd = enemy_melee_frame_data();
    fd.active_frames = 40;
    assert!(c.fighter.begin_attack(fd));
    key
}

#[test]
fn dodging_a_telegraph_is_not_dodging_a_strike() {
    let mut s = sim(7);
    s.wave.mark_spawned();
    let index = s
        .content
        .enemies
        .iter()
        .position(|e| e.id == "ashigaru_spear")
        .unwrap();
    let key = s.spawn_enemy(index, Vec2::new(100.0, 0.0));
    s.tick(&PlayerInput {
        dodge: true,
        ..PlayerInput::none()
    });
    assert!(matches!(&s.entities[key], Entity::Combatant(c) if c.telegraphing));
    assert!(s.player().unwrap().fighter.is_invulnerable());
    assert_eq!(s.precision_frames, 0);
}

#[test]
fn precision_requires_an_actual_hit_on_the_first_eight_dodge_ticks() {
    for elapsed in 0..=8 {
        let mut s = sim(7);
        let p = s.player_mut().unwrap();
        assert!(p.fighter.begin_dodge());
        for _ in 0..elapsed {
            p.fighter.tick();
        }
        s.resolve_melee();
        assert_eq!(s.precision_frames, 0);
        swing(&mut s, "ashigaru_spear", Vec2::new(100.0, 60.0));
        s.resolve_melee();
        assert_eq!(s.precision_frames, 0);
        for _ in 0..2 {
            swing(&mut s, "ashigaru_spear", Vec2::new(100.0, 0.0));
        }
        s.resolve_melee();
        assert_eq!(s.precision_frames, if elapsed < 8 { 60 } else { 0 });
        assert_eq!(s.player().unwrap().hp, 100);
        assert_eq!(s.special_gauge, 0.0);
    }
}

#[test]
fn dodged_wheel_contact_cannot_pay_for_a_second_parry() {
    let mut s = sim(7);
    swing(&mut s, "wanyudo", Vec2::new(35.0, 0.0));
    let p = s.player_mut().unwrap();
    assert!(p.fighter.begin_dodge());
    s.resolve_melee();
    assert_eq!(s.precision_frames, 60);
    let p = s.player_mut().unwrap();
    for _ in 0..12 {
        p.fighter.tick();
    }
    assert!(p.fighter.begin_parry());
    s.resolve_melee();
    assert_eq!(s.special_gauge, 0.0);
    assert_eq!(s.slowmo_frames, 0);
}

#[test]
fn swept_bullet_and_fire_only_reward_the_contact_tick() {
    let mut s = sim(7);
    assert!(s.player_mut().unwrap().fighter.begin_dodge());
    s.spawn_projectile(Vec2::new(30.0, 0.0), Vec2::NEG_X, Side::Enemy, 20);
    s.step_projectiles(FIXED_DT_SEC);
    assert_eq!(s.precision_frames, 60);
    assert!(
        !s.entities
            .values()
            .any(|e| matches!(e, Entity::Projectile(_)))
    );
    assert_eq!(s.player().unwrap().hp, 100);

    let mut s = sim(7);
    s.spawn_zone(ZoneKind::Fire, Vec2::ZERO, 80.0, 2, 20, 5, 2, Side::Enemy);
    assert!(s.player_mut().unwrap().fighter.begin_dodge());
    s.step_zones(FIXED_DT_SEC);
    assert_eq!(s.precision_frames, 0);
    s.step_zones(FIXED_DT_SEC);
    assert_eq!(s.precision_frames, 60);
    s.precision_frames = 56;
    for _ in 0..2 {
        s.step_zones(FIXED_DT_SEC);
    }
    assert_eq!(s.precision_frames, 56);
    assert_eq!(s.player().unwrap().hp, 100);
}

#[test]
fn enemy_clock_quarters_for_sixty_ticks_without_slowing_player() {
    let mut s = sim(7);
    s.wave.mark_spawned();
    let wheel = swing(&mut s, "wanyudo", Vec2::new(600.0, 0.0));
    for side in [Side::Enemy, Side::Player] {
        s.spawn_projectile(Vec2::new(0.0, 200.0), Vec2::X, side, 20);
    }
    // Keep both test shots observable after the 60th tick.
    for entity in s.entities.values_mut() {
        if let Entity::Projectile(shot) = entity {
            shot.life_frames += 1;
        }
    }
    let mut normal = s.clone();
    let input = PlayerInput {
        move_dir: Vec2::Y,
        ..PlayerInput::none()
    };
    s.precision_frames = 60;
    for _ in 0..15 {
        normal.tick(&input);
        for _ in 0..4 {
            s.tick(&input);
        }
    }
    let Entity::Combatant(slow) = &s.entities[wheel] else {
        unreachable!()
    };
    let Entity::Combatant(fast) = &normal.entities[wheel] else {
        unreachable!()
    };
    assert!(slow.body.pos_xy.x < 600.0);
    assert_eq!(slow.body.pos_xy, fast.body.pos_xy);
    assert_eq!(slow.fighter.action, fast.fighter.action);
    assert_eq!(s.precision_frames, 0);
    assert!((s.player_pos().y - 4.0 * normal.player_pos().y).abs() < 0.01);
    let mut shots = 0;
    for (key, entity) in s.entities.iter() {
        if let Entity::Projectile(p) = entity {
            shots += 1;
            let Entity::Projectile(q) = &normal.entities[key] else {
                unreachable!()
            };
            let ratio = if p.side == Side::Player { 4.0 } else { 1.0 };
            assert!((p.pos_xy.x - ratio * q.pos_xy.x).abs() < 0.01);
        }
    }
    assert_eq!(shots, 2);
}
