use super::*;

#[test]
fn wave_damage_survives_healing_and_stops_at_death() {
    let mut s = sim(1);
    let player = s.player_mut().unwrap();
    player.hurt(12);
    player.hp += 6;
    player.hurt(500);
    s.tick(&PlayerInput::none());
    let result = s.snapshot();
    assert!(result.run_over && !result.victory);
    assert_eq!(result.hud.review.damage_taken, 106);
    assert_eq!(result.hud.run_medals, [None; RUN_WAVE_COUNT]);
    assert_eq!(result.hud.medal, None);
    assert_eq!(result.hud.review.grade(), "苦戰");
    assert_eq!(sim(1).wave_review(), WaveReview::default());
}

#[test]
fn shrine_holds_review_until_next_act() {
    let mut s = sim(2);
    s.wave.wave_index = s.wave.act_wave_count(&s.content) - 1;
    s.player_mut().unwrap().hurt(8);
    assert!(s.open_shrine());
    let review = s.wave_review();
    assert_eq!(review.grade(), "上");
    for _ in 0..60 {
        s.tick(&PlayerInput::none());
        assert_eq!(s.snapshot().hud.review, review);
    }
    for light in [true, false, true] {
        s.tick(&PlayerInput {
            light,
            ..Default::default()
        });
    }
    assert_eq!(s.wave.act_index, 1);
    assert_eq!(s.wave_review(), WaveReview::default());
}

#[test]
fn final_wave_keeps_review_and_does_not_open_shrine() {
    let mut s = sim(3);
    s.wave.act_index = s.content.acts.len() - 1;
    s.wave.wave_index = s.wave.act_wave_count(&s.content) - 1;
    s.wave.mark_spawned();
    s.wave_delay = 1;
    s.player_mut().unwrap().hurt(24);
    s.tick(&PlayerInput::none());
    let result = s.snapshot();
    assert!(result.victory && result.shrine.is_none());
    assert_eq!(result.hud.review.damage_taken, 24);
    assert_eq!(result.hud.medal, Some(result.hud.review.medal()));
    assert_eq!(result.hud.run_medals[RUN_WAVE_COUNT - 1], result.hud.medal);
    assert_eq!(result.hud.review.grade(), "中");
}

#[test]
fn medal_at_every_score_and_component_boundary() {
    use Medal::*;
    let ranks = [
        Gravel, Gravel, Bronze, Bronze, Steel, Steel, Gold, Platinum, Pure,
    ];
    for (damage_taken, damage) in [(0, 3), (1, 2), (8, 2), (9, 1), (24, 1), (25, 0)] {
        for (ticks, time) in [(479, 2), (480, 2), (481, 1), (960, 1), (961, 0)] {
            for (max_combo, combo) in [(1, 0), (2, 1), (3, 1), (4, 2), (5, 2)] {
                for (scenery_hits, scenery) in [(0, 0), (1, 1), (2, 1)] {
                    let review = WaveReview {
                        damage_taken,
                        ticks,
                        enemies: 2,
                        max_combo,
                        scenery_hits,
                        broken: 5,
                        ..WaveReview::default()
                    };
                    assert_eq!(
                        review.medal(),
                        ranks[damage + time + combo + scenery],
                        "{review:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn battle_ticks_count_during_fault_time_but_not_during_clear_delay_or_shrine() {
    let mut s = sim(4);
    s.tick(&PlayerInput::none());
    assert_eq!(s.wave_review().ticks, 0);
    assert_eq!(s.wave_review().enemies, s.living_enemies() as u32);
    s.precision_frames = 60;
    s.tick(&PlayerInput::none());
    assert_eq!(s.precision_frames, 59);
    assert_eq!(s.wave_review().ticks, 1);
    for entity in s.entities.values_mut() {
        if let Entity::Combatant(c) = entity
            && c.side == Side::Enemy
        {
            c.hurt(c.hp);
        }
    }
    for _ in 0..WAVE_CLEAR_DELAY_FRAMES {
        s.tick(&PlayerInput::none());
    }
    assert_eq!(s.wave_review().ticks, 1);
    assert!(s.shrine.is_some());
    let before = s.snapshot().hud;
    assert!(before.medal.is_some());
    for _ in 0..60 {
        s.tick(&PlayerInput::none());
    }
    assert_eq!(s.wave_review().ticks, 1);
    for light in [true, false, true] {
        s.tick(&PlayerInput {
            light,
            ..PlayerInput::none()
        });
    }
    assert_eq!(s.wave_review(), WaveReview::default());
    assert_eq!(s.snapshot().hud.run_medals, before.run_medals);
    s.tick(&PlayerInput::none());
    assert!(s.wave_review().enemies > 0);
    assert_eq!(s.wave_review().ticks, 0);
    assert_eq!(s.snapshot().hud.medal, None);
}

#[test]
fn awards_are_written_once_and_the_act_average_rounds_up() {
    let mut s = sim(5);
    let count = s.wave.act_wave_count(&s.content);
    assert_eq!(count, 4);
    for (wave, medal) in [Medal::Bronze, Medal::Bronze, Medal::Bronze, Medal::Gold]
        .into_iter()
        .enumerate()
    {
        s.wave.wave_index = wave;
        s.review = WaveReview {
            enemies: 2,
            ticks: 1200,
            ..WaveReview::default()
        };
        if medal == Medal::Gold {
            s.review.ticks = 10;
            s.review.max_combo = 2;
        }
        s.record_wave_medal();
        assert_eq!(s.run_medals()[wave], Some(medal));
        s.review.scenery_hits = 1;
        s.record_wave_medal();
        assert_eq!(s.run_medals()[wave], Some(medal));
    }
    assert_eq!(s.snapshot().hud.act_medal, Some(Medal::Steel));
}

#[test]
fn dying_on_the_clear_tick_preserves_earlier_medals() {
    let mut s = sim(6);
    s.record_wave_medal();
    let first = s.run_medals()[0];
    s.wave.wave_index = 1;
    s.wave.mark_spawned();
    s.wave_delay = 1;
    s.player_mut().unwrap().hurt(1000);
    s.tick(&PlayerInput::none());
    assert!(s.player_dead);
    assert!(first.is_some());
    assert_eq!(s.run_medals()[0], first);
    assert_eq!(s.run_medals()[1], None);
}

#[test]
fn medal_titles_are_the_shipped_names() {
    use Medal::*;
    assert_eq!(
        [Gravel, Bronze, Steel, Gold, Platinum, Pure].map(Medal::title),
        ["礫岩", "青銅", "精鋼", "黃金", "白金", "純白金"]
    );
}

#[test]
fn chapter_start_sets_wave_and_koban_and_hides_map_on_first_tick() {
    for (act, koban) in [(0, 0), (1, 60), (2, 120)] {
        let mut s = sim(1);
        assert!(!s.start_at_act(3));
        assert!(s.start_at_act(act));
        assert_eq!(s.snapshot().map.unwrap().selected, act);
        assert_eq!(s.wave.wave_index, 0);
        assert_eq!(s.economy.koban, koban);
        assert_eq!(s.economy.soulfire, 0);
        s.tick(&PlayerInput::none());
        assert_eq!(s.wave.act_index, act);
        assert_eq!(s.wave.wave_index, 0);
        assert!(s.living_enemies() > 0);
        assert!(s.snapshot().map.is_none());
        assert!(!s.start_at_act(0));
    }
}

#[test]
fn explicitly_starting_first_act_preserves_seeded_replay() {
    let mut a = sim(16);
    let mut b = sim(16);
    assert!(b.start_at_act(0));
    for _ in 0..300 {
        a.tick(&PlayerInput::none());
        b.tick(&PlayerInput::none());
        assert_eq!(a.events, b.events);
        assert_eq!(a.run_medals(), b.run_medals());
        assert_eq!(a.rng.clone().random::<u64>(), b.rng.clone().random::<u64>());
        assert_eq!(a.snapshot().props, b.snapshot().props);
    }
}
