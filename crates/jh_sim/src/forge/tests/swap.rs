use super::*;
use crate::EventKind;
use jh_combat::Action;
use jh_core::constants::DODGE_IFRAME_FRAMES;

#[test]
fn dodge_into_spear_coalesces_presses_and_uses_new_attack() {
    let (mut s, dummy) = dummy_sim(7);
    s.arsenal[1].weapon = weapon_index(&s.content, "yari_cross").unwrap();
    let spear = slot_frame_pair(&s.content, &s.arsenal[1]).0;
    for tick in 1..=25 {
        s.tick(&PlayerInput {
            light: tick == 1 || tick == 17,
            dodge: tick == 25,
            ..PlayerInput::none()
        });
    }
    assert!(matches!(
        s.player().unwrap().fighter.action,
        Action::Dodge { .. }
    ));
    assert_eq!(s.light_chain, 2);
    assert_eq!(dummy_hp(&s, dummy), 10_000 - 36);
    for tick in 1..DODGE_IFRAME_FRAMES {
        s.tick(&PlayerInput {
            swap: tick == 1 || tick == 9,
            light: tick == DODGE_IFRAME_FRAMES - 1,
            ..PlayerInput::none()
        });
        assert_eq!(s.active, 0);
        assert!(s.swap_pending);
    }
    s.tick(&PlayerInput::none());
    assert_eq!(s.active, 1);
    assert!(!s.swap_pending && !s.third_light_dash);
    assert!(matches!(s.player().unwrap().fighter.action,
        Action::Attack { frame_data, elapsed: 0, .. } if frame_data == spear));
    let events: Vec<_> = s.events.iter().map(|e| e.kind).collect();
    assert!(
        events
            .windows(2)
            .any(|w| w == [EventKind::Swap, EventKind::Swing])
    );
    for _ in 0..40 {
        s.tick(&PlayerInput::none());
        assert_eq!(s.active, 1);
    }
    assert_eq!(dummy_hp(&s, dummy), 10_000 - 36 - spear.damage);
}

#[test]
fn simultaneous_swap_and_attack_use_the_new_weapon_in_both_directions() {
    let (mut s, dummy) = dummy_sim(1);
    for (slot, damage) in [(1, 32), (0, 18)] {
        let hp = dummy_hp(&s, dummy);
        s.tick(&PlayerInput {
            light: true,
            swap: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.active, slot);
        for _ in 0..40 {
            s.tick(&PlayerInput::none());
        }
        assert_eq!(dummy_hp(&s, dummy), hp - damage);
    }
}

#[test]
fn shot_keeps_its_damage_after_recoil_and_swap() {
    let (mut s, dummy) = dummy_sim(2);
    assert!(s.equip("tanegashima_std"));
    if let Entity::Combatant(c) = &mut s.entities[dummy] {
        c.body.pos_xy = Vec2::new(540.0, 0.0);
    }
    let gun = s.weapon_light;
    for tick in 0..gun.total_frames() {
        s.tick(&PlayerInput {
            light: tick == 0,
            swap: tick == gun.startup_frames + 1,
            ..PlayerInput::none()
        });
        assert_eq!(s.active, 0);
    }
    assert!(s.player_pos().x < 0.0);
    s.tick(&PlayerInput::none());
    assert_eq!(s.active, 1);
    assert_eq!(dummy_hp(&s, dummy), 10_000);
    for _ in 0..40 {
        s.tick(&PlayerInput::none());
    }
    assert_eq!(dummy_hp(&s, dummy), 10_000 - gun.damage);
}

#[test]
fn delayed_hits_belong_to_the_weapon_that_landed_them() {
    for weapon in ["super_jade_wakizashi", "super_fire_fan_blade"] {
        let (mut s, dummy) = dummy_sim(4);
        assert!(s.equip(weapon));
        s.tick(&PlayerInput {
            light: true,
            ..PlayerInput::none()
        });
        for _ in 0..s.weapon_light.startup_frames {
            s.tick(&PlayerInput::none());
        }
        let dealt = 10_000 - dummy_hp(&s, dummy);
        assert!(dealt > 0);
        // Isolate the pending hit from the usual recovery timing.
        s.swap_weapon();
        if weapon == "super_jade_wakizashi" {
            for _ in 0..=crate::DUAL_WIELD_SECOND_HIT_FRAMES {
                s.tick(&PlayerInput::none());
            }
            assert_eq!(dummy_hp(&s, dummy), 10_000 - 2 * dealt);
        } else {
            let Entity::Combatant(c) = &mut s.entities[dummy] else {
                unreachable!()
            };
            assert!(c.wall_ignite);
            while c.hitstop.is_frozen() {
                c.hitstop.tick();
            }
            c.fighter.enter_hitstun(30);
            c.body.pos_xy.x = s.arena.max_x - 5.0;
            c.body.vel_xy.x = 1000.0;
            s.tick(&PlayerInput::none());
            assert!(s.events.iter().any(|e| e.kind == EventKind::FireIgnite));
        }
    }
}

#[test]
fn pending_swap_does_not_cross_a_shrine_or_death() {
    for death in [false, true] {
        let mut s = sim(3);
        s.tick(&PlayerInput {
            heavy: true,
            ..PlayerInput::none()
        });
        s.tick(&PlayerInput {
            swap: true,
            ..PlayerInput::none()
        });
        assert!(s.swap_pending);
        if death {
            s.player_mut().unwrap().hurt(1000);
        } else {
            kill_all_enemies(&mut s);
            s.wave_delay = 1;
        }
        s.tick(&PlayerInput::none());
        assert_eq!(s.player_dead, death);
        assert_eq!(s.shrine.is_some(), !death);
        assert!(!s.swap_pending);
        assert_eq!(s.active, 0);
    }
}
