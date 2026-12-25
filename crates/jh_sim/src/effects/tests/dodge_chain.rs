use super::*;

// The second hit connects on tick 22. Dodge out of its recovery on 25.
fn cancel_second() -> Sim {
    let mut s = sim(7);
    let key = s.spawn_enemy(red_oni(&s), Vec2::new(84.0, 0.0));
    if let Some(Entity::Combatant(enemy)) = s.entities.get_mut(key) {
        enemy.brain = None;
    }
    for tick in 1..=25 {
        s.tick(&PlayerInput {
            light: tick == 1 || tick == 17,
            dodge: tick == 25,
            ..PlayerInput::none()
        });
    }
    assert!(matches!(
        s.player().unwrap().fighter.action,
        Action::Dodge { elapsed: 0 }
    ));
    assert_eq!(s.light_chain, 2);
    s
}

fn resume(s: &mut Sim, delay: u32) -> bool {
    for _ in 1..delay {
        s.tick(&PlayerInput::none());
    }
    s.tick(&PlayerInput {
        light: true,
        ..PlayerInput::none()
    });
    assert!(matches!(
        s.player().unwrap().fighter.action,
        Action::Attack { .. }
    ));
    s.third_light_dash
}

#[test]
fn only_a_cancelled_first_hit_counts_as_a_dodge_continuation() {
    for cancel in [true, false] {
        let mut s = sim(7);
        let key = s.spawn_enemy(red_oni(&s), Vec2::new(84., 0.));
        if let Entity::Combatant(enemy) = &mut s.entities[key] {
            enemy.brain = None;
        }
        for tick in 1..=24 {
            s.tick(&PlayerInput {
                light: tick == 1,
                dodge: cancel && tick == 9,
                ..PlayerInput::none()
            });
        }
        assert_eq!(s.light_chain, 1);
        assert!(!resume(&mut s, 1));
        assert_eq!(s.light_chain, 2);
        assert_eq!(s.resumed_light, cancel);
    }
}

#[test]
fn review_counts_a_resumed_hit_only_once() {
    let mut s = cancel_second();
    assert_eq!(s.wave_review().max_combo, 2);
    assert!(resume(&mut s, 18));
    assert_eq!(s.wave_review().continuations, 0);
    let at = s.player_pos() + Vec2::new(76., 0.);
    for _ in 0..2 {
        s.spawn_enemy(red_oni(&s), at);
    }
    for _ in 0..12 {
        s.tick(&PlayerInput::none());
    }
    assert_eq!(s.wave_review().continuations, 1);
    assert!(s.wave_review().max_combo >= 4);
}

#[test]
fn secondary_must_be_distinct_and_set_before_play() {
    let mut s = sim(7);
    assert!(!s.equip_secondary("katana_iron"));
    assert!(!s.equip_secondary("missing"));
    assert!(s.equip_secondary("yari_cross"));
    s.tick(&PlayerInput::none());
    assert!(!s.equip_secondary("odachi_heavy"));
}

#[test]
fn dodge_cancel_extends_the_katana_chain_for_exactly_thirty_ticks() {
    assert!(resume(&mut cancel_second(), 30));
    assert!(!resume(&mut cancel_second(), 31));
}

fn after_dodge() -> Sim {
    let mut s = cancel_second();
    for _ in 0..jh_core::constants::DODGE_IFRAME_FRAMES {
        s.tick(&PlayerInput::none());
    }
    assert!(matches!(s.player().unwrap().fighter.action, Action::Idle));
    s
}

#[test]
fn damage_breaks_the_saved_chain() {
    let mut s = after_dodge();
    s.player_mut().unwrap().fighter.enter_hitstun(1);
    assert!(!resume(&mut s, 2));
}

#[test]
fn a_heavy_or_swap_breaks_the_saved_chain() {
    for swap in [false, true] {
        let mut s = after_dodge();
        s.tick(&PlayerInput {
            swap,
            heavy: !swap,
            ..PlayerInput::none()
        });
        assert_eq!(s.light_chain, 0);
    }
}

#[test]
fn a_miss_cannot_cancel_and_an_idle_dodge_cannot_refresh() {
    let mut s = sim(7);
    // Keep the first wave from spawning within reach.
    s.spawn_enemy(red_oni(&s), Vec2::new(-600.0, 0.0));
    for tick in 1..=9 {
        s.tick(&PlayerInput {
            light: tick == 1,
            dodge: tick == 9,
            ..PlayerInput::none()
        });
    }
    assert!(matches!(
        s.player().unwrap().fighter.action,
        Action::Attack { .. }
    ));
    assert_eq!(s.light_swing_end, 0);

    let mut s = after_dodge();
    let end = s.light_swing_end;
    s.tick(&PlayerInput {
        dodge: true,
        ..PlayerInput::none()
    });
    assert!(matches!(
        s.player().unwrap().fighter.action,
        Action::Dodge { .. }
    ));
    assert_eq!(s.light_swing_end, end);
}
