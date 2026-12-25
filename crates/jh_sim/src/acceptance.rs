//! Spec §9 acceptance criteria, exercised end-to-end against the real shipped
//! content (`assets/data/*.ron`). These are in-crate tests so they can drive
//! private seams (`step_enemies`, `spawn_drop`, `enemy_melee_frame_data`) for
//! frame-precise setups; the public-API content counts (11 weapons / 12
//! enemies) are covered by `jh_core`'s `tests/content.rs`.
//!
//! §9 targets proven here:
//! * Feel — input→startup ≤ 2 frames; Z > 95 px evades ground slashes;
//!   matchlock zero-tunneling within 680 px; 壁咚 once per combo + 18% crash.
//! * Parry — perfect parry: gauge +25%, heal 6%, slow-mo, attacker stagger,
//!   and lead-ball reflect.
//! * Stability — 10 000-frame fixed-seed fuzz: no panic, no NaN, no wall escape.
//! * Siege — ≤ 2 simultaneous melee attackers (attack-token quota).
//! * Perf — 30 enemies + 60 drops stress load runs clean (and ≤ 4 ms/tick in
//!   the `--release --ignored` bench).

use std::path::PathBuf;
use std::time::Instant;

use jh_core::constants::{
    ATTACK_TOKEN_MELEE_MAX, ATTACK_TOKEN_RANGED_MAX, HITSTOP_LIGHT_FRAMES, PARRY_HEAL_FRACTION,
    PARRY_SLOWMO_DURATION_SEC, PARRY_SPECIAL_GAIN,
};
use rand::SeedableRng;

use super::*;

mod campaign;
mod review_tests;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn data_dir() -> PathBuf {
    // Crates run with cwd = crate dir; shipped assets live at the workspace root.
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data")
}

fn content() -> GameContent {
    jh_core::loader::load_content(&data_dir()).expect("shipped content must load + validate")
}

fn sim(seed: u64) -> Sim {
    Sim::new(content(), RunSeed(seed))
}

/// Index of the first non-ranged (melee) enemy definition.
fn first_melee_enemy(content: &GameContent) -> usize {
    content
        .enemies
        .iter()
        .position(|e| !e.behavior.ranged)
        .unwrap_or(0)
}

/// Index of the first ranged enemy definition.
fn first_ranged_enemy(content: &GameContent) -> usize {
    content
        .enemies
        .iter()
        .position(|e| e.behavior.ranged)
        .unwrap_or(0)
}

/// Index of the 足輕槍兵 — the thrust spearman (spec §7).
fn spear_def(content: &GameContent) -> usize {
    content
        .enemies
        .iter()
        .position(|e| e.id == "ashigaru_spear")
        .unwrap_or_else(|| panic!("ashigaru_spear must ship in the content"))
}

/// Index of the 火繩槍足輕 — the aimed-shot gunner (spec §7).
fn gunner_def(content: &GameContent) -> usize {
    content
        .enemies
        .iter()
        .position(|e| e.id == "ashigaru_gunner")
        .unwrap_or_else(|| panic!("ashigaru_gunner must ship in the content"))
}

/// Index of the 影眾忍者 — the teleporting ninja (spec §7).
fn ninja_def(content: &GameContent) -> usize {
    content
        .enemies
        .iter()
        .position(|e| e.id == "shinobi")
        .unwrap_or_else(|| panic!("shinobi must ship in the content"))
}

/// Index of the 僧兵 — the windmill-sweeping monk (spec §7).
fn monk_def(content: &GameContent) -> usize {
    content
        .enemies
        .iter()
        .position(|e| e.id == "sohei_monk")
        .unwrap_or_else(|| panic!("sohei_monk must ship in the content"))
}

/// Index of the 鴉天狗 — the diving crow tengu (spec §7).
fn tengu_def(content: &GameContent) -> usize {
    content
        .enemies
        .iter()
        .position(|e| e.id == "crow_tengu")
        .unwrap_or_else(|| panic!("crow_tengu must ship in the content"))
}

/// Index of the 輪入道 — the wall-bouncing rolling wheel (spec §7).
fn wanyudo_def(content: &GameContent) -> usize {
    content
        .enemies
        .iter()
        .position(|e| e.id == "wanyudo")
        .unwrap_or_else(|| panic!("wanyudo must ship in the content"))
}

/// Index of the 雪女 — the ice-field-casting snow woman (spec §7).
fn yuki_def(content: &GameContent) -> usize {
    content
        .enemies
        .iter()
        .position(|e| e.id == "yuki_onna")
        .unwrap_or_else(|| panic!("yuki_onna must ship in the content"))
}

fn random_input(rng: &mut ChaCha8Rng) -> PlayerInput {
    PlayerInput {
        move_dir: Vec2::new(
            rng.random_range(-1.0f32..1.0),
            rng.random_range(-1.0f32..1.0),
        ),
        light: rng.random_range(0.0f32..1.0) < 0.12,
        heavy: rng.random_range(0.0f32..1.0) < 0.05,
        dodge: rng.random_range(0.0f32..1.0) < 0.10,
        parry: rng.random_range(0.0f32..1.0) < 0.10,
        interact: rng.random_range(0.0f32..1.0) < 0.05,
        swap: rng.random_range(0.0f32..1.0) < 0.05,
    }
}

/// §9 stability invariants: every coordinate finite, every combatant inside the
/// arena (no wall escape), nothing sunk below the ground plane.
fn assert_invariants(sim: &Sim) {
    let a = sim.arena;
    for (_, ent) in sim.entities.iter() {
        let (pos, z) = match ent {
            Entity::Combatant(c) => (c.body.pos_xy, c.body.pos_z),
            Entity::Projectile(p) => (p.pos_xy, p.pos_z),
            Entity::Drop(d) => (d.pos_xy, d.pos_z),
            Entity::Zone(z) => (z.pos_xy, 0.0), // zones live on the ground plane
        };
        assert!(
            pos.x.is_finite() && pos.y.is_finite() && z.is_finite(),
            "coordinates must stay finite (no NaN): pos=({}, {}) z={}",
            pos.x,
            pos.y,
            z
        );
        assert!(z >= -0.5, "nothing sinks below the ground plane (z={})", z);
        if let Entity::Combatant(_) = ent {
            assert!(
                pos.x >= a.min_x - 1.0
                    && pos.x <= a.max_x + 1.0
                    && pos.y >= a.min_y - 1.0
                    && pos.y <= a.max_y + 1.0,
                "combatant escaped the arena at ({}, {})",
                pos.x,
                pos.y
            );
        }
    }
}

/// 30 enemies + 60 drops spread through the arena (§9 stress load).
fn stress_sim(seed: u64) -> Sim {
    let mut sim = sim(seed);
    let melee = first_melee_enemy(&sim.content);
    for i in 0..30 {
        let a = i as f32 * 0.7;
        sim.spawn_enemy(
            melee,
            Vec2::new(a.cos(), a.sin()) * (150.0 + i as f32 * 8.0),
        );
    }
    for i in 0..60 {
        let a = i as f32 * 1.1;
        sim.spawn_drop(
            Vec2::new(a.cos(), a.sin()) * (100.0 + i as f32 * 5.0),
            DropPayload::Koban(1),
            false,
        );
    }
    sim
}

/// Keep the player alive and the run going so a soak exercises the live loop.
fn god_mode(sim: &mut Sim) {
    if let Some(p) = sim.player_mut() {
        p.hp = p.max_hp;
        if p.fighter.is_dead() {
            p.fighter.action = Action::Idle;
        }
    }
    if sim.run_over {
        sim.run_over = false;
        sim.player_dead = false;
        sim.victory = false;
    }
}

// ---------------------------------------------------------------------------
// Feel — spec §9 (line 377)
// ---------------------------------------------------------------------------

/// §7: the special tag is read once at spawn into a typed variant; the
/// player carries none.
#[test]
fn spawn_enemy_reads_the_special_tag() {
    let mut sim = sim(1);
    let spear = sim
        .content
        .enemies
        .iter()
        .position(|e| e.id == "ashigaru_spear")
        .unwrap_or_else(|| panic!("ashigaru_spear missing from shipped content"));
    let key = sim.spawn_enemy(spear, Vec2::new(200.0, 0.0));
    let Entity::Combatant(c) = &sim.entities[key] else {
        panic!("spawn_enemy must insert a combatant");
    };
    assert_eq!(c.special, Some(EnemySpecial::Thrust));
    assert_eq!(sim.player().and_then(|p| p.special), None);
}

#[test]
fn light_attack_starts_within_2_frames() {
    let mut sim = sim(1);
    let input = PlayerInput {
        light: true,
        ..PlayerInput::none()
    };
    let mut started_on = None;
    for frame in 1..=2 {
        sim.tick(&input);
        if sim
            .player()
            .is_some_and(|p| p.fighter.attack_elapsed().is_some())
        {
            started_on = Some(frame);
            break;
        }
    }
    assert!(
        started_on.is_some(),
        "input→startup must be ≤ 2 frames (≤ 33 ms)"
    );
}

/// Damage a point-blank enemy slash deals to a player held at height `z`.
fn slash_damage_at_z(z: f32) -> i32 {
    let mut sim = sim(7);
    let melee = first_melee_enemy(&sim.content);
    sim.player_mut().expect("player").body.pos_z = z;
    let enemy = sim.spawn_enemy(melee, Vec2::new(50.0, 0.0));
    if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
        c.facing = Vec2::NEG_X; // toward the player at the origin
        c.fighter.begin_attack(enemy_melee_frame_data());
    }
    let before = sim.player().expect("player").hp;
    sim.resolve_melee();
    let after = sim.player().expect("player").hp;
    before - after
}

#[test]
fn player_above_95px_z_evades_ground_slash() {
    // Spec §9: a slash hugs the ground; a player above 95 px ducks under it.
    assert_eq!(
        slash_damage_at_z(100.0),
        0,
        "an airborne player (z > 95 px) must evade the ground-hugging slash"
    );
    // Control: the same swing connects on a grounded player.
    assert!(
        slash_damage_at_z(0.0) > 0,
        "control: a grounded player must be hit by the same slash"
    );
}

/// A matchlock lead ball fired at the player from 600 px must connect, not
/// tunnel through (spec §9: zero-tunneling within the 680 px envelope).
#[test]
fn matchlock_ball_does_not_tunnel() {
    let mut sim = sim(11);
    let hp0 = sim.player().expect("player").hp;
    sim.spawn_projectile(
        Vec2::new(600.0, 0.0),
        Vec2::NEG_X,
        Side::Enemy,
        PROJECTILE_DAMAGE,
    );
    // The ball covers 600 px in ~48 frames at 760 px/s and the sim is 60 Hz;
    // 90 steps is comfortably past the crossing.
    for _ in 0..90 {
        sim.step_projectiles(FIXED_DT_SEC);
        let hit = sim.player().is_some_and(|p| p.hp < hp0);
        if hit {
            break;
        }
    }
    assert!(
        sim.player().is_some_and(|p| p.hp < hp0),
        "a lead ball fired at the player must connect (zero-tunneling)"
    );
}

/// The swept hit test is a true swept circle (spec §9): the shot's own
/// `radius_px` thickens the flight segment sideways as well, so the hurt zone
/// widens too — not just the length. A 40 px dragon bolt hurts an enemy whose
/// edge is 30 px beside its path and misses one 50 px beside it; a 6 px ball
/// hurts one 4 px beside its path and misses one 10 px beside it.
#[test]
fn swept_hit_radius_widens_the_shot_sideways() {
    let melee = first_melee_enemy(&content());

    // Fire one shot along +x and step it until it lands or flies past the
    // enemy's x; the enemy stands at (300, radius + edge) — its edge `edge`
    // px beside the path, 300 px ahead. Returns whether it was hit.
    let run = |dragon: bool, edge_px: f32| -> bool {
        let mut sim = sim(31);
        let enemy = sim.spawn_enemy(melee, Vec2::new(300.0, 0.0));
        let trad = match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) => c.radius,
            _ => unreachable!("the spawned enemy must be in the map"),
        };
        if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
            c.body.pos_xy = Vec2::new(300.0, trad + edge_px);
        }
        let hp0 = hp_at(&sim, enemy);
        if dragon {
            // The production bolt constructor, fired with a 0 muzzle radius
            // so the bolt leaves 40 px along the facing from the origin; it
            // pierces, so one run covers the hit and the carry-through.
            let bolt = sim.golden_dragon_bolt(Vec2::ZERO, 0.0, Vec2::X, 0.0);
            sim.entities.insert(Entity::Projectile(bolt));
        } else {
            sim.spawn_projectile(Vec2::ZERO, Vec2::X, Side::Player, PROJECTILE_DAMAGE);
        }
        for _ in 0..40 {
            sim.step_projectiles(FIXED_DT_SEC);
            if hp_at(&sim, enemy) < hp0 {
                return true;
            }
        }
        false
    };

    assert!(
        run(true, 30.0),
        "the 40 px bolt must hurt an enemy 30 px beside its path"
    );
    assert!(
        !run(true, 50.0),
        "the 40 px bolt must miss an enemy 50 px beside its path"
    );
    assert!(
        run(false, 4.0),
        "the 6 px ball must hurt an enemy 4 px beside its path"
    );
    assert!(
        !run(false, 10.0),
        "the 6 px ball must miss an enemy 10 px beside its path"
    );
}

// ---------------------------------------------------------------------------
// Matchlock (種子島) — spec §6.1: the gun fires a piercing ball instead of
// swinging, carries real recoil, and reloads instantly on a perfect parry.
// Driven through the private step seams (like the tests above) so frame
// counts are exact and no AI movement interferes.
// ---------------------------------------------------------------------------

/// Current hp of the combatant under `key`.
fn hp_at(sim: &Sim, key: EntityKey) -> i32 {
    match sim.entities.get(key) {
        Some(Entity::Combatant(c)) => c.hp,
        _ => unreachable!("test key must name a combatant"),
    }
}

/// Set `hp` on the combatant under `key` — test setup.
fn set_hp(sim: &mut Sim, key: EntityKey, hp: i32) {
    match sim.entities.get_mut(key) {
        Some(Entity::Combatant(t)) => t.hp = hp,
        _ => unreachable!("test key must name a combatant"),
    }
}

/// Swing the player's light once — or the heavy with `heavy` — by manually
/// ticking through startup and resolving: the in-crate seam the trait tests
/// drive. Returns whether the swing actually started.
fn swing_once(sim: &mut Sim, heavy: bool) -> bool {
    let fd = if heavy {
        sim.weapon_heavy
    } else {
        sim.weapon_light
    };
    let p = match sim.player_mut() {
        Some(p) => p,
        None => unreachable!("the player must exist"),
    };
    p.facing = Vec2::X;
    let started = p.fighter.begin_attack(fd);
    for _ in 0..fd.startup_frames {
        p.fighter.tick();
    }
    sim.resolve_melee();
    started
}

/// Number of projectiles currently in flight.
fn projectile_count(sim: &Sim) -> usize {
    sim.entities
        .iter()
        .filter(|(_, e)| matches!(e, Entity::Projectile(_)))
        .count()
}

/// The light shot: no damage before the first active frame, exactly one ball,
/// the 680 px envelope connects at 600 px and misses at 750 px and behind.
#[test]
fn gun_light_attack_fires_one_ball_on_the_first_active_frame() {
    let mut sim = sim(53);
    assert!(sim.equip("tanegashima_std"), "the matchlock must equip");
    let melee = first_melee_enemy(&sim.content);
    let ahead = sim.spawn_enemy(melee, Vec2::new(600.0, 0.0));
    let far = sim.spawn_enemy(melee, Vec2::new(750.0, 0.0));
    let behind = sim.spawn_enemy(melee, Vec2::new(-120.0, 0.0));
    let (hp_ahead, hp_far, hp_behind) = (hp_at(&sim, ahead), hp_at(&sim, far), hp_at(&sim, behind));
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
    }

    let light = PlayerInput {
        light: true,
        ..PlayerInput::none()
    };
    sim.buffer_input(&light);
    // The press starts the swing (elapsed 0); the wind-up runs the next
    // `startup - 1` steps — at elapsed < startup there is still no ball.
    for _ in 0..sim.weapon_light.startup_frames {
        sim.step_player(&light, FIXED_DT_SEC);
    }
    assert_eq!(
        projectile_count(&sim),
        0,
        "no ball before the first active frame"
    );
    assert_eq!(
        hp_at(&sim, ahead),
        hp_ahead,
        "no damage before the first active frame"
    );
    // elapsed == startup: the first active frame launches exactly one ball.
    sim.step_player(&light, FIXED_DT_SEC);
    assert_eq!(projectile_count(&sim), 1, "exactly one ball per attack");

    // The ball flies the 680 px envelope: 600 px ahead connects for the
    // profile damage; 750 px and behind are untouched.
    for _ in 0..90 {
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert_eq!(
        hp_ahead - hp_at(&sim, ahead),
        26,
        "the light ball carries the profile damage"
    );
    assert_eq!(
        hp_at(&sim, far),
        hp_far,
        "750 px is beyond the 680 px envelope"
    );
    assert_eq!(
        hp_at(&sim, behind),
        hp_behind,
        "an enemy behind the player is untouched"
    );
}

/// Spec §7: a hovering crow tengu is not above the matchlock's reach — the
/// ball's 2D sweep connects with the floater at 110 px, and the shot never
/// touches its Z.
#[test]
fn matchlock_ball_hits_a_hovering_tengu() {
    let mut sim = sim(71);
    assert!(sim.equip("tanegashima_std"), "the matchlock must equip");
    let crow = sim
        .content
        .enemies
        .iter()
        .position(|e| e.id == "crow_tengu")
        .unwrap_or_else(|| panic!("crow_tengu must ship"));
    let tengu = sim.spawn_enemy(crow, Vec2::new(300.0, 0.0));
    if let Some(Entity::Combatant(c)) = sim.entities.get_mut(tengu) {
        c.brain = None; // holds its hover; never acts
        assert!(
            (c.body.pos_z - 110.0).abs() < 0.01,
            "the tengu spawns at its rest hover height"
        );
    }
    let hp0 = hp_at(&sim, tengu);
    {
        let p = sim.player_mut().unwrap_or_else(|| panic!("player"));
        p.facing = Vec2::X;
    }

    let light = PlayerInput {
        light: true,
        ..PlayerInput::none()
    };
    sim.buffer_input(&light);
    for _ in 0..sim.weapon_light.startup_frames {
        sim.step_player(&light, FIXED_DT_SEC);
    }
    sim.step_player(&light, FIXED_DT_SEC); // first active frame: the ball
    assert_eq!(projectile_count(&sim), 1, "exactly one ball");

    // The ball crosses 300 px in ~24 frames at 760 px/s — well inside the
    // 90-frame envelope walk.
    let mut hit = false;
    for _ in 0..90 {
        sim.step_projectiles(FIXED_DT_SEC);
        if hp_at(&sim, tengu) < hp0 {
            hit = true;
            break;
        }
    }
    assert!(hit, "the ball must connect with the hovering tengu");
    assert_eq!(
        hp0 - hp_at(&sim, tengu),
        26,
        "the light ball carries the profile damage"
    );
    let z = match sim.entities.get(tengu) {
        Some(Entity::Combatant(c)) => c.body.pos_z,
        _ => unreachable!("the tengu must stay in the map"),
    };
    assert!(
        (z - 110.0).abs() < 0.01,
        "the ball never touches the tengu's hover height"
    );
}

/// Piercing: one heavy ball crosses two enemies in line and hits each exactly
/// once for the heavy profile damage (52), then dies on its travel envelope.
#[test]
fn gun_ball_pierces_each_enemy_once_and_heavy_carries_52() {
    let mut sim = sim(59);
    assert!(sim.equip("tanegashima_std"));
    let melee = first_melee_enemy(&sim.content);
    // Two enemies whose hurtbox circles both intersect one tick's sweep —
    // one ball must hit each, nearest first, exactly once.
    let near = sim.spawn_enemy(melee, Vec2::new(160.0, 0.0));
    let far = sim.spawn_enemy(melee, Vec2::new(165.0, 0.0));
    let (hp_near, hp_far) = (hp_at(&sim, near), hp_at(&sim, far));
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
    }

    let heavy = PlayerInput {
        heavy: true,
        ..PlayerInput::none()
    };
    sim.buffer_input(&heavy);
    for _ in 0..sim.weapon_heavy.startup_frames {
        sim.step_player(&heavy, FIXED_DT_SEC);
    }
    // elapsed == 18 (heavy startup): the ball leaves.
    sim.step_player(&heavy, FIXED_DT_SEC);
    assert_eq!(projectile_count(&sim), 1, "exactly one ball per attack");

    for _ in 0..90 {
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert_eq!(
        hp_near - hp_at(&sim, near),
        52,
        "the heavy ball carries 52 — and exactly once"
    );
    assert_eq!(
        hp_far - hp_at(&sim, far),
        52,
        "the second crossed enemy is hit too — and exactly once"
    );
    assert_eq!(
        projectile_count(&sim),
        0,
        "the ball dies after the 680 px envelope"
    );
}

/// Pierce limit: one light ball through a line of 12 enemies (4 px apart, hp
/// raised so none die) damages every one of them exactly once for the
/// 26-damage profile — the pierce memory has a slot per target, and a
/// crossing with no free slot passes through without damage.
#[test]
fn gun_ball_pierces_a_line_of_twelve_for_26_each() {
    let mut sim = sim(83);
    assert!(sim.equip("tanegashima_std"));
    let melee = first_melee_enemy(&sim.content);
    let mut keys = Vec::new();
    for i in 0..12 {
        let key = sim.spawn_enemy(melee, Vec2::new(100.0 + i as f32 * 4.0, 0.0));
        if let Some(Entity::Combatant(c)) = sim.entities.get_mut(key) {
            c.hp = 9999; // one ball must not kill: measure damage, not deaths
        }
        keys.push(key);
    }
    let hp0: Vec<i32> = keys.iter().map(|&k| hp_at(&sim, k)).collect();
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
    }

    let light = PlayerInput {
        light: true,
        ..PlayerInput::none()
    };
    sim.buffer_input(&light);
    for _ in 0..sim.weapon_light.startup_frames {
        sim.step_player(&light, FIXED_DT_SEC);
    }
    // elapsed == startup: the ball leaves and sweeps the whole line.
    sim.step_player(&light, FIXED_DT_SEC);
    assert_eq!(projectile_count(&sim), 1, "exactly one ball per attack");

    for _ in 0..90 {
        sim.step_projectiles(FIXED_DT_SEC);
    }
    for (i, &key) in keys.iter().enumerate() {
        assert_eq!(
            hp0[i] - hp_at(&sim, key),
            26,
            "enemy {} in the line takes the profile damage exactly once",
            i
        );
    }
}

/// Recoil (spec §6.1): the light shot pushes the player backwards at 180 px/s
/// opposite the facing; the push fades under damping and the arena clamp holds.
#[test]
fn gun_recoil_pushes_the_player_back_and_stays_in_the_arena() {
    let mut sim = sim(61);
    assert!(sim.equip("tanegashima_std"));
    let start_x = sim.arena.min_x + 5.0;
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(start_x, 0.0);
        p.facing = Vec2::X; // recoil pushes -X, straight into the left wall
    }

    let light = PlayerInput {
        light: true,
        ..PlayerInput::none()
    };
    sim.buffer_input(&light);
    for _ in 0..sim.weapon_light.startup_frames {
        sim.step_player(&light, FIXED_DT_SEC);
    }
    // elapsed == startup: the ball leaves and the recoil velocity is set.
    sim.step_player(&light, FIXED_DT_SEC);
    let p = sim.player().expect("player");
    assert!(
        (p.body.vel_xy.x + RECOIL_LIGHT_PX_S).abs() < 1e-3,
        "the light shot pushes back at 180 px/s, got {}",
        p.body.vel_xy.x
    );
    assert!(
        p.body.pos_xy.x < start_x,
        "the shot pushes the player backwards"
    );

    // The push fades under the player's linear damping while the swing
    // recovers; the arena clamp holds throughout.
    for _ in 0..40 {
        sim.step_player(&PlayerInput::none(), FIXED_DT_SEC);
    }
    let p = sim.player().expect("player");
    assert!(
        p.body.pos_xy.x >= sim.arena.min_x - 0.5,
        "the arena clamp holds through the recoil"
    );
    assert!(
        p.body.pos_xy.x < start_x,
        "the player stays pushed back after the recoil fades"
    );
}

/// 彈反瞬裝填 (spec §6.1): a perfect parry with the gun cancels the remaining
/// parry frames into Idle, so the next shot leaves at once. Other weapons keep
/// the full parry window.
#[test]
fn gun_parry_instant_reload_allows_an_immediate_shot() {
    let parry_setup = |sim: &mut Sim| {
        let p = sim.player_mut().expect("player");
        p.fighter.begin_parry();
        let melee = first_melee_enemy(&sim.content);
        let enemy = sim.spawn_enemy(melee, Vec2::new(50.0, 0.0));
        if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
            c.facing = Vec2::NEG_X; // toward the player at the origin
            c.fighter.begin_attack(enemy_melee_frame_data());
        }
    };

    let mut gun = sim(67);
    assert!(gun.equip("tanegashima_std"));
    parry_setup(&mut gun);
    gun.resolve_melee();

    let p = gun.player().expect("player");
    assert_eq!(
        p.fighter.action,
        Action::Idle,
        "the parry's remaining frames cancel into Idle"
    );
    assert!(
        p.fighter.can_begin_attack(),
        "the gun player can act at once"
    );

    // The immediate shot really fires: the parried swing leaves the player
    // frozen in hitstop, and the buffered press fires the moment control
    // returns — the ball leaves on its first active frame after that.
    let light = PlayerInput {
        light: true,
        ..PlayerInput::none()
    };
    gun.buffer_input(&light);
    let freeze = gun.player().expect("player").hitstop.frames_remaining();
    for _ in 0..freeze {
        gun.step_player(&light, FIXED_DT_SEC);
    }
    for _ in 0..gun.weapon_light.startup_frames {
        gun.step_player(&light, FIXED_DT_SEC);
    }
    gun.step_player(&light, FIXED_DT_SEC);
    assert_eq!(
        projectile_count(&gun),
        1,
        "the parry did not delay the next shot"
    );

    // Control: with the katana the parry window runs to its end (unchanged).
    let mut katana = sim(73);
    parry_setup(&mut katana);
    katana.resolve_melee();
    assert!(
        matches!(
            katana.player().expect("player").fighter.action,
            Action::Parry { .. }
        ),
        "other weapons keep the full parry window"
    );
}

/// Fire rate (spec §6.1): holding light runs the full 22-frame commitment
/// (8 startup + 2 active + 12 recovery) per swing — consecutive shots stay
/// at least `total_frames` apart, so the recovery frames are never skipped.
/// Only the perfect-parry instant reload (tested above) fires early.
#[test]
fn gun_held_fire_keeps_the_full_recovery_frames() {
    let mut sim = sim(79);
    assert!(sim.equip("tanegashima_std"));
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
    }
    let light = PlayerInput {
        light: true,
        ..PlayerInput::none()
    };
    let min_gap = u32::from(sim.weapon_light.total_frames()); // 8 + 2 + 12 = 22
    let mut shots = 0usize;
    let mut last_shot = None;
    for frame in 1..=90u32 {
        // A held button only edges once; re-arm prev_buttons so every frame
        // re-buffers the press, like a player keeping J down.
        sim.prev_buttons = PrevButtons::default();
        sim.buffer_input(&light);
        let before = projectile_count(&sim);
        // Drive the player only: without `step_projectiles` no ball moves or
        // dies, so the count is exactly the shots fired so far.
        sim.step_player(&light, FIXED_DT_SEC);
        if projectile_count(&sim) > before {
            shots += 1;
            if let Some(last) = last_shot {
                assert!(
                    frame - last >= min_gap,
                    "consecutive shots must stay >= {} frames apart (frames {} and {})",
                    min_gap,
                    last,
                    frame
                );
            }
            last_shot = Some(frame);
        }
    }
    assert!(
        (4..=5).contains(&shots),
        "90 held frames must fire exactly 4 or 5 balls, got {}",
        shots
    );
}

/// The katana control: melee still connects through the swing's hitbox and no
/// projectile ever exists.
#[test]
fn katana_still_hits_by_melee_and_spawns_no_projectile() {
    let mut sim = sim(71); // default weapon: the katana
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(50.0, 0.0));
    let hp0 = hp_at(&sim, enemy);
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
    }

    let light = PlayerInput {
        light: true,
        ..PlayerInput::none()
    };
    sim.buffer_input(&light);
    // Walk the swing through its startup via the real input path.
    for _ in 0..sim.weapon_light.startup_frames {
        sim.step_player(&light, FIXED_DT_SEC);
    }
    sim.step_player(&light, FIXED_DT_SEC); // elapsed == startup: hitbox live
    assert_eq!(projectile_count(&sim), 0, "the katana fires no ball");
    sim.resolve_melee();
    assert_eq!(
        hp0 - hp_at(&sim, enemy),
        sim.weapon_light.damage,
        "the katana light swing still connects"
    );
    assert_eq!(projectile_count(&sim), 0);
}

// ---------------------------------------------------------------------------
// Screen shake — spec §5.2 (light 3.5 px / heavy 8.5 px / parry 12 px)
// ---------------------------------------------------------------------------

/// Connect one player swing (light or heavy) on a point-blank enemy and
/// return the resulting camera-shake impulse (px) and decay (per frame).
fn shake_after_player_swing(heavy: bool) -> (f32, f32) {
    let mut sim = sim(37);
    let fd = if heavy {
        sim.weapon_heavy
    } else {
        sim.weapon_light
    };
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
        p.fighter.begin_attack(fd);
        // Walk the swing through startup so the hitbox is live at resolve.
        for _ in 0..fd.startup_frames {
            p.fighter.tick();
        }
    }
    let hp0 = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.hp,
        _ => unreachable!(),
    };
    sim.resolve_melee();
    let hp1 = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.hp,
        _ => unreachable!(),
    };
    assert!(hp1 < hp0, "the swing must connect for the shake to be real");
    (sim.shake.length(), sim.shake_decay)
}

#[test]
fn light_and_heavy_hits_shake_per_spec_5_2() {
    let (mag, decay) = shake_after_player_swing(false);
    assert!(
        (mag - SHAKE_LIGHT_HIT_PX).abs() < 1e-3,
        "a light hit must shake 3.5 px, got {mag}"
    );
    assert_eq!(
        decay, SHAKE_LIGHT_HIT_DECAY,
        "the light-hit shake must remember decay 0.78"
    );

    let (mag, decay) = shake_after_player_swing(true);
    assert!(
        (mag - SHAKE_HEAVY_HIT_PX).abs() < 1e-3,
        "a heavy hit must shake 8.5 px, got {mag}"
    );
    assert_eq!(
        decay, SHAKE_HEAVY_HIT_DECAY,
        "the heavy-hit shake must remember decay 0.72"
    );
}

/// Several shake sources in one tick keep the strongest impulse instead of
/// stacking, and the playing shake keeps its own decay.
#[test]
fn simultaneous_shakes_keep_the_strongest() {
    let mut sim = sim(41);
    sim.add_shake(SHAKE_LIGHT_HIT_PX, SHAKE_LIGHT_HIT_DECAY);
    // A perfect parry (12 px) outranks the light hit and replaces it whole.
    sim.add_shake(SHAKE_PARRY_PX, SHAKE_PARRY_DECAY);
    assert!(
        (sim.shake.length() - SHAKE_PARRY_PX).abs() < 1e-3,
        "the strongest impulse must replace, not stack (got {})",
        sim.shake.length()
    );
    // A weaker heavy hit (8.5 px) must not cut the parry shake down.
    sim.add_shake(SHAKE_HEAVY_HIT_PX, SHAKE_HEAVY_HIT_DECAY);
    assert!(
        (sim.shake.length() - SHAKE_PARRY_PX).abs() < 1e-3,
        "weaker impulses must be ignored while a stronger one plays"
    );
    assert_eq!(
        sim.shake_decay, SHAKE_PARRY_DECAY,
        "the playing shake keeps its own decay"
    );
    // The remembered decay drives update_camera's per-frame falloff.
    sim.update_camera();
    assert!(
        (sim.shake.length() - SHAKE_PARRY_PX * SHAKE_PARRY_DECAY).abs() < 1e-3,
        "update_camera decays the shake by the remembered multiplier"
    );
}

// ---------------------------------------------------------------------------
// Render snapshot — sprite selection + 2.5D ground-plane data
// ---------------------------------------------------------------------------

#[test]
fn snapshot_carries_sprite_selection_and_ground_plane_data() {
    let mut sim = sim(23);
    let def_index = first_melee_enemy(&sim.content);
    let enemy_key = sim.spawn_enemy(def_index, Vec2::new(120.0, -60.0));
    sim.spawn_projectile(
        Vec2::new(300.0, 80.0),
        Vec2::NEG_X,
        Side::Enemy,
        PROJECTILE_DAMAGE,
    );

    let snap = sim.snapshot();
    let enemy_id = slotmap::Key::data(&enemy_key).as_ffi();

    // The enemy snapshot carries its def_index; the player carries None.
    let enemy = snap
        .combatants
        .iter()
        .find(|c| c.id == enemy_id)
        .expect("the spawned enemy must appear in the snapshot");
    assert_eq!(enemy.def_index, Some(def_index));
    let player = snap
        .combatants
        .iter()
        .find(|c| c.is_player)
        .expect("the player must appear in the snapshot");
    assert_eq!(player.def_index, None, "the player has no enemy def_index");

    // Entity ids are unique (all keys come from one slotmap, so combatant and
    // drop ids must not collide either).
    let mut seen = std::collections::HashSet::new();
    for c in &snap.combatants {
        assert!(seen.insert(c.id), "combatant ids must be unique");
    }
    for d in &snap.drops {
        assert!(seen.insert(d.id), "drop ids must be unique");
    }

    // The projectile snapshot's world_pos/z match the entity's.
    let proj = sim
        .entities
        .iter()
        .find_map(|(_, e)| match e {
            Entity::Projectile(p) => Some(p),
            _ => None,
        })
        .expect("the projectile must live in the slotmap");
    let proj_snap = snap
        .projectiles
        .first()
        .expect("the projectile must appear in the snapshot");
    assert_eq!(proj_snap.world_pos, proj.pos_xy);
    assert_eq!(proj_snap.z, proj.pos_z);
}

/// The renderer must be told how the run ended: the snapshot emitted on the
/// death tick already carries `run_over = true` (and `victory = false`).
#[test]
fn death_tick_snapshot_reports_run_over() {
    let mut sim = sim(43);
    let (tx, rx) = crossbeam_channel::bounded(1);
    sim.set_snapshot_sender(tx);
    sim.player_mut().expect("player").hurt(PLAYER_MAX_HP);
    sim.tick(&PlayerInput::none());

    let snap = rx
        .try_recv()
        .expect("the death tick must emit its snapshot");
    assert!(snap.run_over, "run_over must be true in the final snapshot");
    assert!(!snap.victory, "player death is not a victory");
    assert!(sim.player_dead);
}

// ---------------------------------------------------------------------------
// Render snapshot — swing (spec §2.6): the swing in flight is visible from
// its FIRST frame — light vs heavy, the 奧義 latch, the reach the real hit
// test covers, and the frame clock that holds put in hitstop.
// ---------------------------------------------------------------------------

/// The player's in-flight swing snapshot; panics when the player is not
/// attacking.
fn player_swing(sim: &Sim) -> SwingSnapshot {
    player_swing_opt(sim).expect("the player must be mid-swing")
}

/// The player's in-flight swing snapshot, `None` in every non-attacking state.
fn player_swing_opt(sim: &Sim) -> Option<SwingSnapshot> {
    sim.snapshot()
        .combatants
        .iter()
        .find(|c| c.is_player)
        .and_then(|c| c.swing)
}

/// Tick the player out of its current swing so the next one can begin fresh.
fn tick_out_swing(sim: &mut Sim) {
    let total = match sim.player() {
        Some(p) => match &p.fighter.action {
            Action::Attack { frame_data, .. } => frame_data.total_frames(),
            _ => 0,
        },
        None => 0,
    };
    for _ in 0..total {
        sim.step_player(&PlayerInput::none(), FIXED_DT_SEC);
    }
}

/// Fresh light swing against a single enemy placed so its NEAR EDGE sits at
/// `reach_px + margin_px` from the player's centre (`margin_px < 0` → just
/// inside the snapshot's reach, `> 0` → just outside). Returns the hp the
/// enemy lost — the snapshot's `reach_px` must predict exactly this boundary.
fn reach_probe(sim: &mut Sim, enemy_def: usize, margin_px: f32) -> i32 {
    {
        let fd = sim.weapon_light;
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
        assert!(p.fighter.begin_attack(fd));
    }
    let reach = player_swing(sim).reach_px;
    assert!(
        reach.is_finite() && reach > 0.0,
        "reach_px must be finite and positive"
    );
    let player_pos = sim.player_pos();
    let enemy = sim.spawn_enemy(enemy_def, player_pos + Vec2::X * (reach + 100.0));
    set_hp(sim, enemy, 10_000); // no death clamp — the probe measures damage
    let enemy_radius = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.radius,
        _ => unreachable!("the test key must name a combatant"),
    };
    // Centre the enemy so its near edge sits at `reach + margin_px`.
    match sim.entities.get_mut(enemy) {
        Some(Entity::Combatant(c)) => {
            c.body.pos_xy = player_pos + Vec2::X * (reach + enemy_radius + margin_px);
        }
        _ => unreachable!("the test key must name a combatant"),
    }
    // Advance to the first active frame and resolve (the seam `swing_once`
    // uses).
    let startup = sim.weapon_light.startup_frames;
    {
        let p = sim.player_mut().expect("player");
        for _ in 0..startup {
            p.fighter.tick();
        }
    }
    let hp0 = hp_at(sim, enemy);
    sim.resolve_melee();
    hp0 - hp_at(sim, enemy)
}

/// Every weapon in the arsenal reports its own light/heavy flags and frame
/// data through the snapshot: light → `heavy = false`, heavy → `heavy =
/// true` (the player-only classification), `startup/active/recovery` mirror
/// the frame data, `elapsed` starts at 0, and `reach_px` is finite and
/// positive. A fresh run never latches the finisher.
#[test]
fn swing_snapshot_reports_light_and_heavy_for_every_weapon() {
    let content = content();
    assert_eq!(
        content.weapons.len(),
        11,
        "the shipped arsenal has 11 weapons"
    );
    for (wi, weapon) in content.weapons.iter().enumerate() {
        let mut sim = sim(0x5A1A_7000 + wi as u64);
        assert!(sim.equip(&weapon.id), "{} must be equippable", weapon.id);
        let light = sim.weapon_light;
        let heavy = sim.weapon_heavy;
        assert_ne!(
            light, heavy,
            "{}: light and heavy frame data must differ",
            weapon.id
        );

        {
            let p = sim.player_mut().expect("player");
            p.facing = Vec2::X;
            assert!(
                p.fighter.begin_attack(light),
                "{}: the light swing must start",
                weapon.id
            );
        }
        let s = player_swing(&sim);
        assert!(
            !s.heavy,
            "{}: the light swing must report heavy = false",
            weapon.id
        );
        assert!(!s.finisher, "a fresh run never latches the finisher");
        assert_eq!(s.elapsed, 0);
        assert_eq!(s.startup, light.startup_frames);
        assert_eq!(s.active, light.active_frames);
        assert_eq!(s.recovery, light.recovery_frames);
        assert!(
            s.reach_px.is_finite() && s.reach_px > 0.0,
            "{}: reach_px must be finite and positive",
            weapon.id
        );

        // The heavy swing: reset to idle first — the light is still
        // committed, and `begin_attack` cannot restart mid-swing.
        {
            let p = sim.player_mut().expect("player");
            p.fighter.action = Action::Idle;
            assert!(
                p.fighter.begin_attack(heavy),
                "{}: the heavy swing must start",
                weapon.id
            );
        }
        let s = player_swing(&sim);
        assert!(
            s.heavy,
            "{}: the heavy swing must report heavy = true",
            weapon.id
        );
        assert!(!s.finisher, "a fresh run never latches the finisher");
        assert_eq!(s.elapsed, 0);
        assert_eq!(s.startup, heavy.startup_frames);
        assert_eq!(s.active, heavy.active_frames);
        assert_eq!(s.recovery, heavy.recovery_frames);
    }
}

/// 奧義 (spec §1): the latch rides the player's heavy swing for its whole
/// duration — an empty-gauge heavy never latches, a full-gauge heavy latches
/// at the start and keeps it through the active frames — and the latch is
/// player-only: an enemy swinging in the same frame reports neither it nor
/// `heavy`.
#[test]
fn swing_snapshot_finisher_latches_only_for_the_players_full_gauge_heavy() {
    let mut sim = sim(31);
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
    }

    // Empty gauge: an ordinary heavy — no latch.
    sim.special_gauge = 0.0;
    start_swing(&mut sim, true);
    let s = player_swing(&sim);
    assert!(s.heavy, "the heavy swing reports heavy");
    assert!(!s.finisher, "an empty-gauge heavy must not latch");
    tick_out_swing(&mut sim);
    assert!(
        player_swing_opt(&sim).is_none(),
        "the swung-out swing reports nothing"
    );

    // Full gauge: the next heavy latches 奧義 — and keeps it while it runs.
    sim.special_gauge = 1.0;
    start_swing(&mut sim, true);
    assert!(
        player_swing(&sim).finisher,
        "a full-gauge heavy must latch the finisher"
    );
    for _ in 0..3 {
        sim.step_player(&PlayerInput::none(), FIXED_DT_SEC);
    }
    assert!(
        player_swing(&sim).finisher,
        "the latch must ride the whole swing"
    );

    // The latch is player-only: an enemy swinging in the same frame reports
    // neither `finisher` nor `heavy`.
    let enemy = sim.spawn_enemy(first_melee_enemy(&sim.content), Vec2::new(120.0, 0.0));
    {
        let c = match sim.entities.get_mut(enemy) {
            Some(Entity::Combatant(c)) => c,
            _ => unreachable!("the test key must name a combatant"),
        };
        c.facing = Vec2::NEG_X;
        assert!(c.fighter.begin_attack(enemy_melee_frame_data()));
    }
    let snap = sim.snapshot();
    let es = snap
        .combatants
        .iter()
        .find(|c| !c.is_player)
        .and_then(|c| c.swing)
        .expect("the enemy must be mid-swing");
    assert!(!es.heavy, "an enemy swing is never heavy");
    assert!(!es.finisher, "the finisher latch is player-only");
}

/// `elapsed` is the swing's frame clock: +1 per unfrozen `Sim::tick`, held
/// put while the attacker is frozen in hitstop, resuming on the next
/// unfrozen frame.
#[test]
fn swing_elapsed_counts_unfrozen_frames_and_holds_in_hitstop() {
    let mut sim = sim(21);
    {
        let fd = sim.weapon_light;
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
        assert!(p.fighter.begin_attack(fd));
    }
    assert_eq!(
        player_swing(&sim).elapsed,
        0,
        "the swing starts at elapsed 0"
    );

    // One unfrozen tick → +1.
    sim.tick(&PlayerInput::none());
    assert_eq!(player_swing(&sim).elapsed, 1);

    // Hitstop holds the swing: three frozen ticks keep `elapsed` put...
    sim.player_mut().expect("player").hitstop.apply(3);
    for _ in 0..3 {
        sim.tick(&PlayerInput::none());
        assert_eq!(
            player_swing(&sim).elapsed,
            1,
            "hitstop must hold elapsed put"
        );
    }

    // ...and the next unfrozen frame resumes the count.
    sim.tick(&PlayerInput::none());
    assert_eq!(player_swing(&sim).elapsed, 2);
}

/// The swing snapshot is `None` in every non-attacking state: idle, dodging,
/// and stunned.
#[test]
fn swing_snapshot_is_none_when_the_fighter_is_not_attacking() {
    let mut sim = sim(41);
    // Idle.
    assert!(
        player_swing_opt(&sim).is_none(),
        "idle must report no swing"
    );
    // Dodging.
    assert!(sim.player_mut().expect("player").fighter.begin_dodge());
    assert!(
        player_swing_opt(&sim).is_none(),
        "a dodge must report no swing"
    );
    // Stunned (hitstun interrupts the dodge).
    sim.player_mut()
        .expect("player")
        .fighter
        .enter_hitstun(MELEE_HITSTUN_FRAMES);
    assert!(
        player_swing_opt(&sim).is_none(),
        "hitstun must report no swing"
    );
}

/// The snapshot's `reach_px` predicts the real hit test exactly: an enemy
/// whose near edge sits just inside it is hit, one just outside is not — for
/// every melee weapon in the arsenal. The matchlock never swings (its reach
/// is the ball's max travel; the 680 px envelope is proven by the
/// zero-tunneling tests), so it is skipped here.
#[test]
fn swing_snapshot_reach_matches_the_melee_hit_test() {
    let content = content();
    assert_eq!(
        content.weapons.len(),
        11,
        "the shipped arsenal has 11 weapons"
    );
    let mut melee_checked = 0;
    for (wi, weapon) in content.weapons.iter().enumerate() {
        // Just inside: the enemy's near edge 0.5 px inside `reach_px` → hit.
        let inside = {
            let mut sim = sim(0x5A1A_9000 + wi as u64);
            assert!(sim.equip(&weapon.id), "{} must be equippable", weapon.id);
            if sim.player_gun {
                continue; // the matchlock fires balls; the envelope tests cover it
            }
            let melee = first_melee_enemy(&sim.content);
            reach_probe(&mut sim, melee, -0.5)
        };
        assert!(
            inside > 0,
            "{}: an enemy just inside reach_px must be hit",
            weapon.id
        );

        // Just outside: 0.5 px past `reach_px` → miss. Fresh sim — the
        // inside probe left a resolved swing and a corpse in the arena.
        let outside = {
            let mut sim = sim(0x5A1A_A000 + wi as u64);
            assert!(sim.equip(&weapon.id), "{} must be equippable", weapon.id);
            let melee = first_melee_enemy(&sim.content);
            reach_probe(&mut sim, melee, 0.5)
        };
        assert_eq!(
            outside, 0,
            "{}: an enemy just outside reach_px must miss",
            weapon.id
        );
        melee_checked += 1;
    }
    assert_eq!(melee_checked, 10, "ten of the eleven weapons are melee");
}

// ---------------------------------------------------------------------------
// Weapon equip — loadout API (frame data from content)
// ---------------------------------------------------------------------------

/// `Sim::equip` rebuilds the player's frame data from content and rejects
/// unknown ids without touching the current weapon.
#[test]
fn equip_switches_frame_data_and_rejects_unknown_ids() {
    let mut sim = sim(47);
    let default_light = sim.weapon_light;
    let default_heavy = sim.weapon_heavy;

    // The first shipped weapon that is not the katana default.
    let other_id = sim
        .content
        .weapons
        .iter()
        .find(|w| w.id != "katana_iron")
        .map(|w| w.id.clone())
        .expect("shipped content has more than one weapon");
    let (expected_light, expected_heavy) = {
        let def = sim
            .content
            .weapon(&other_id)
            .expect("id just read from content");
        (weapon_frame_data(def), weapon_frame_data_heavy(def))
    };

    assert!(
        sim.equip(&other_id),
        "equipping a shipped weapon id must succeed"
    );
    assert_eq!(
        sim.weapon_light, expected_light,
        "equip swaps in the weapon's light frame data"
    );
    assert_eq!(
        sim.weapon_heavy, expected_heavy,
        "equip swaps in the weapon's heavy frame data"
    );
    assert_ne!(
        sim.weapon_light, default_light,
        "equip must actually switch the frame data"
    );
    assert_ne!(sim.weapon_heavy, default_heavy);

    // Unknown id: rejected, current frame data untouched.
    assert!(
        !sim.equip("no_such_weapon"),
        "an unknown weapon id must be rejected"
    );
    assert_eq!(sim.weapon_light, expected_light);
    assert_eq!(sim.weapon_heavy, expected_heavy);
}

// ---------------------------------------------------------------------------
// Parry — spec §9
// ---------------------------------------------------------------------------

#[test]
fn perfect_parry_rewards_match_spec() {
    let mut sim = sim(13);
    // Wound the player so the 6% heal is observable.
    let p = sim.player_mut().expect("player");
    p.hp = 90;
    p.fighter.begin_parry();
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(50.0, 0.0));
    if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
        c.facing = Vec2::NEG_X;
        c.fighter.begin_attack(enemy_melee_frame_data());
    }
    sim.resolve_melee();

    let p = sim.player().expect("player");
    let expected_heal = (PLAYER_MAX_HP as f32 * PARRY_HEAL_FRACTION).round() as i32;
    assert_eq!(
        p.hp,
        90 + expected_heal,
        "perfect parry heals 6% of max HP (gauge/heal spec)"
    );
    assert!(
        sim.special_gauge >= PARRY_SPECIAL_GAIN,
        "perfect parry grants +25% special gauge"
    );
    assert_eq!(
        sim.slowmo_frames,
        (PARRY_SLOWMO_DURATION_SEC / FIXED_DT_SEC).round() as u32,
        "perfect parry triggers slow-motion for its full duration"
    );
    let enemy_key = sim
        .entities
        .iter()
        .find(|(_, e)| matches!(e, Entity::Combatant(c) if c.side == Side::Enemy))
        .map(|(k, _)| k)
        .expect("enemy still present");
    if let Some(Entity::Combatant(c)) = sim.entities.get(enemy_key) {
        assert!(
            c.fighter.in_hitstun(),
            "perfect parry staggers the attacker"
        );
    }
}

/// A perfect parry reflects the incoming lead ball back at its sender.
#[test]
fn perfect_parry_reflects_lead_ball() {
    let mut sim = sim(17);
    let p = sim.player_mut().expect("player");
    p.fighter.begin_parry();
    sim.spawn_projectile(
        Vec2::new(300.0, 0.0),
        Vec2::NEG_X,
        Side::Enemy,
        PROJECTILE_DAMAGE,
    );
    let mut reflected = None;
    for _ in 0..90 {
        sim.step_projectiles(FIXED_DT_SEC);
        for (_, ent) in sim.entities.iter() {
            if let Entity::Projectile(pr) = ent {
                if pr.side == Side::Player {
                    reflected = Some(pr.vel_xy);
                }
            }
        }
        if reflected.is_some() {
            break;
        }
    }
    let vel = reflected.expect("the lead ball must be reflected back to the sender");
    assert!(
        vel.x > 0.0,
        "reflected ball flies back toward the enemy (was fired in -X)"
    );
    assert!(
        sim.special_gauge >= PARRY_SPECIAL_GAIN,
        "reflecting a ball still grants the perfect-parry gauge"
    );
}

// ---------------------------------------------------------------------------
// 壁咚 (wall slam) — spec §9: once per combo + 18% crash damage
// ---------------------------------------------------------------------------

#[test]
fn wall_bounce_deals_18pct_once_per_combo() {
    let mut sim = sim(19);
    let melee = first_melee_enemy(&sim.content);
    let (min_x, max_x) = (sim.arena.min_x, sim.arena.max_x);
    let enemy = sim.spawn_enemy(melee, Vec2::ZERO);
    {
        let c = sim.entities.get_mut(enemy).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        // The slam only counts while hit-staggered, and `step_enemies` derives
        // the body flag from the fighter's action — so put the fighter in hitstun.
        c.fighter.enter_hitstun(30);
        c.body.wall_bounced_this_combo = false; // latch reset (fresh combo)
        c.body.pos_xy = Vec2::new(max_x - 5.0, 0.0);
        c.body.vel_xy = Vec2::new(1000.0, 0.0); // fast enough to slam (>= 480)
        c.last_hit_damage = 100; // crash damage = round(0.18 * 100) = 18
    }
    let hp0 = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.hp,
        _ => unreachable!(),
    };

    sim.step_enemies(FIXED_DT_SEC);

    let (hp, vel_x, latched) = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => (c.hp, c.body.vel_xy.x, c.body.wall_bounced_this_combo),
        _ => unreachable!(),
    };
    let expected_crash = (100.0 * WALL_BOUNCE_DAMAGE_BONUS).round() as i32;
    assert_eq!(
        hp,
        hp0 - expected_crash,
        "wall slam deals +18% of the last hit's damage"
    );
    assert!(vel_x < 0.0, "wall slam reverses the enemy's velocity");
    assert!(latched, "wall-slam latch is set so it fires once per combo");

    // Re-slam the same enemy: the latch must suppress a second crash.
    {
        let c = sim.entities.get_mut(enemy).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.body.in_hitstun = true; // still staggered
        c.body.pos_xy = Vec2::new(max_x, 0.0); // right at the wall
        c.body.vel_xy = Vec2::new(1000.0, 0.0); // slam-worthy speed
        let hp_mid = c.hp;
        // Direct body step: proves the latch suppresses the bounce (returns
        // false) without re-applying crash damage through step_enemies.
        let bounced = c.body.step_vertical_and_walls(FIXED_DT_SEC, min_x, max_x);
        assert!(
            !bounced,
            "latched enemy must not wall-bounce again in the same combo"
        );
        assert_eq!(c.hp, hp_mid, "no extra crash damage while latched");
    }
}

// ---------------------------------------------------------------------------
// Siege control — spec §9: ≤ 2 simultaneous melee attackers
// ---------------------------------------------------------------------------

#[test]
fn at_most_two_melee_attackers_at_once() {
    let mut sim = sim(23);
    let melee = first_melee_enemy(&sim.content);
    // Five melee enemies pressed into range; only the token quota may attack.
    for i in 0..5 {
        let a = i as f32 * (std::f32::consts::TAU / 5.0);
        sim.spawn_enemy(melee, Vec2::new(a.cos(), a.sin()) * 60.0);
    }
    let input = PlayerInput::none();
    let mut max_seen = 0usize;
    for _ in 0..240 {
        god_mode(&mut sim);
        sim.tick(&input);
        max_seen = max_seen.max(sim.tokens.melee_held());
        assert_invariants(&sim);
    }
    assert!(
        max_seen <= ATTACK_TOKEN_MELEE_MAX,
        "melee attackers must never exceed the token quota ({}), saw {}",
        ATTACK_TOKEN_MELEE_MAX,
        max_seen
    );
    assert!(
        max_seen > 0,
        "enemies in range should actually contest tokens (non-degenerate)"
    );
}

#[test]
fn reaping_a_dead_attacker_releases_its_token() {
    let mut sim = sim(37);
    let melee = first_melee_enemy(&sim.content);
    let ranged = first_ranged_enemy(&sim.content);
    // Both pressed into range so one neutral step winds them up with a token.
    let m_key = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
    let r_key = sim.spawn_enemy(ranged, Vec2::new(-60.0, 0.0));
    sim.tick(&PlayerInput::none());
    assert_eq!(
        sim.tokens.melee_held(),
        1,
        "melee enemy must hold its token"
    );
    assert_eq!(
        sim.tokens.ranged_held(),
        1,
        "ranged enemy must hold its token"
    );

    // Kill both mid wind-up, then reap: the held tokens must come back.
    for key in [m_key, r_key] {
        if let Some(Entity::Combatant(c)) = sim.entities.get_mut(key) {
            c.hurt(c.hp);
        }
    }
    sim.reap_dead();
    assert!(
        sim.tokens.is_free(),
        "reaping a dead attacker must release the token its brain holds"
    );
}

// ---------------------------------------------------------------------------
// Soft pushbox — spec §4.2: fighters never stand inside each other
// ---------------------------------------------------------------------------

/// Eight enemies stacked on one spot near an idle player must spread
/// apart — and the player is never moved by the push. The stack is spawned
/// dead on the player and on two off-axis spots: a coincident stack has no
/// overlap axis, so the pushbox must fan it out by pair index (golden
/// angle) instead of piling it along one axis against the player. The
/// cooldown makes the test measure the pushbox, not knockback (a landed hit
/// would move the player and invalidate "the player is never moved").
#[test]
fn pushbox_separates_enemies_stacked_on_one_spot() {
    let melee = first_melee_enemy(&content());
    for spot in [
        Vec2::new(30.0, 0.0),
        Vec2::new(0.0, 0.0),
        Vec2::new(0.0, 30.0),
    ] {
        let mut sim = sim(101);
        for _ in 0..8 {
            let key = sim.spawn_enemy(melee, spot);
            if let Some(Entity::Combatant(c)) = sim.entities.get_mut(key) {
                c.brain
                    .as_mut()
                    .expect("spawned enemy has a brain")
                    .cooldown = 600;
            }
        }
        let ppos0 = sim.player().expect("player").body.pos_xy;
        for _ in 0..240 {
            sim.tick(&PlayerInput::none());
        }
        assert_invariants(&sim);
        let player = sim.player().expect("player");
        assert_eq!(
            player.body.pos_xy, ppos0,
            "the pushbox never moves the player (spot {spot:?})"
        );
        let mut enemies: Vec<Vec2> = Vec::new();
        for (_, ent) in sim.entities.iter() {
            if let Entity::Combatant(c) = ent {
                if c.side == Side::Enemy && c.is_alive() {
                    enemies.push(c.body.pos_xy);
                }
            }
        }
        assert_eq!(enemies.len(), 8, "the stack must survive the pushbox");
        for pos in &enemies {
            let d = *pos - ppos0;
            assert!(
                d.x.abs() >= PUSHBOX_PLAYER.x || d.y.abs() >= PUSHBOX_PLAYER.y,
                "no enemy may rest inside the player's pushbox, got {pos:?}"
            );
        }
        for i in 0..enemies.len() {
            for j in (i + 1)..enemies.len() {
                let d = enemies[i] - enemies[j];
                let ox = (PUSHBOX_ENEMY.x - d.x.abs()) / PUSHBOX_ENEMY.x;
                let oy = (PUSHBOX_ENEMY.y - d.y.abs()) / PUSHBOX_ENEMY.y;
                assert!(
                    ox <= 0.25 || oy <= 0.25,
                    "enemies {i} and {j} overlap more than 25% of both pushbox axes, got {enemies:?}"
                );
            }
        }
    }
}

/// The per-frame movement cap (spec §4.2): an enemy standing 10 px from an
/// idle player sits deep inside the 84x90 pushbox, and one pass alone would
/// eject it 74 px in a single frame. Every frame's total enemy movement must
/// stay within PUSHBOX_STEP_PX, and 60 frames of capped ejection must still
/// walk the enemy clear of the player box. The long cooldown keeps the test
/// measuring the pushbox, not the brain.
#[test]
fn pushbox_caps_each_enemys_frame_movement() {
    let mut sim = sim(107);
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(10.0, 0.0));
    if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
        c.brain
            .as_mut()
            .expect("spawned enemy has a brain")
            .cooldown = 600;
    }
    let epos = |s: &Sim| match s.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!("the enemy must stay in the map"),
    };
    let mut prev = epos(&sim);
    for _ in 0..60 {
        sim.tick(&PlayerInput::none());
        let pos = epos(&sim);
        assert!(
            (pos - prev).length() <= PUSHBOX_STEP_PX + 0.01,
            "one frame moved the enemy {:?} px; the cap is {}",
            (pos - prev).length(),
            PUSHBOX_STEP_PX
        );
        prev = pos;
    }
    let d = epos(&sim) - sim.player().expect("player").body.pos_xy;
    assert!(
        d.x.abs() >= PUSHBOX_PLAYER.x || d.y.abs() >= PUSHBOX_PLAYER.y,
        "after 60 frames the enemy must rest outside the player's pushbox, got {d:?}"
    );
}

/// A dodge phases through an enemy (spec §4.2 exemption): the roll carries
/// the player past the body and the enemy is not shoved aside.
#[test]
fn dodge_passes_through_an_enemy_without_pushing_it() {
    let mut sim = sim(103);
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(36.0, 0.0));
    let epos0 = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!(),
    };
    let dodge = PlayerInput {
        dodge: true,
        move_dir: Vec2::X,
        ..PlayerInput::none()
    };
    // DODGE_IFRAME_FRAMES rolls: the player starts 36 px from the enemy and
    // must come out the far side of it.
    for _ in 0..12 {
        sim.tick(&dodge);
    }
    let ppos = sim.player().expect("player").body.pos_xy;
    assert!(
        ppos.x > 36.0,
        "the roll must carry the player through the enemy, got {ppos:?}"
    );
    let epos = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!(),
    };
    assert_eq!(
        epos, epos0,
        "a phasing player must not shove the enemy (spec §4.2 exemption)"
    );
}

/// Every melee enemy in the roster must land hits on an idle player. Each
/// one starts 400 px away — far outside even its data range — so the test
/// proves the capped reach makes it close in and its swing connect, instead
/// of holding at, say, a wanyudo's 300 px and swinging at air.
#[test]
fn every_melee_enemy_lands_hits_on_an_idle_player() {
    for (index, def) in content().enemies.iter().enumerate() {
        if def.behavior.ranged {
            continue;
        }
        let mut sim = sim(107);
        let ppos = sim.player().expect("player").body.pos_xy;
        sim.spawn_enemy(index, ppos + Vec2::new(400.0, 0.0));
        let hp0 = sim.player().expect("player").hp;
        let mut hurt = false;
        for _ in 0..900 {
            sim.tick(&PlayerInput::none());
            if sim.player().is_some_and(|p| p.hp < hp0) {
                hurt = true;
                break;
            }
        }
        assert!(
            hurt,
            "melee enemy '{}' must land hits on an idle player within 900 frames",
            def.id
        );
        assert_invariants(&sim);
    }
}

/// Forty enemies stacked in a corner: the push spreads them without a wall
/// bounce — every body stays inside the arena and finite.
#[test]
fn forty_stacked_enemies_in_a_corner_stay_in_the_arena() {
    let mut sim = sim(109);
    let melee = first_melee_enemy(&sim.content);
    let corner = Vec2::new(sim.arena.min_x + 20.0, sim.arena.min_y + 20.0);
    for _ in 0..40 {
        sim.spawn_enemy(melee, corner);
    }
    for _ in 0..120 {
        sim.tick(&PlayerInput::none());
        assert_invariants(&sim);
    }
}

// ---------------------------------------------------------------------------
// Stability — spec §9: 10 000-frame fixed-seed fuzz
// ---------------------------------------------------------------------------

#[test]
fn ten_thousand_frame_fuzz_is_clean() {
    let mut sim = sim(42);
    // A small standing force keeps combat, waves and drops exercised.
    let melee = first_melee_enemy(&sim.content);
    for i in 0..4 {
        let a = i as f32 * (std::f32::consts::TAU / 4.0);
        sim.spawn_enemy(melee, Vec2::new(a.cos(), a.sin()) * 120.0);
    }
    // Separate RNG so the fuzz stream is independent of the sim's own.
    let mut rng = ChaCha8Rng::seed_from_u64(0xF00D);

    for frame in 0..10_000u32 {
        god_mode(&mut sim);
        // Keep the field populated so later frames still see live systems.
        if frame % 600 == 599 && sim.living_enemies() < 3 {
            let a = rng.random_range(0.0f32..std::f32::consts::TAU);
            sim.spawn_enemy(melee, Vec2::new(a.cos(), a.sin()) * 150.0);
        }
        let input = random_input(&mut rng);
        sim.tick(&input);
        assert_invariants(&sim);
    }
}

/// Every shipped weapon survives 1 500 frames of seeded random input: all
/// positions stay finite and inside the arena.
#[test]
fn every_weapon_fuzz_is_clean() {
    let content = content();
    for (wi, weapon) in content.weapons.iter().enumerate() {
        let mut sim = sim(0x5EED_0000 + wi as u64);
        assert!(sim.equip(&weapon.id), "{} must be equippable", weapon.id);
        let melee = first_melee_enemy(&sim.content);
        for i in 0..4 {
            let a = i as f32 * (std::f32::consts::TAU / 4.0);
            sim.spawn_enemy(melee, Vec2::new(a.cos(), a.sin()) * 120.0);
        }
        let mut rng = ChaCha8Rng::seed_from_u64(0xF00D + wi as u64);
        for frame in 0..1_500u32 {
            god_mode(&mut sim);
            if frame % 600 == 599 && sim.living_enemies() < 3 {
                let a = rng.random_range(0.0f32..std::f32::consts::TAU);
                sim.spawn_enemy(melee, Vec2::new(a.cos(), a.sin()) * 150.0);
            }
            let input = random_input(&mut rng);
            sim.tick(&input);
            assert_invariants(&sim);
        }
    }
}

// ---------------------------------------------------------------------------
// Stress + perf — spec §9: 30 enemies + 60 drops
// ---------------------------------------------------------------------------

#[test]
fn stress_load_stays_clean() {
    let mut sim = stress_sim(29);
    let input = PlayerInput::none();
    for frame in 0..300u32 {
        god_mode(&mut sim);
        if frame % 50 == 49 {
            // Keep drops flying so magnetism/scatter stay exercised.
            sim.spawn_drop(Vec2::new(0.0, 0.0), DropPayload::Soulfire(1), false);
        }
        sim.tick(&input);
        assert_invariants(&sim);
    }
    // The load must still be live and bounded after the soak.
    assert!(sim.living_enemies() > 0, "stress load survives the soak");
    assert!(
        sim.entities.len() < 4096,
        "entity count stays bounded under stress"
    );
}

/// Release-only benchmark: `cargo test --release -p jh_sim -- --ignored`.
/// Debug builds are orders of magnitude slower, so this is not a debug gate.
#[test]
#[ignore]
fn stress_load_perf_bench() {
    let mut sim = stress_sim(31);
    let input = PlayerInput::none();
    // Warm-up so the first-touch allocations aren't measured.
    for _ in 0..60 {
        god_mode(&mut sim);
        sim.tick(&input);
    }
    const FRAMES: u32 = 1800; // 30 s at 60 Hz
    let start = Instant::now();
    for _ in 0..FRAMES {
        god_mode(&mut sim);
        // Replace collected drops so the measured load survives the warm-up.
        let drops = sim
            .entities
            .values()
            .filter(|e| matches!(e, Entity::Drop(_)))
            .count();
        for i in drops..60 {
            sim.spawn_drop(Vec2::new(100.0, i as f32), DropPayload::Koban(1), false);
        }
        assert!(sim.living_enemies() >= 30);
        sim.tick(&input);
    }
    let per_frame_ms = start.elapsed().as_secs_f64() * 1000.0 / FRAMES as f64;
    println!("{FRAMES} ticks: {per_frame_ms:.4} ms/frame (budget 4 ms)");
    assert!(
        per_frame_ms <= 4.0,
        "sim budget is 4 ms/frame under stress, measured {:.3} ms",
        per_frame_ms
    );
}

// ---------------------------------------------------------------------------
// Event feed (spec §2.6): per-tick SimEvent emission + snapshot plumbing
// ---------------------------------------------------------------------------

/// Number of feed events of `kind` in the sim's per-tick feed.
fn count_events(sim: &Sim, kind: EventKind) -> usize {
    sim.events.iter().filter(|e| e.kind == kind).count()
}

/// The feed is cleared at the start of every `tick`, so a marker pushed
/// before the tick cannot survive it.
#[test]
fn the_feed_is_cleared_at_the_start_of_every_tick() {
    let mut sim = sim(9);
    push_event(&mut sim.events, EventKind::Dodge, Vec2::ZERO);
    assert_eq!(count_events(&sim, EventKind::Dodge), 1);
    sim.tick(&PlayerInput::none());
    assert_eq!(
        count_events(&sim, EventKind::Dodge),
        0,
        "the feed is per-tick"
    );
}

/// A landed player swing emits LightHit / HeavyHit (never both) at the
/// enemy's position; `to == pos` for every kind except Chain.
#[test]
fn light_and_heavy_hits_emit_at_the_target() {
    for heavy in [false, true] {
        let mut sim = sim(37);
        let fd = if heavy {
            sim.weapon_heavy
        } else {
            sim.weapon_light
        };
        let melee = first_melee_enemy(&sim.content);
        let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
        let hp0 = hp_at(&sim, enemy);
        {
            let p = sim.player_mut().expect("player");
            p.facing = Vec2::X;
            p.fighter.begin_attack(fd);
            // Walk the swing through startup so the hitbox is live at resolve.
            for _ in 0..fd.startup_frames {
                p.fighter.tick();
            }
        }
        sim.resolve_melee();
        assert!(hp_at(&sim, enemy) < hp0, "the swing must connect");
        let epos = match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) => c.body.pos_xy,
            _ => unreachable!(),
        };
        let (kind, other) = if heavy {
            (EventKind::HeavyHit, EventKind::LightHit)
        } else {
            (EventKind::LightHit, EventKind::HeavyHit)
        };
        assert_eq!(count_events(&sim, kind), 1, "exactly one hit event");
        assert_eq!(count_events(&sim, other), 0, "the tier is exclusive");
        let ev = sim.events.iter().find(|e| e.kind == kind).expect("the hit");
        assert_eq!(ev.pos, epos, "the event carries the target's position");
        assert_eq!(ev.to, epos, "to == pos for every kind except Chain");
    }
}

/// An enemy melee swing that lands on the player emits PlayerHurt at the
/// player's position.
#[test]
fn enemy_melee_on_the_player_emits_player_hurt() {
    let mut sim = sim(13);
    let player = sim.player_key;
    let hp0 = hp_at(&sim, player);
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(50.0, 0.0));
    if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
        c.facing = Vec2::NEG_X;
        c.fighter.begin_attack(enemy_melee_frame_data());
    }
    sim.resolve_melee();
    assert_eq!(
        hp_at(&sim, player),
        hp0 - ENEMY_MELEE_DAMAGE,
        "the swing must land for the event to be real"
    );
    let ppos = match sim.entities.get(player) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!(),
    };
    assert_eq!(count_events(&sim, EventKind::PlayerHurt), 1);
    let ev = sim
        .events
        .iter()
        .find(|e| e.kind == EventKind::PlayerHurt)
        .expect("the hurt");
    assert_eq!(ev.pos, ppos);
    assert_eq!(ev.to, ppos);
}

/// Every enemy hits with its own damage from the data (spec §7 task): the
/// 僧兵's swing carries `attack_damage: 14`, not the generic 8. Driven
/// through `step_enemies` so the data → `Combatant.attack_damage` →
/// `FrameData` wiring is what the test proves.
#[test]
fn sohei_monk_swing_deals_its_data_damage() {
    let mut sim = sim(13);
    let monk = monk_def(&sim.content);
    // 80 px out, well inside the 170 px reach the brain sees: the telegraph →
    // attack state machine runs without the monk moving.
    sim.spawn_enemy(monk, Vec2::new(80.0, 0.0));
    let player = sim.player_key;
    let hp0 = hp_at(&sim, player);
    // 32 telegraph frames + the frame that flips to Attack + the swing's
    // first active frame: the hit lands well inside 64.
    for _ in 0..64 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        let hp = hp_at(&sim, player);
        if hp < hp0 {
            assert_eq!(hp0 - hp, 14, "the monk's swing carries its own damage");
            return;
        }
    }
    panic!("the monk's swing must land within 64 frames");
}

/// The 火繩槍足輕's ball carries `attack_damage: 10` (spec §7 task), driven
/// through `step_enemies` → `step_projectiles` so the data wiring is proven.
#[test]
fn ashigaru_gunner_ball_deals_its_data_damage() {
    let mut sim = sim(11);
    let gunner = sim
        .content
        .enemies
        .iter()
        .position(|e| e.id == "ashigaru_gunner")
        .unwrap_or_else(|| panic!("ashigaru_gunner missing from shipped content"));
    // 200 px out, inside the gunner's 420 px data range: it telegraphs 42
    // frames, then fires its ball instead of swinging.
    sim.spawn_enemy(gunner, Vec2::new(200.0, 0.0));
    let player = sim.player_key;
    let hp0 = hp_at(&sim, player);
    for _ in 0..160 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
        let hp = hp_at(&sim, player);
        if hp < hp0 {
            assert_eq!(hp0 - hp, 10, "the gunner's ball carries its own damage");
            return;
        }
    }
    panic!("the gunner's ball must land within 160 frames");
}

/// A successful melee parry emits Parry at the defender — and the negated
/// damage reports no PlayerHurt.
#[test]
fn melee_parry_emits_parry_at_the_defender() {
    let mut sim = sim(13);
    let player = sim.player_key;
    sim.player_mut().expect("player").fighter.begin_parry();
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(50.0, 0.0));
    if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
        c.facing = Vec2::NEG_X;
        c.fighter.begin_attack(enemy_melee_frame_data());
    }
    sim.resolve_melee();
    let ppos = match sim.entities.get(player) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!(),
    };
    assert_eq!(count_events(&sim, EventKind::Parry), 1);
    let ev = sim
        .events
        .iter()
        .find(|e| e.kind == EventKind::Parry)
        .expect("the parry");
    assert_eq!(ev.pos, ppos, "the parry reports the defender's position");
    assert_eq!(ev.to, ppos);
    assert_eq!(
        count_events(&sim, EventKind::PlayerHurt),
        0,
        "a perfect parry negates the damage"
    );
}

/// Reflecting a lead ball with a perfect parry emits Parry at the player.
#[test]
fn reflected_ball_emits_parry_at_the_player() {
    let mut sim = sim(17);
    sim.player_mut().expect("player").fighter.begin_parry();
    sim.spawn_projectile(
        Vec2::new(300.0, 0.0),
        Vec2::NEG_X,
        Side::Enemy,
        PROJECTILE_DAMAGE,
    );
    for _ in 0..90 {
        sim.step_projectiles(FIXED_DT_SEC);
        if count_events(&sim, EventKind::Parry) == 1 {
            break;
        }
    }
    assert_eq!(
        count_events(&sim, EventKind::Parry),
        1,
        "the reflect must parry"
    );
    let ppos = match sim.entities.get(sim.player_key) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!(),
    };
    let ev = sim
        .events
        .iter()
        .find(|e| e.kind == EventKind::Parry)
        .expect("the parry");
    assert_eq!(ev.pos, ppos);
    assert_eq!(ev.to, ppos);
}

/// Player actions emit: Swing on a begun attack, Dodge on the roll, GunShot
/// on the matchlock's first active frame — and a shocked player emits none.
#[test]
fn player_actions_emit_swing_dodge_and_gunshot() {
    let ppos = Vec2::ZERO; // the run starts the player at the origin
    let light = PlayerInput {
        light: true,
        ..PlayerInput::none()
    };

    // Swing: the consumed light press begins the swing.
    let mut s = sim(53);
    s.buffer_input(&light);
    s.step_player(&light, FIXED_DT_SEC);
    assert_eq!(count_events(&s, EventKind::Swing), 1);
    let ev = s
        .events
        .iter()
        .find(|e| e.kind == EventKind::Swing)
        .expect("the swing");
    assert_eq!(ev.pos, ppos);

    // Dodge: the roll emits Dodge.
    let mut s = sim(53);
    let dodge = PlayerInput {
        dodge: true,
        ..PlayerInput::none()
    };
    s.buffer_input(&dodge);
    s.step_player(&dodge, FIXED_DT_SEC);
    assert_eq!(count_events(&s, EventKind::Dodge), 1);

    // GunShot: the matchlock's first active frame launches the ball (and the
    // gun swing still reports Swing).
    let mut s = sim(53);
    assert!(s.equip("tanegashima_std"), "the matchlock must equip");
    s.buffer_input(&light);
    for _ in 0..s.weapon_light.startup_frames + 1 {
        s.step_player(&light, FIXED_DT_SEC);
    }
    assert_eq!(count_events(&s, EventKind::GunShot), 1);
    assert_eq!(count_events(&s, EventKind::Swing), 1);

    // A shocked player cannot act: the buffered light press emits nothing.
    let mut s = sim(53);
    s.player_mut().expect("player").shock(30);
    s.buffer_input(&light);
    s.step_player(&light, FIXED_DT_SEC);
    assert_eq!(
        count_events(&s, EventKind::Swing),
        0,
        "麻痺 gates the player"
    );
}

/// An enemy wall slam emits WallBounce.
#[test]
fn enemy_wall_slam_emits_wall_bounce() {
    let mut sim = sim(19);
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(sim.arena.max_x - 5.0, 0.0));
    {
        let c = match sim.entities.get_mut(enemy) {
            Some(Entity::Combatant(c)) => c,
            _ => unreachable!(),
        };
        c.fighter.enter_hitstun(30);
        c.body.pos_xy = Vec2::new(sim.arena.max_x - 5.0, 0.0);
        c.body.vel_xy = Vec2::new(1000.0, 0.0); // fast enough to slam (>= 480)
    }
    sim.step_enemies(FIXED_DT_SEC);
    assert_eq!(count_events(&sim, EventKind::WallBounce), 1);
    let ev = sim
        .events
        .iter()
        .find(|e| e.kind == EventKind::WallBounce)
        .expect("the slam");
    assert_eq!(ev.to, ev.pos, "to == pos for every kind except Chain");
}

/// A collected drop emits Pickup at the player's position, once per drop.
#[test]
fn collected_drops_emit_pickup() {
    let mut sim = sim(5);
    let ppos = match sim.entities.get(sim.player_key) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!(),
    };
    sim.spawn_drop(ppos + Vec2::new(30.0, 0.0), DropPayload::Koban(4), false);
    for _ in 0..240 {
        sim.step_drops(FIXED_DT_SEC);
        if count_events(&sim, EventKind::Pickup) == 1 {
            break;
        }
    }
    assert_eq!(
        count_events(&sim, EventKind::Pickup),
        1,
        "one drop, one Pickup"
    );
    assert!(
        sim.entities
            .iter()
            .all(|(_, e)| !matches!(e, Entity::Drop(_))),
        "the collected drop is consumed"
    );
    let ev = sim
        .events
        .iter()
        .find(|e| e.kind == EventKind::Pickup)
        .expect("the pickup");
    assert_eq!(ev.pos, ppos);
    assert_eq!(ev.to, ppos);
}

/// Reaping a dead enemy emits EnemyDeath at the corpse's position.
#[test]
fn reaping_a_dead_enemy_emits_enemy_death() {
    let mut sim = sim(5);
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(100.0, 0.0));
    let epos = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!(),
    };
    if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
        c.hp = 0;
    }
    sim.reap_dead();
    assert!(sim.entities.get(enemy).is_none(), "the corpse is reaped");
    assert_eq!(count_events(&sim, EventKind::EnemyDeath), 1);
    let ev = sim
        .events
        .iter()
        .find(|e| e.kind == EventKind::EnemyDeath)
        .expect("the death");
    assert_eq!(ev.pos, epos);
    assert_eq!(ev.to, epos);
}

/// Shrine frames emit: ShrineOpen on the draw, CardPicked on the first
/// actionable light press, Swap on the swap edge.
#[test]
fn shrine_frames_emit_open_pick_and_swap() {
    let mut sim = sim(7);
    assert!(
        sim.open_shrine(),
        "the shipped content draws three eligible cards"
    );
    let ppos = match sim.entities.get(sim.player_key) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!(),
    };
    assert_eq!(count_events(&sim, EventKind::ShrineOpen), 1);
    let ev = sim
        .events
        .iter()
        .find(|e| e.kind == EventKind::ShrineOpen)
        .expect("the open");
    assert_eq!(ev.pos, ppos);

    // Unlock the reveal lockout, then the light press picks the cursor card.
    sim.shrine.as_mut().expect("the shrine is open").frames = forge::SHRINE_LOCKOUT_FRAMES;
    let light = PlayerInput {
        light: true,
        ..PlayerInput::none()
    };
    sim.step_shrine(&light);
    assert_eq!(count_events(&sim, EventKind::CardPicked), 1);

    // Release, then the swap edge toggles the weapon and emits Swap.
    sim.step_shrine(&PlayerInput::none());
    let swap = PlayerInput {
        swap: true,
        ..PlayerInput::none()
    };
    sim.step_shrine(&swap);
    assert_eq!(count_events(&sim, EventKind::Swap), 1);
}

/// Anvil steps emit: a level-up reports Forged, an evolution reports Evolved.
#[test]
fn forge_steps_emit_forged_and_evolved() {
    let mut sim = sim(1);
    sim.economy.koban = 100;
    sim.economy.soulfire = 50;
    sim.forge_active(); // level 1 → 2
    assert_eq!(count_events(&sim, EventKind::Forged), 1);
    assert_eq!(count_events(&sim, EventKind::Evolved), 0);
    assert_eq!(sim.arsenal[0].level, 2);

    // Level 3 + the Thunder seal: the anvil evolves the weapon.
    sim.arsenal[0].level = 3;
    sim.economy
        .items
        .push(jh_core::model::DropKind::ElementSeal(
            jh_core::model::Element::Thunder,
        ));
    let before = sim.arsenal[0].weapon;
    sim.forge_active();
    assert_eq!(count_events(&sim, EventKind::Evolved), 1);
    assert_ne!(sim.arsenal[0].weapon, before, "the weapon evolved");
}

/// WeaponTraits: known trait strings set their flag, unknown strings are
/// ignored, and equip wires the parse to the equipped weapon.
#[test]
fn weapon_traits_parse_known_strings_and_ignore_unknown() {
    assert_eq!(parse_weapon_traits(None), WeaponTraits::default());

    let profile = jh_core::model::AttackProfile {
        startup_frames: 5,
        active_frames: 3,
        recovery_frames: 8,
        damage: 18,
        range_px: 125.0,
        knockback_impulse: 280.0,
        hitstop_frames: 3,
        poise_damage: 0.0,
        launch_z: 0.0,
    };
    let w = jh_core::model::WeaponDef {
        id: "trait_probe".to_owned(),
        name: "trait_probe".to_owned(),
        tier: jh_core::model::WeaponTier::Common,
        element: None,
        light: profile,
        heavy: profile,
        traits: vec![
            "balanced".to_owned(),
            "electrocute_1.6s".to_owned(),
            "heavy_soul_to_golden_fire_heal".to_owned(),
            "not_a_real_trait".to_owned(),
        ],
        evolution: None,
    };
    let t = parse_weapon_traits(Some(&w));
    assert!(t.balanced);
    assert!(t.electrocute_1_6s);
    assert!(t.heavy_soul_to_golden_fire_heal);
    assert!(!t.dual_wield, "untouched traits stay false");
    assert!(!t.void_gravity_black_hole);

    // The run starts with the katana: its shipped traits parse into the field.
    let mut sim = sim(1);
    sim.equip("katana_iron");
    let def = sim
        .content
        .weapons
        .iter()
        .find(|w| w.id == "katana_iron")
        .expect("the shipped katana");
    assert_eq!(sim.weapon_traits, parse_weapon_traits(Some(def)));
    assert!(
        def.traits.iter().any(|t| t == "balanced"),
        "the shipped katana carries the balanced trait"
    );
    assert!(sim.weapon_traits.balanced);
    assert!(!sim.weapon_traits.dual_wield);
}

// ---------------------------------------------------------------------------
// Super-weapon traits — spec §6.2: 雷鳴薙刀・轟天 / 烈焰鐵扇・炎刃
// ---------------------------------------------------------------------------

/// Count the lingering zones (fire / tornado) currently in the entity pool.
fn zone_count(sim: &Sim) -> usize {
    sim.entities
        .iter()
        .filter(|(_, e)| matches!(e, Entity::Zone(_)))
        .count()
}

/// Count the micro tornado zones currently alive.
fn tornado_count(sim: &Sim) -> usize {
    sim.entities
        .iter()
        .filter(|(_, e)| matches!(e, Entity::Zone(z) if z.kind == ZoneKind::Tornado))
        .count()
}

/// Equip the fire fan, land its heavy on a point-blank enemy, and return the
/// defender's post-hit knockback speed — used to prove `heat_wave_wall_slam`
/// scales the push by [`HEAT_WAVE_PUSH_SCALE`]. With `heat_wave` false the
/// trait flag is cleared so the same swing lands without it.
fn heavy_knockback_speed(heat_wave: bool) -> f32 {
    let mut sim = sim(53);
    assert!(sim.equip("super_fire_fan_blade"), "the fire fan must equip");
    if !heat_wave {
        sim.weapon_traits.heat_wave_wall_slam = false;
    }
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
    {
        let c = sim.entities.get_mut(enemy).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.hp = 1000; // far above any swing: no death clamp
    }
    let fd = sim.weapon_heavy;
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
        p.fighter.begin_attack(fd);
        for _ in 0..fd.startup_frames {
            p.fighter.tick();
        }
    }
    sim.resolve_melee();
    match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.body.vel_xy.length(),
        _ => unreachable!(),
    }
}

/// `chain_lightning_3_targets` + `paralysis_18f` (spec §6.2, 雷鳴薙刀): the
/// bolt from a connecting hit leaps to up to [`CHAIN_JUMP_COUNT`] nearby
/// enemies for [`CHAIN_DAMAGE_SCALE`] of the swing's damage each, paralysing
/// every jumped enemy for [`PARALYSIS_FRAMES`] frames. The struck target is
/// never re-struck — but 命中觸發麻痺 shocks it for [`PARALYSIS_FRAMES`] too —
/// and a fourth candidate beyond the jump count stays clean.
#[test]
fn chain_lightning_jumps_three_targets_and_paralyses() {
    let mut sim = sim(61);
    assert!(
        sim.equip("super_thunder_naginata"),
        "the naginata must equip"
    );
    let melee = first_melee_enemy(&sim.content);
    // `a` is the struck target; b/c/d are reachable jumps (≤ 260 px apart);
    // `e` is a fourth candidate the 3-jump cap must leave alone.
    let a = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
    let b = sim.spawn_enemy(melee, Vec2::new(280.0, 0.0));
    let c = sim.spawn_enemy(melee, Vec2::new(480.0, 0.0));
    let d = sim.spawn_enemy(melee, Vec2::new(700.0, 0.0));
    let e = sim.spawn_enemy(melee, Vec2::new(920.0, 0.0));
    for key in [a, b, c, d, e] {
        let ent = sim.entities.get_mut(key).expect("enemy");
        let Entity::Combatant(t) = ent else {
            unreachable!()
        };
        t.hp = 1000; // far above any swing: no death clamp
    }
    let fd = sim.weapon_light;
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
        p.fighter.begin_attack(fd);
        for _ in 0..fd.startup_frames {
            p.fighter.tick();
        }
    }
    sim.resolve_melee();

    let jump_damage = ((fd.damage as f32) * CHAIN_DAMAGE_SCALE).round() as i32;
    assert_eq!(
        hp_at(&sim, a),
        1000 - fd.damage,
        "the struck target takes the swing's full damage"
    );
    for key in [b, c, d] {
        assert_eq!(
            hp_at(&sim, key),
            1000 - jump_damage,
            "jump target takes {CHAIN_DAMAGE_SCALE}× the swing damage"
        );
    }
    assert_eq!(
        hp_at(&sim, e),
        1000,
        "the fourth candidate is out of jump count"
    );
    for key in [b, c, d] {
        let shock = match sim.entities.get(key) {
            Some(Entity::Combatant(t)) => t.shock_frames,
            _ => unreachable!(),
        };
        assert_eq!(shock, PARALYSIS_FRAMES, "jumped enemies are paralysed");
    }
    let a_shock = match sim.entities.get(a) {
        Some(Entity::Combatant(t)) => t.shock_frames,
        _ => unreachable!(),
    };
    assert_eq!(
        a_shock, PARALYSIS_FRAMES,
        "命中觸發麻痺: the struck target is shocked by its own swing"
    );
    assert_eq!(
        count_events(&sim, EventKind::ChainJump),
        3,
        "one bolt per jump"
    );
}

/// `paralysis_18f` (spec §6.2, 雷鳴薙刀・命中觸發麻痺): the swing's own struck
/// target is shocked for [`PARALYSIS_FRAMES`] frames — not only the enemies
/// the bolt jumps to. With a single enemy the bolt has no jump candidates, so
/// any shock on the target can only come from the swing itself.
#[test]
fn paralysis_shocks_the_struck_target() {
    fn shock_of(with: bool) -> u16 {
        let mut sim = sim(62);
        assert!(
            sim.equip("super_thunder_naginata"),
            "the naginata must equip"
        );
        sim.weapon_traits.paralysis_18f = with;
        let melee = first_melee_enemy(&sim.content);
        let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
        set_hp(&mut sim, enemy, 1000); // no death clamp
        assert!(swing_once(&mut sim, false), "the swing starts");
        match sim.entities.get(enemy) {
            Some(Entity::Combatant(t)) => t.shock_frames,
            _ => unreachable!(),
        }
    }
    assert_eq!(
        shock_of(true),
        PARALYSIS_FRAMES,
        "the struck target is shocked by its own swing"
    );
    assert_eq!(
        shock_of(false),
        0,
        "without the trait the target stays clean"
    );
}

/// One chain per swing (spec §6.2): a single connecting swing with two
/// targets in its hitbox still arcs exactly [`CHAIN_JUMP_COUNT`] jumps — the
/// bolt anchors on the first target, not one bolt per target. The six jump
/// candidates sit beyond the swing's reach, so only the bolt can reach them.
#[test]
fn chain_lightning_runs_one_bolt_per_swing() {
    fn jumps(with: bool) -> usize {
        let mut sim = sim(63);
        assert!(
            sim.equip("super_thunder_naginata"),
            "the naginata must equip"
        );
        sim.weapon_traits.chain_lightning_3_targets = with;
        let melee = first_melee_enemy(&sim.content);
        // t1/t2 are both inside the swing's hitbox; the six candidates sit
        // beyond its far edge (≈ 238 px), so only the bolt can reach them.
        let t1 = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
        let t2 = sim.spawn_enemy(melee, Vec2::new(75.0, 0.0));
        let candidates = [
            sim.spawn_enemy(melee, Vec2::new(250.0, 0.0)),
            sim.spawn_enemy(melee, Vec2::new(270.0, 0.0)),
            sim.spawn_enemy(melee, Vec2::new(290.0, 0.0)),
            sim.spawn_enemy(melee, Vec2::new(310.0, 0.0)),
            sim.spawn_enemy(melee, Vec2::new(325.0, 0.0)),
            sim.spawn_enemy(melee, Vec2::new(340.0, 0.0)),
        ];
        for key in [t1, t2].into_iter().chain(candidates) {
            set_hp(&mut sim, key, 1000); // no death clamp
        }
        assert!(swing_once(&mut sim, false), "the swing starts");
        count_events(&sim, EventKind::ChainJump)
    }
    assert_eq!(
        jumps(true),
        CHAIN_JUMP_COUNT as usize,
        "one bolt per swing, even with two targets in the hitbox"
    );
    assert_eq!(jumps(false), 0, "without the trait there is no bolt");
}

/// The bolt launches even when its own strike killed the anchor (spec §6.2):
/// the swing's kill must not fizzle the chain — it arcs from the dead target's
/// last position to the next living enemy within range.
#[test]
fn chain_lightning_continues_from_a_dead_first_target() {
    fn jumps(with: bool) -> usize {
        let mut sim = sim(64);
        assert!(
            sim.equip("super_thunder_naginata"),
            "the naginata must equip"
        );
        sim.weapon_traits.chain_lightning_3_targets = with;
        let melee = first_melee_enemy(&sim.content);
        // `a` dies to the swing itself (hp == the swing's damage); b/c are
        // jump candidates along the +x axis.
        let a = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
        let b = sim.spawn_enemy(melee, Vec2::new(280.0, 0.0));
        let c = sim.spawn_enemy(melee, Vec2::new(480.0, 0.0));
        let fd = sim.weapon_light;
        set_hp(&mut sim, a, fd.damage); // dies to its own swing
        set_hp(&mut sim, b, 1000); // no death clamp
        set_hp(&mut sim, c, 1000); // no death clamp
        assert!(swing_once(&mut sim, false), "the swing starts");
        count_events(&sim, EventKind::ChainJump)
    }
    assert_eq!(
        jumps(true),
        2,
        "the bolt arcs from the dead anchor: 60 → 280 → 480"
    );
    assert_eq!(jumps(false), 0, "without the trait there is no bolt");
}

/// `heat_wave_wall_slam` (spec §6.2, 烈焰鐵扇): the fan's heavy pushes
/// [`HEAT_WAVE_PUSH_SCALE`]× harder than the same swing without the trait.
#[test]
fn heat_wave_scales_heavy_knockback() {
    let with = heavy_knockback_speed(true);
    let without = heavy_knockback_speed(false);
    assert!(without > 0.0, "the heavy must knock the enemy back at all");
    assert!(
        (with - without * HEAT_WAVE_PUSH_SCALE).abs() < 1e-3,
        "heat wave scales knockback ×{HEAT_WAVE_PUSH_SCALE}: {with} vs {without}"
    );
}

/// `ignites_boards_3s` (spec §6.2, 烈焰鐵扇): a connecting hit ignites the
/// target for [`IGNITE_FRAMES`] and latches board ignition; a later wall
/// bounce consumes the latch, leaving one burning Fire zone + `FireIgnite`.
#[test]
fn fire_fan_ignites_target_and_boards_on_wall_bounce() {
    let mut sim = sim(67);
    assert!(sim.equip("super_fire_fan_blade"), "the fire fan must equip");
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
    {
        let c = sim.entities.get_mut(enemy).expect("enemy");
        let Entity::Combatant(t) = c else {
            unreachable!()
        };
        t.hp = 1000; // far above any swing: no death clamp
    }
    let fd = sim.weapon_light;
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
        p.fighter.begin_attack(fd);
        for _ in 0..fd.startup_frames {
            p.fighter.tick();
        }
    }
    sim.resolve_melee();

    {
        let c = sim.entities.get_mut(enemy).expect("enemy");
        let Entity::Combatant(t) = c else {
            unreachable!()
        };
        assert_eq!(t.burn_frames, IGNITE_FRAMES, "the hit ignites for 3 s");
        assert_eq!(
            t.burn_cd, BURN_TICK_FRAMES,
            "a fresh ignite reloads the tick cadence"
        );
        assert!(t.wall_ignite, "the board-ignition latch is set");
    }

    // Slam the ignited enemy into the right wall: the bounce must consume the
    // latch and leave a burning board behind.
    {
        let c = sim.entities.get_mut(enemy).expect("enemy");
        let Entity::Combatant(t) = c else {
            unreachable!()
        };
        // The hit's own hitstop would freeze the body out of `step_enemies`;
        // burn it off so the slam reaches the wall rule this frame.
        while t.hitstop.is_frozen() {
            t.hitstop.tick();
        }
        t.fighter.enter_hitstun(30);
        t.body.wall_bounced_this_combo = false;
        t.body.pos_xy = Vec2::new(sim.arena.max_x - 5.0, 0.0);
        t.body.vel_xy = Vec2::new(1000.0, 0.0);
    }
    let hp0 = hp_at(&sim, enemy);
    let zones0 = zone_count(&sim);
    sim.step_enemies(FIXED_DT_SEC);

    let (hp, latched) = match sim.entities.get(enemy) {
        Some(Entity::Combatant(t)) => (t.hp, t.wall_ignite),
        _ => unreachable!(),
    };
    let crash = ((fd.damage as f32) * WALL_BOUNCE_DAMAGE_BONUS).round() as i32;
    assert_eq!(hp, hp0 - crash, "the bounce still deals its +18% crash");
    assert!(!latched, "the latch is consumed by the bounce");
    assert_eq!(
        zone_count(&sim),
        zones0 + 1,
        "the bounce leaves one burning Fire zone"
    );
    assert_eq!(
        count_events(&sim, EventKind::FireIgnite),
        1,
        "one FireIgnite event"
    );
}

/// Equip the fire fan, set a 90-frame burn mid-flight on a point-blank
/// enemy, land the `heavy` swing and return (hp lost, Detonate count, burn
/// frames after, burn cd after, the swing's own damage).
fn fan_burn_swing(detonate_trait: bool, heavy: bool) -> (i32, usize, u16, u16, i32) {
    let mut sim = sim(73);
    assert!(sim.equip("super_fire_fan_blade"), "the fire fan must equip");
    if !detonate_trait {
        sim.weapon_traits.detonate_burn = false;
    }
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
    set_hp(&mut sim, enemy, 1000); // no death clamp
    match sim.entities.get_mut(enemy) {
        Some(Entity::Combatant(t)) => {
            // A burn mid-flight: 90 frames left, next tick due now.
            t.burn_frames = 90;
            t.burn_cd = 0;
        }
        _ => unreachable!(),
    }
    let fd = if heavy {
        sim.weapon_heavy
    } else {
        sim.weapon_light
    };
    let hp0 = hp_at(&sim, enemy);
    assert!(swing_once(&mut sim, heavy), "the swing starts");
    let hp1 = hp_at(&sim, enemy);
    let (burn, cd) = match sim.entities.get(enemy) {
        Some(Entity::Combatant(t)) => (t.burn_frames, t.burn_cd),
        _ => unreachable!(),
    };
    (
        hp0 - hp1,
        count_events(&sim, EventKind::Detonate),
        burn,
        cd,
        fd.damage,
    )
}

/// `detonate_burn` (spec §6.2, 烈焰鐵扇・炎刃) is a HEAVY-only detonation:
/// the heavy hit detonates the target's remaining burn for
/// [`DETONATE_BURN_SCALE`]× the pending tick damage; a light hit only
/// refreshes the burn through `ignites_boards_3s` — and with the trait off
/// even the heavy merely refreshes it.
#[test]
fn fire_fan_light_refreshes_heavy_detonates_burn() {
    let ticks_left = 90 / BURN_TICK_FRAMES + 1; // 4 pending ticks
    let burst = ticks_left as i32 * BURN_DAMAGE * DETONATE_BURN_SCALE;

    let (lost, detonates, burn, cd, dmg) = fan_burn_swing(true, false);
    assert_eq!(lost, dmg, "the light hit only lands its own damage");
    assert_eq!(detonates, 0, "a light hit never detonates the burn");
    assert_eq!(burn, IGNITE_FRAMES, "the light hit refreshes the burn");
    assert_eq!(cd, 0, "a refresh over a live burn keeps its cadence");

    let (lost_h, detonates_h, burn_h, cd_h, dmg_h) = fan_burn_swing(true, true);
    assert_eq!(detonates_h, 1, "the heavy hit detonates once");
    assert_eq!(
        lost_h,
        dmg_h + burst,
        "the heavy adds the burn's remaining damage ×{DETONATE_BURN_SCALE}"
    );
    assert_eq!(
        burn_h, IGNITE_FRAMES,
        "the burn is consumed, then re-ignited"
    );
    assert_eq!(
        cd_h, BURN_TICK_FRAMES,
        "the fresh ignite reloads the cadence"
    );

    let (lost_off, detonates_off, burn_off, cd_off, dmg_off) = fan_burn_swing(false, true);
    assert_eq!(
        detonates_off, 0,
        "with the trait off even the heavy cannot detonate"
    );
    assert_eq!(lost_off, dmg_off, "it only lands its own damage");
    assert_eq!(burn_off, IGNITE_FRAMES, "the burn is still refreshed");
    assert_eq!(cd_off, 0, "a refresh over a live burn keeps its cadence");
}

/// The `wall_ignite` latch dies with the combo (spec §6.2): an enemy that
/// recovers from hitstun without a 壁咚 bounce no longer leaves burning
/// boards on its next hit.
#[test]
fn wall_ignite_latch_clears_on_recovery_without_bounce() {
    fn latch(with: bool) -> (bool, bool) {
        let mut sim = sim(65);
        assert!(sim.equip("super_fire_fan_blade"), "the fire fan must equip");
        sim.weapon_traits.ignites_boards_3s = with;
        let melee = first_melee_enemy(&sim.content);
        let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
        set_hp(&mut sim, enemy, 1000); // no death clamp
        assert!(swing_once(&mut sim, false), "the swing starts");
        let latched_after_hit = match sim.entities.get(enemy) {
            Some(Entity::Combatant(t)) => t.wall_ignite,
            _ => unreachable!(),
        };
        // Walk the enemy out of hitstun without a wall bounce: burn off the
        // hit's hitstop, pin the body still, then step past the hitstun.
        match sim.entities.get_mut(enemy) {
            Some(Entity::Combatant(t)) => {
                while t.hitstop.is_frozen() {
                    t.hitstop.tick();
                }
                t.body.vel_xy = Vec2::ZERO;
            }
            _ => unreachable!(),
        }
        for _ in 0..MELEE_HITSTUN_FRAMES + 2 {
            sim.step_enemies(FIXED_DT_SEC);
        }
        let latched = match sim.entities.get(enemy) {
            Some(Entity::Combatant(t)) => t.wall_ignite,
            _ => unreachable!(),
        };
        (latched_after_hit, latched)
    }
    let (hit, recovery) = latch(true);
    assert!(hit, "the hit latches board ignition");
    assert!(!recovery, "recovery without a 壁咚 bounce clears the latch");
    let (hit_off, recovery_off) = latch(false);
    assert!(!hit_off, "without the trait the latch is never set");
    assert!(!recovery_off);
}

/// `dual_wield` (spec §6.2, jade 疾風双段斬): a connecting swing records a
/// pending second hit per target, dealt exactly
/// [`DUAL_WIELD_SECOND_HIT_FRAMES`] frames later — the tail replays the hit's
/// own damage and runs even while the player is frozen in hitstop.
#[test]
fn dual_wield_second_hit_lands_four_frames_later() {
    fn swing_then_ticks(with: bool, ticks: u32) -> (i32, i32, i32) {
        let mut sim = sim(68);
        assert!(
            sim.equip("super_jade_wakizashi"),
            "the jade wakizashi must equip"
        );
        sim.weapon_traits.dual_wield = with;
        let melee = first_melee_enemy(&sim.content);
        let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
        set_hp(&mut sim, enemy, 1000); // no death clamp
        assert!(swing_once(&mut sim, false), "the swing starts");
        let after_swing = hp_at(&sim, enemy);
        for _ in 0..ticks {
            sim.tick(&PlayerInput::none());
        }
        (after_swing, 1000 - after_swing, hp_at(&sim, enemy))
    }
    let (after, dmg, hp3) = swing_then_ticks(true, 3);
    assert_eq!(hp3, after, "the tail is not due yet at 3 frames");
    let (after4, dmg4, hp4) = swing_then_ticks(true, 4);
    assert_eq!(after4, after, "the setup is deterministic");
    assert_eq!(dmg4, dmg);
    assert_eq!(
        hp4,
        after4 - dmg4,
        "the tail lands exactly {DUAL_WIELD_SECOND_HIT_FRAMES} frames later, replaying the hit's own damage"
    );
    let (after8, _, hp8) = swing_then_ticks(false, 8);
    assert_eq!(hp8, after8, "without the trait nothing lands late");
}

/// The tail kill is reaped the same frame it lands:
/// [`DUAL_WIELD_SECOND_HIT_FRAMES`] frames after the swing, the dead enemy is
/// removed, one [`EventKind::EnemyDeath`] is emitted and the corpse drops
/// exactly its loot.
#[test]
fn dual_wield_tail_kill_drops_its_loot() {
    let mut sim = sim(69);
    assert!(
        sim.equip("super_jade_wakizashi"),
        "the jade wakizashi must equip"
    );
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
    let fd = sim.weapon_light;
    set_hp(&mut sim, enemy, 2 * fd.damage - 1); // the swing leaves it alive
    assert!(swing_once(&mut sim, false), "the swing starts");
    assert_eq!(
        hp_at(&sim, enemy),
        fd.damage - 1,
        "the swing leaves the enemy alive"
    );
    for _ in 0..DUAL_WIELD_SECOND_HIT_FRAMES {
        sim.tick(&PlayerInput::none());
    }
    assert!(sim.entities.get(enemy).is_none(), "the tail kill is reaped");
    assert_eq!(
        count_events(&sim, EventKind::EnemyDeath),
        1,
        "the reap emits one EnemyDeath"
    );
    let drops = sim
        .entities
        .iter()
        .filter(|(_, ent)| matches!(ent, Entity::Drop(_)))
        .count();
    assert_eq!(drops, 2, "the corpse drops exactly its two loot entries");
}

/// `micro_tornado_pull_140px` (spec §6.2, jade 吸聚): a connecting swing
/// spawns one 140 px micro tornado at the first target — never two at once —
/// and the vortex drags enemies and drops inward.
#[test]
fn micro_tornado_pulls_enemies_and_drops_one_at_a_time() {
    fn tornadoes_after_swing(with: bool) -> usize {
        let mut sim = sim(70);
        assert!(
            sim.equip("super_jade_wakizashi"),
            "the jade wakizashi must equip"
        );
        sim.weapon_traits.micro_tornado_pull_140px = with;
        let melee = first_melee_enemy(&sim.content);
        let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
        set_hp(&mut sim, enemy, 1000); // no death clamp
        assert!(swing_once(&mut sim, false), "the swing starts");
        tornado_count(&sim)
    }
    assert_eq!(
        tornadoes_after_swing(true),
        1,
        "the connecting swing spawns exactly one micro tornado"
    );
    assert_eq!(
        tornadoes_after_swing(false),
        0,
        "without the trait no tornado spawns"
    );

    // One at a time + the pull itself: a second connecting swing while the
    // first tornado lives adds nothing, and the vortex drags a distant enemy
    // and a drop inward.
    let mut sim = sim(76);
    assert!(
        sim.equip("super_jade_wakizashi"),
        "the jade wakizashi must equip"
    );
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
    sim.spawn_drop(Vec2::new(-40.0, 0.0), DropPayload::Koban(5), false);
    set_hp(&mut sim, enemy, 1000); // no death clamp
    assert!(swing_once(&mut sim, false), "the first swing starts");
    assert_eq!(tornado_count(&sim), 1, "the first swing spawns the tornado");

    // The cancel window opens at startup, so a confirmed hit lets the second
    // swing start immediately — and it must add no second tornado.
    assert!(
        swing_once(&mut sim, false),
        "the cancel window allows the second swing immediately"
    );
    assert_eq!(
        tornado_count(&sim),
        1,
        "a second connecting swing adds no second tornado"
    );

    // Drag the enemy and the drop into the vortex radius and step the zones.
    let center = Vec2::new(60.0, 0.0);
    match sim.entities.get_mut(enemy) {
        Some(Entity::Combatant(t)) => {
            t.body.pos_xy = Vec2::new(140.0, 0.0);
            t.body.vel_xy = Vec2::ZERO;
        }
        _ => unreachable!(),
    }
    for _ in 0..3 {
        sim.step_zones(FIXED_DT_SEC);
    }
    let enemy_pos = match sim.entities.get(enemy) {
        Some(Entity::Combatant(t)) => t.body.pos_xy,
        _ => unreachable!(),
    };
    let mut drop_pos = Vec2::ZERO;
    let mut drop_count = 0;
    for (_, ent) in sim.entities.iter() {
        if let Entity::Drop(d) = ent {
            drop_pos = d.pos_xy;
            drop_count += 1;
        }
    }
    assert_eq!(drop_count, 1, "exactly the spawned drop is in the arena");
    assert!(
        (enemy_pos - center).length() < 80.0,
        "the tornado drags the enemy inward: {enemy_pos:?} from {center:?}"
    );
    assert!(
        (drop_pos - center).length() < 100.0,
        "the tornado dragged the drop inward: {drop_pos:?} from {center:?}"
    );
}

/// The snapshot carries the new status flags, the zone timing/side fields and
/// a clone of the per-tick event feed.
#[test]
fn snapshot_carries_statuses_zones_and_the_event_feed() {
    let mut sim = sim(3);
    sim.player_mut().expect("player").ignite(60);
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(200.0, 0.0));
    if let Some(Entity::Combatant(c)) = sim.entities.get_mut(enemy) {
        c.shock(30);
    }
    sim.spawn_zone(
        ZoneKind::Fire,
        Vec2::new(0.0, 0.0),
        60.0,
        10,
        60,
        5,
        30,
        Side::Player,
    );
    push_event(&mut sim.events, EventKind::Dodge, Vec2::new(1.0, 2.0));

    let snap = sim.snapshot();
    let p = snap
        .combatants
        .iter()
        .find(|c| c.is_player)
        .expect("player");
    assert!(p.burning, "the ignited player reports burning");
    assert!(!p.shocked);
    let e = snap
        .combatants
        .iter()
        .find(|c| !c.is_player)
        .expect("enemy");
    assert!(e.shocked, "the shocked enemy reports shocked");
    assert!(!e.burning);

    let z = snap.zones.first().expect("the zone");
    assert_eq!(z.side, Side::Player);
    assert_eq!(z.delay_frames, 10);
    assert_eq!(z.life_frames, 60);
    assert!(!z.active, "the zone is still warming up");

    assert_eq!(snap.events.len(), 1, "the feed rides along, cloned");
    assert_eq!(snap.events[0].kind, EventKind::Dodge);
    assert_eq!(snap.events[0].pos, Vec2::new(1.0, 2.0));
}

// ---------------------------------------------------------------------------
// six_talismans_block_barrage — spec §6, 天照日輪戟: six talismans orbit the
// player while the halberd is the active weapon; a ready talisman stops one
// enemy ball whose sweep passes within its block radius, then rests 300
// frames. Swapping weapons hides the ring and blocks nothing, but the rests
// keep counting down.
// ---------------------------------------------------------------------------

/// Park every living enemy in the far corner so the wave director's spawns
/// never interfere with the ball geometry (the void-hole tests in effects.rs
/// park the same way).
fn park_enemies(sim: &mut Sim) {
    let corner = Vec2::new(sim.arena.max_x, sim.arena.max_y);
    for (_, ent) in sim.entities.iter_mut() {
        if let Entity::Combatant(c) = ent {
            if c.side != Side::Player && c.is_alive() {
                c.body.pos_xy = corner;
            }
        }
    }
}

/// The block itself (spec §6): one enemy ball from 400 px out is stopped by a
/// ready talisman — the ball dies, exactly one talisman rests 300 frames and
/// the other five stay ready, the player keeps full hp with no hitstop, and
/// the only event is `TalismanBlock` at the blocker's own spot. The rest
/// counts down every frame; the talisman is ready again exactly 300 frames
/// after the block.
#[test]
fn a_ready_talisman_stops_one_ball_and_is_ready_again_after_300_frames() {
    let mut sim = sim(2);
    assert!(sim.equip("ult_sunfire_halberd"), "the halberd must equip");
    let hp0 = sim.player().expect("player").hp;
    sim.spawn_projectile(
        Vec2::new(400.0, 0.0),
        Vec2::NEG_X,
        Side::Enemy,
        PROJECTILE_DAMAGE,
    );
    let mut block = None;
    for frame in 1..=40u32 {
        park_enemies(&mut sim);
        sim.tick(&PlayerInput::none());
        let block_pos = sim
            .events
            .iter()
            .find(|e| e.kind == EventKind::TalismanBlock)
            .map(|e| e.pos);
        let Some(block_pos) = block_pos else { continue };
        // One talisman stops one projectile: exactly one rests at the full
        // cooldown; the other five stay ready.
        let resting: Vec<usize> = sim
            .talismans
            .iter()
            .enumerate()
            .filter(|(_, cd)| **cd > 0)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(resting.len(), 1, "exactly one talisman rests");
        let idx = resting[0];
        assert_eq!(sim.talismans[idx], TALISMAN_COOLDOWN_FRAMES);
        // The event marks the blocker's own spot on the ring.
        let angle =
            (sim.frame as f32 * TALISMAN_SPIN_DEG_PER_FRAME + idx as f32 * 60.0).to_radians();
        let spot = sim.player().expect("player").body.pos_xy
            + Vec2::new(angle.cos(), angle.sin()) * TALISMAN_ORBIT_PX;
        assert!(
            (block_pos - spot).length() < 0.01,
            "the block event marks the talisman's spot"
        );
        // No damage, no hitstop: the ball died before any hit.
        assert_eq!(
            sim.player().expect("player").hp,
            hp0,
            "the player is untouched"
        );
        assert_eq!(
            sim.player().expect("player").hitstop.frames_remaining(),
            0,
            "the block causes no hitstop"
        );
        block = Some((frame, idx));
        break;
    }
    let (block_frame, idx) = block.expect("a talisman must stop the ball");
    // The rest counts down every frame — ready again exactly 300 frames later.
    let ready_again = block_frame + TALISMAN_COOLDOWN_FRAMES as u32;
    for frame in (block_frame + 1)..=ready_again {
        park_enemies(&mut sim);
        sim.tick(&PlayerInput::none());
        assert_eq!(
            sim.talismans[idx] as u32,
            ready_again - frame,
            "the rest counts down every frame"
        );
    }
}

/// Seven balls, one direction (spec §6): one talisman cannot stop them all —
/// each ball is stopped by a different ready talisman (or reaches the
/// player), the number of resting talismans equals the number of
/// `TalismanBlock` events, and the player still takes hits.
#[test]
fn seven_balls_are_not_all_stopped_by_one_talisman() {
    let mut sim = sim(4);
    assert!(sim.equip("ult_sunfire_halberd"), "the halberd must equip");
    let mut blocked = 0;
    for frame in 0..=60u32 {
        if frame < 35 && frame % 5 == 0 {
            sim.spawn_projectile(
                Vec2::new(400.0, 0.0),
                Vec2::NEG_X,
                Side::Enemy,
                PROJECTILE_DAMAGE,
            );
        }
        park_enemies(&mut sim);
        sim.tick(&PlayerInput::none());
        blocked += count_events(&sim, EventKind::TalismanBlock);
    }
    let resting = sim.talismans.iter().filter(|&&cd| cd > 0).count();
    assert_eq!(resting, blocked, "every block rests exactly one talisman");
    assert!(blocked >= 1, "the ring stops at least one of the seven");
    assert!(blocked < 7, "one talisman cannot stop all seven balls");
    let hp = sim.player().expect("player").hp;
    assert!(
        (0..PLAYER_MAX_HP).contains(&hp),
        "the balls that get through still hurt the player"
    );
}

/// The player's own balls pass through the ring untouched (spec §6): only
/// enemy shots are stopped.
#[test]
fn player_projectiles_pass_through_the_ring() {
    let mut sim = sim(6);
    assert!(sim.equip("ult_sunfire_halberd"), "the halberd must equip");
    // From (200, 0) toward the player: the sweep crosses talisman 0's rest
    // position at (85, 0) — a player ball must not be stopped by it.
    sim.spawn_projectile(
        Vec2::new(200.0, 0.0),
        Vec2::NEG_X,
        Side::Player,
        PROJECTILE_DAMAGE,
    );
    for _ in 0..30 {
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert_eq!(
        count_events(&sim, EventKind::TalismanBlock),
        0,
        "the ring does not stop the player's own ball"
    );
    assert!(sim.talismans.iter().all(|&cd| cd == 0), "no talisman rests");
    assert_eq!(projectile_count(&sim), 1, "the ball is still in flight");
}

/// Swapping weapons hides the ring and blocks nothing (spec §6), but the
/// rests keep counting down: after the swap the snapshot is all `None` and
/// the resting talisman is still one step closer to ready each frame. The
/// next ball connects with the player.
#[test]
fn swapping_weapons_hides_the_ring_and_stops_blocking() {
    let mut sim = sim(8);
    assert!(sim.equip("ult_sunfire_halberd"), "the halberd must equip");
    // Static frame (step-only): talisman 0 rests at (85, 0) on the ball's
    // line, so the first ball is stopped there.
    sim.spawn_projectile(
        Vec2::new(400.0, 0.0),
        Vec2::NEG_X,
        Side::Enemy,
        PROJECTILE_DAMAGE,
    );
    for _ in 0..25 {
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert_eq!(
        count_events(&sim, EventKind::TalismanBlock),
        1,
        "the first ball is stopped"
    );
    let resting: Vec<usize> = sim
        .talismans
        .iter()
        .enumerate()
        .filter(|(_, cd)| **cd > 0)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(resting.len(), 1, "exactly one talisman rests");
    let idx = resting[0];
    let cd0 = sim.talismans[idx];
    assert!(cd0 > 0, "the blocker rests");
    let snap = sim.snapshot();
    assert_eq!(
        snap.talismans.iter().filter(|t| t.is_some()).count(),
        5,
        "five talismans are visible while the halberd is active"
    );
    assert!(
        snap.talismans[idx].is_none(),
        "the resting talisman is hidden"
    );
    for (i, t) in snap.talismans.iter().enumerate() {
        if i != idx {
            let t = t.expect("the other five are visible");
            assert!(
                (t.world_pos.length() - TALISMAN_ORBIT_PX).abs() < 0.01,
                "each visible talisman rides the orbit"
            );
        }
    }
    // Swap: the ring vanishes from the snapshot and nothing is blocked.
    assert!(sim.equip("katana_iron"), "the swap target must equip");
    assert!(
        !sim.weapon_traits.six_talismans_block_barrage,
        "the katana has no talismans"
    );
    let snap = sim.snapshot();
    assert!(
        snap.talismans.iter().all(|t| t.is_none()),
        "the hidden ring reports no talismans"
    );
    // The rest keeps counting down while the weapon is stowed.
    for _ in 0..10 {
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert_eq!(
        sim.talismans[idx],
        cd0 - 10,
        "the rest counts down even while the weapon is stowed"
    );
    // The next ball connects: nothing blocks anymore.
    let hp0 = sim.player().expect("player").hp;
    sim.spawn_projectile(
        Vec2::new(400.0, 0.0),
        Vec2::NEG_X,
        Side::Enemy,
        PROJECTILE_DAMAGE,
    );
    for _ in 0..40 {
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert!(
        sim.player().expect("player").hp < hp0,
        "the unblocked ball connects with the player"
    );
    assert_eq!(
        count_events(&sim, EventKind::TalismanBlock),
        1,
        "only the first ball was ever stopped"
    );
}

/// Removing the trait disables the whole mechanic (spec §6): with the flag
/// off no ball is stopped, no talisman rests, and the ball connects.
#[test]
fn without_the_trait_nothing_is_blocked() {
    let mut sim = sim(10);
    assert!(sim.equip("ult_sunfire_halberd"), "the halberd must equip");
    sim.weapon_traits.six_talismans_block_barrage = false;
    sim.spawn_projectile(
        Vec2::new(400.0, 0.0),
        Vec2::NEG_X,
        Side::Enemy,
        PROJECTILE_DAMAGE,
    );
    for _ in 0..40 {
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert_eq!(
        count_events(&sim, EventKind::TalismanBlock),
        0,
        "without the trait no ball is stopped"
    );
    assert!(
        sim.talismans.iter().all(|&cd| cd == 0),
        "without the trait no talisman rests"
    );
    assert!(
        sim.player().expect("player").hp < PLAYER_MAX_HP,
        "the ball connects with the player"
    );
}

// ---------------------------------------------------------------------------
// heavy_soul_to_golden_fire_heal — spec §6, 天照日輪戟: an enemy slain by a
// heavy — by its own damage, or executed while a non-boss (max hp at or
// below 1000, ours) sits at or below 15% of max hp (ours) — drops exactly
// one extra golden fire beside its normal drops. The pickup is magnetised
// from spawn, flies from any distance, and heals a flat 5 hp (ours) on
// arrival, never above max hp.
// ---------------------------------------------------------------------------

/// Number of golden-fire pickups currently loose in the entity pool.
fn golden_fire_count(sim: &Sim) -> usize {
    sim.entities
        .iter()
        .filter(|(_, ent)| matches!(ent, Entity::Drop(d) if d.payload == DropPayload::GoldenFire))
        .count()
}

/// Equip the halberd and spawn the first melee enemy 100 px ahead at `hp`.
fn golden_fire_setup(seed: u64, hp: i32) -> (Sim, EntityKey) {
    let mut sim = sim(seed);
    assert!(sim.equip("ult_sunfire_halberd"), "the halberd must equip");
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(100.0, 0.0));
    set_hp(&mut sim, enemy, hp);
    (sim, enemy)
}

/// Spec §6: the heavy's kill drops exactly one golden fire beside the normal
/// drops — magnetised from spawn — and it heals a flat 5 hp (ours) on
/// arrival, from 100 px out.
#[test]
fn a_heavy_kill_drops_one_magnetised_golden_fire_that_heals() {
    let (mut sim, enemy) = golden_fire_setup(201, 20); // 28% — above the line
    let dmg = sim.weapon_heavy.damage;
    assert!(dmg >= 20, "the heavy must outdamage the setup");
    assert!(swing_once(&mut sim, true), "the heavy must start");
    assert_eq!(hp_at(&sim, enemy), 0, "the heavy's damage slays");
    sim.reap_dead();

    // One golden fire beside the enemy's two normal drops (koban + soulfire).
    let drops = sim
        .entities
        .iter()
        .filter(|(_, ent)| matches!(ent, Entity::Drop(_)))
        .count();
    assert_eq!(drops, 3, "one golden fire plus the two normal drops");
    assert_eq!(golden_fire_count(&sim), 1, "exactly one golden fire");
    let magnetised = sim.entities.iter().any(|(_, ent)| {
        matches!(
            ent,
            Entity::Drop(d) if d.payload == DropPayload::GoldenFire && d.magnetized
        )
    });
    assert!(magnetised, "the golden fire is magnetised from spawn");

    // It flies in and heals a flat 5 hp (ours) — the player starts wounded.
    let player = sim.player_key;
    set_hp(&mut sim, player, PLAYER_MAX_HP - 30);
    let hp0 = hp_at(&sim, player);
    for _ in 0..240 {
        sim.step_drops(FIXED_DT_SEC);
        if hp_at(&sim, player) > hp0 {
            break;
        }
    }
    assert_eq!(
        hp_at(&sim, player),
        hp0 + GOLDEN_FIRE_HEAL_HP,
        "the golden fire heals a flat 5 on arrival"
    );
}

/// Spec §6: the golden fire flies from any distance — 400 px, well past the
/// 260 px magnet radius where an ordinary drop would never lock on.
#[test]
fn a_golden_fire_flies_400px_and_heals() {
    let mut sim = sim(203);
    let player = sim.player_key;
    let ppos = match sim.entities.get(player) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!(),
    };
    set_hp(&mut sim, player, PLAYER_MAX_HP - 30);
    let hp0 = hp_at(&sim, player);
    sim.spawn_drop(ppos + Vec2::new(400.0, 0.0), DropPayload::GoldenFire, true);
    for _ in 0..240 {
        sim.step_drops(FIXED_DT_SEC);
        if hp_at(&sim, player) > hp0 {
            break;
        }
    }
    assert_eq!(
        hp_at(&sim, player),
        hp0 + GOLDEN_FIRE_HEAL_HP,
        "400 px out, the magnetised golden fire still arrives and heals"
    );
}

/// Spec §6: the execution line — a non-boss (max hp 1000, at the boss line)
/// left at 10% by the heavy's hit dies at once; left at 30% it survives.
#[test]
fn a_heavy_executes_at_10_percent_but_spares_30_percent() {
    fn post_hp(target_pct: i32) -> i32 {
        let mut sim = sim(205);
        assert!(sim.equip("ult_sunfire_halberd"), "the halberd must equip");
        let melee = first_melee_enemy(&sim.content);
        let enemy = sim.spawn_enemy(melee, Vec2::new(100.0, 0.0));
        {
            let c = match sim.entities.get_mut(enemy) {
                Some(Entity::Combatant(c)) => c,
                _ => unreachable!("the enemy must exist"),
            };
            c.max_hp = 1000; // at the boss line — the execution stays eligible
            // Pre-hit hp: the target fraction plus the heavy's own damage, so
            // the post-hit hp lands exactly on `target_pct` percent.
            c.hp = 1000 * target_pct / 100 + sim.weapon_heavy.damage;
        }
        assert!(swing_once(&mut sim, true), "the heavy must start");
        hp_at(&sim, enemy)
    }
    assert_eq!(post_hp(10), 0, "a non-boss left at 10% dies at once");
    assert_eq!(post_hp(30), 300, "an enemy left at 30% survives the heavy");
}

/// Spec §6: bosses are never executed — boss_kitsune (1650 max hp, over the
/// 1000 boss line) left at 10% by the heavy survives; only the damage lands.
#[test]
fn a_boss_at_10_percent_is_never_executed() {
    let mut sim = sim(207);
    assert!(sim.equip("ult_sunfire_halberd"), "the halberd must equip");
    let boss = sim
        .content
        .enemies
        .iter()
        .position(|e| e.id == "boss_kitsune")
        .unwrap_or_else(|| panic!("boss_kitsune must ship"));
    let enemy = sim.spawn_enemy(boss, Vec2::new(100.0, 0.0));
    {
        let c = match sim.entities.get_mut(enemy) {
            Some(Entity::Combatant(c)) => c,
            _ => unreachable!("the boss must exist"),
        };
        // 1650 max hp — over the boss line. Post-hit hp sits at exactly 10%.
        c.hp = 165 + sim.weapon_heavy.damage;
    }
    assert!(swing_once(&mut sim, true), "the heavy must start");
    assert_eq!(hp_at(&sim, enemy), 165, "10% of 1650 — the boss lives");
    let alive = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.is_alive(),
        _ => unreachable!("the boss must exist"),
    };
    assert!(alive, "the boss survives the heavy at 10%");
}

/// Spec §6: the light swing never latches — a light kill at 10% hp drops no
/// golden fire; the damage still slays.
#[test]
fn a_light_kill_drops_no_golden_fire() {
    let (mut sim, enemy) = golden_fire_setup(209, 7); // 10% of 70 — the line
    assert!(swing_once(&mut sim, false), "the light must start");
    assert_eq!(hp_at(&sim, enemy), 0, "the light's damage still slays");
    sim.reap_dead();
    assert_eq!(
        golden_fire_count(&sim),
        0,
        "a light kill drops no golden fire"
    );
}

/// Spec §6: the heal never pushes above max hp — a full-hp player stays full.
#[test]
fn a_golden_fire_never_heals_above_max_hp() {
    let mut sim = sim(211);
    let ppos = match sim.entities.get(sim.player_key) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!(),
    };
    // The player starts at full hp: a golden fire right beside them is
    // collected at once and must not overheal.
    sim.spawn_drop(ppos + Vec2::new(30.0, 0.0), DropPayload::GoldenFire, true);
    for _ in 0..240 {
        sim.step_drops(FIXED_DT_SEC);
        if golden_fire_count(&sim) == 0 {
            break;
        }
    }
    assert_eq!(golden_fire_count(&sim), 0, "the pickup was collected");
    assert_eq!(
        hp_at(&sim, sim.player_key),
        PLAYER_MAX_HP,
        "full hp stays full — no overheal"
    );
}

/// Spec §6: without the trait the whole mechanic is inert — a heavy kill
/// drops no golden fire, and a non-boss at 10% is never executed.
#[test]
fn without_the_trait_nothing_is_executed_or_dropped() {
    // The kill path: the heavy still slays, but no golden fire follows.
    // (Scoped: the local `sim` must not shadow the `sim(seed)` helper below.)
    {
        let (mut sim, enemy) = golden_fire_setup(213, 20);
        sim.weapon_traits.heavy_soul_to_golden_fire_heal = false;
        assert!(swing_once(&mut sim, true), "the heavy must start");
        assert_eq!(hp_at(&sim, enemy), 0, "the heavy's damage still slays");
        sim.reap_dead();
        assert_eq!(
            golden_fire_count(&sim),
            0,
            "without the trait no golden fire drops"
        );
    }

    // The execution path: a non-boss at 10% survives the heavy untouched.
    let mut sim = sim(215);
    assert!(sim.equip("ult_sunfire_halberd"), "the halberd must equip");
    sim.weapon_traits.heavy_soul_to_golden_fire_heal = false;
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(100.0, 0.0));
    {
        let c = match sim.entities.get_mut(enemy) {
            Some(Entity::Combatant(c)) => c,
            _ => unreachable!("the enemy must exist"),
        };
        c.max_hp = 1000; // at the boss line — eligible, but the trait is off
        c.hp = 100 + sim.weapon_heavy.damage; // post-hit: exactly 10%
    }
    assert!(swing_once(&mut sim, true), "the heavy must start");
    assert_eq!(
        hp_at(&sim, enemy),
        100,
        "without the trait nothing is executed"
    );
}

/// Spec §6 + §1: the 奧義 finisher swings the heavy frame data — its kill
/// latches the golden fire too.
#[test]
fn the_finisher_kill_drops_one_golden_fire() {
    let (mut sim, enemy) = finisher_setup(217);
    assert!(sim.equip("ult_sunfire_halberd"), "the halberd must equip");
    // Equip reset the gauge: re-arm the 奧義 for the next heavy.
    sim.special_gauge = 1.0;
    // The finisher deals double damage (ours): set the enemy just under it,
    // so the finisher's own hit lands the kill.
    let dmg = sim.weapon_heavy.damage;
    set_hp(&mut sim, enemy, 2 * dmg - 1);
    start_swing(&mut sim, true);
    assert!(sim.finisher, "the swing latches as the finisher");
    finish_swing(&mut sim, enemy, true);
    assert_eq!(hp_at(&sim, enemy), 0, "the finisher's damage slays");
    sim.reap_dead();
    assert_eq!(
        golden_fire_count(&sim),
        1,
        "the finisher kill drops one golden fire"
    );
}

// ---------------------------------------------------------------------------
// 奧義 finisher — spec §1: a heavy swing started on a full gauge (>= 1.0) is
// the finisher — the gauge is spent exactly once at the swing's start, its
// hits deal double damage (ours), freeze 12 frames, shake 15 px, and emit
// `Finisher` events, and they never refill the gauge. Proven here for the
// katana baseline, the matchlock ball, interruption, and every weapon.
// ---------------------------------------------------------------------------

/// Buffer a heavy (or light) press and `step_player` to the first active
/// frame of the swing. The press goes through the real input path, so the
/// 奧義 latch arms exactly as it does in a live run — unlike `swing_once`,
/// which calls `begin_attack` directly. The swing is left unresolved.
fn start_swing(sim: &mut Sim, heavy: bool) {
    // A fresh release-press so the buffer sees the rising edge.
    sim.buffer_input(&PlayerInput::none());
    let press = PlayerInput {
        light: !heavy,
        heavy,
        ..PlayerInput::none()
    };
    sim.buffer_input(&press);
    let fd = if heavy {
        sim.weapon_heavy
    } else {
        sim.weapon_light
    };
    // The press starts the swing (elapsed 0); the wind-up runs the next
    // `startup - 1` steps, so `startup + 1` calls reach the first active frame.
    for _ in 0..=fd.startup_frames {
        sim.step_player(&press, FIXED_DT_SEC);
    }
}

/// Resolve the live swing, then tick it out so the fighter is Idle again.
/// Returns the hp the enemy under `enemy` lost.
fn finish_swing(sim: &mut Sim, enemy: EntityKey, heavy: bool) -> i32 {
    let hp0 = hp_at(sim, enemy);
    sim.resolve_melee();
    let dmg = hp0 - hp_at(sim, enemy);
    let fd = if heavy {
        sim.weapon_heavy
    } else {
        sim.weapon_light
    };
    for _ in 0..fd.total_frames() {
        sim.step_player(&PlayerInput::none(), FIXED_DT_SEC);
    }
    dmg
}

/// One full swing (light or heavy) through the real input path.
fn input_swing_damage(sim: &mut Sim, enemy: EntityKey, heavy: bool) -> i32 {
    start_swing(sim, heavy);
    finish_swing(sim, enemy, heavy)
}

/// Fresh sim with a point-blank enemy (60 px ahead) and the player facing it.
fn finisher_setup(seed: u64) -> (Sim, EntityKey) {
    let mut sim = sim(seed);
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(60.0, 0.0));
    set_hp(&mut sim, enemy, 10_000); // no death clamp
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
    }
    (sim, enemy)
}

/// Spec §1: a heavy started on the full gauge deals double damage (ours) and
/// the gauge is spent exactly once — at the swing's start.
#[test]
fn full_gauge_heavy_deals_double_damage_and_spends_the_gauge() {
    let (mut sim, enemy) = finisher_setup(101);
    // Baseline: a heavy on an empty gauge deals the profile damage.
    sim.special_gauge = 0.0;
    let normal = input_swing_damage(&mut sim, enemy, true);
    assert_eq!(
        normal, sim.weapon_heavy.damage,
        "the baseline heavy lands clean"
    );

    // 奧義: full gauge, the next heavy is the finisher.
    sim.special_gauge = 1.0;
    start_swing(&mut sim, true);
    assert!(sim.finisher, "the swing latches as the finisher");
    assert_eq!(
        sim.special_gauge, 0.0,
        "the gauge is spent when the swing starts"
    );
    let dmg = finish_swing(&mut sim, enemy, true);
    assert_eq!(dmg, normal * 2, "the finisher's hit deals double damage");
    assert_eq!(
        sim.special_gauge, 0.0,
        "the finisher's own hit never refills the gauge"
    );
}

/// Spec §1: the threshold is `>= 1.0` — 0.99 is an ordinary heavy.
#[test]
fn an_almost_full_gauge_heavy_is_an_ordinary_swing() {
    let (mut sim, enemy) = finisher_setup(115);
    sim.special_gauge = 0.0;
    let normal = input_swing_damage(&mut sim, enemy, true);

    sim.special_gauge = 0.99;
    start_swing(&mut sim, true);
    assert!(!sim.finisher, "0.99 must not arm the finisher");
    assert_eq!(sim.special_gauge, 0.99, "the gauge is not spent below 1.0");
    let dmg = finish_swing(&mut sim, enemy, true);
    assert_eq!(dmg, normal, "the heavy deals ordinary damage");
    assert_eq!(sim.special_gauge, 1.0, "the hit refills the gauge to full");
}

/// Spec §1: only the heavy spends the gauge — a light swing clears the latch
/// and leaves the full gauge untouched.
#[test]
fn a_light_swing_never_spends_the_gauge() {
    let (mut sim, enemy) = finisher_setup(111);
    sim.special_gauge = 1.0;
    start_swing(&mut sim, false);
    assert!(!sim.finisher, "a light swing is never the finisher");
    assert_eq!(
        sim.special_gauge, 1.0,
        "the light swing does not spend the gauge"
    );
    let dmg = finish_swing(&mut sim, enemy, false);
    assert_eq!(
        dmg, sim.weapon_light.damage,
        "the light hit deals profile damage"
    );
    assert_eq!(
        sim.special_gauge, 1.0,
        "the gauge stays full for the next heavy"
    );
}

/// Spec §1: spent once per swing — after the finisher swing ends, the next
/// heavy is an ordinary swing again and the latch is cleared.
#[test]
fn the_finisher_is_spent_once_and_the_next_heavy_is_normal() {
    let (mut sim, enemy) = finisher_setup(103);
    sim.special_gauge = 0.0;
    let normal = input_swing_damage(&mut sim, enemy, true);

    sim.special_gauge = 1.0;
    let finisher = input_swing_damage(&mut sim, enemy, true);
    assert_eq!(finisher, normal * 2, "the finisher doubles the damage");
    assert_eq!(sim.special_gauge, 0.0, "the gauge stays spent");
    assert!(!sim.finisher, "the latch clears once the swing ends");

    let again = input_swing_damage(&mut sim, enemy, true);
    assert_eq!(again, normal, "the next heavy is ordinary again");
    assert!(
        (sim.special_gauge - SPECIAL_GAIN_PER_HIT).abs() < 1e-6,
        "the ordinary hit refills the gauge as usual, got {}",
        sim.special_gauge
    );
}

/// Spec §1 + §6.1: the matchlock's heavy fires one ball — on the full gauge
/// the ball carries the finisher flag, deals double damage (ours), and never
/// refills the gauge.
#[test]
fn the_matchlock_finisher_ball_deals_double_damage() {
    let mut sim = sim(113);
    assert!(sim.equip("tanegashima_std"), "the matchlock must equip");
    let melee = first_melee_enemy(&sim.content);
    let enemy = sim.spawn_enemy(melee, Vec2::new(600.0, 0.0));
    set_hp(&mut sim, enemy, 10_000);
    {
        let p = sim.player_mut().expect("player");
        p.facing = Vec2::X;
    }
    sim.special_gauge = 1.0;
    start_swing(&mut sim, true);
    assert_eq!(
        sim.special_gauge, 0.0,
        "the gauge is spent when the swing starts"
    );
    assert_eq!(projectile_count(&sim), 1, "exactly one ball per attack");
    assert!(
        sim.entities
            .iter()
            .any(|(_, e)| matches!(e, Entity::Projectile(p) if p.finisher)),
        "the ball carries the finisher flag"
    );
    // The ball covers the 680 px envelope in ~48 frames; 90 steps connect.
    for _ in 0..90 {
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert_eq!(
        hp_at(&sim, enemy),
        10_000 - sim.weapon_heavy.damage * 2,
        "the finisher ball doubles the damage"
    );
    assert_eq!(
        sim.special_gauge, 0.0,
        "the finisher ball never refills the gauge"
    );
}

/// Spec §1: an interrupted finisher does not leak — hitstun cancels the
/// swing, clears the latch, and the next heavy is ordinary.
#[test]
fn an_interrupted_finisher_does_not_leak_into_the_next_swing() {
    let (mut sim, enemy) = finisher_setup(107);
    sim.special_gauge = 1.0;
    start_swing(&mut sim, true);
    assert!(sim.finisher, "the gauge-spending swing latches");
    // Interrupt: hitstun cancels the swing mid-startup.
    sim.player_mut()
        .expect("player")
        .fighter
        .enter_hitstun(MELEE_HITSTUN_FRAMES);
    for _ in 0..MELEE_HITSTUN_FRAMES + 2 {
        sim.step_player(&PlayerInput::none(), FIXED_DT_SEC);
    }
    assert!(
        !sim.finisher,
        "an interrupted finisher must not survive the interruption"
    );
    assert_eq!(sim.special_gauge, 0.0, "the spent gauge is not returned");

    // The next heavy is ordinary: no doubling, no `Finisher` event.
    sim.events.clear();
    let dmg = input_swing_damage(&mut sim, enemy, true);
    assert_eq!(
        dmg, sim.weapon_heavy.damage,
        "the next heavy is a normal swing"
    );
    assert_eq!(
        count_events(&sim, EventKind::Finisher),
        0,
        "no finisher event leaks"
    );
}

/// Spec §1: the finisher's hit brings its own feel — 12 frames of hitstop
/// (ours, outranking the katana heavy's own 6), 15 px of shake (ours) with
/// the heavy row's decay, and a `Finisher` event at the swing's start (on
/// the player) and at the target on the hit.
#[test]
fn the_finisher_hit_brings_its_own_hitstop_shake_and_events() {
    let (mut sim, enemy) = finisher_setup(109);
    sim.special_gauge = 1.0;
    start_swing(&mut sim, true);
    // The swing-start beat rides on the player.
    assert_eq!(
        count_events(&sim, EventKind::Finisher),
        1,
        "the start emits one event"
    );
    let start_ev = sim
        .events
        .iter()
        .find(|e| e.kind == EventKind::Finisher)
        .expect("start event");
    assert_eq!(
        start_ev.pos,
        sim.player_pos(),
        "the start beat rides on the player"
    );

    sim.resolve_melee();
    // Hitstop: the finisher freezes the target 12 frames (ours) — the katana
    // heavy's own hitstop is 6, and `Hitstop::apply` keeps the max.
    let frozen = match sim.entities.get(enemy) {
        Some(Entity::Combatant(t)) => t.hitstop.frames_remaining(),
        _ => unreachable!(),
    };
    assert_eq!(
        frozen, FINISHER_HITSTOP_FRAMES,
        "the finisher freezes 12 frames"
    );
    // Shake: 15 px (ours) with the heavy row's decay — the strongest impulse.
    assert!(
        (sim.shake.length() - FINISHER_SHAKE_PX).abs() < 1e-3,
        "the finisher shakes 15 px, got {}",
        sim.shake.length()
    );
    assert_eq!(
        sim.shake_decay, SHAKE_HEAVY_HIT_DECAY,
        "the shake remembers heavy decay"
    );
    // The hit beat rides on the target — one event per struck target.
    assert_eq!(
        count_events(&sim, EventKind::Finisher),
        2,
        "the hit emits one more event"
    );
    let epos = match sim.entities.get(enemy) {
        Some(Entity::Combatant(t)) => t.body.pos_xy,
        _ => unreachable!(),
    };
    assert!(
        sim.events
            .iter()
            .filter(|e| e.kind == EventKind::Finisher)
            .any(|e| e.pos == epos),
        "the hit beat rides on the target"
    );
}

/// Every shipped weapon survives 1 500 frames of seeded random input with the
/// gauge periodically forced full: the finisher path runs constantly and the
/// run stays clean — finite coordinates, arena bounds, gauge in [0, 1], and
/// at least one `Finisher` event per weapon.
#[test]
fn every_weapon_finisher_fuzz_is_clean() {
    let content = content();
    for (wi, weapon) in content.weapons.iter().enumerate() {
        let mut sim = sim(0x5EED_0200 + wi as u64);
        assert!(sim.equip(&weapon.id), "{} must be equippable", weapon.id);
        let melee = first_melee_enemy(&sim.content);
        for i in 0..4 {
            let a = i as f32 * (std::f32::consts::TAU / 4.0);
            sim.spawn_enemy(melee, Vec2::new(a.cos(), a.sin()) * 120.0);
        }
        let mut rng = ChaCha8Rng::seed_from_u64(0xF00D + 0x200 + wi as u64);
        let mut finisher_seen = 0usize;
        for frame in 0..1_500u32 {
            god_mode(&mut sim);
            if frame % 97 == 96 {
                // Force the gauge full so the 奧義 path arms constantly.
                sim.special_gauge = 1.0;
            }
            if frame % 600 == 599 && sim.living_enemies() < 3 {
                let a = rng.random_range(0.0f32..std::f32::consts::TAU);
                sim.spawn_enemy(melee, Vec2::new(a.cos(), a.sin()) * 150.0);
            }
            let mut input = random_input(&mut rng);
            // Bias the fuzz toward the heavy button so finishers arm often.
            if rng.random_range(0.0f32..1.0) < 0.25 {
                input.heavy = true;
            }
            sim.tick(&input);
            finisher_seen += count_events(&sim, EventKind::Finisher);
            assert_invariants(&sim);
            assert!(
                sim.special_gauge >= 0.0 && sim.special_gauge <= 1.0,
                "{}: the special gauge stays in [0, 1], got {}",
                weapon.id,
                sim.special_gauge
            );
        }
        assert!(
            finisher_seen > 0,
            "{}: the fuzz must actually exercise the finisher",
            weapon.id
        );
    }
}

// ---------------------------------------------------------------------------
// 足輕槍兵 thrust — spec §7: the spearman's swing is a straight narrow line
// ---------------------------------------------------------------------------

/// Spec §7: the spearman's thrust reaches a player standing still at its
/// full data range (140 px — what the brain sees for a thrust, so it never
/// closes in), carrying the spearman's own 8 px damage. The 32-frame cap is
/// what makes this test fail without the special: a generic melee enemy only
/// closes to the ~107.6 px swing cap first, and its swing would not land
/// until ~frame 41.
#[test]
fn thrust_hits_a_standing_player_at_its_full_data_range() {
    let mut sim = sim(71);
    let spear = spear_def(&sim.content);
    sim.spawn_enemy(spear, Vec2::new(140.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    for _ in 1..=32 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        let hp = hp_at(&sim, sim.player_key);
        if hp < hp0 {
            assert_eq!(
                hp0 - hp,
                8,
                "the thrust lands with the spearman's own damage"
            );
            assert_invariants(&sim);
            return;
        }
    }
    panic!("the spearman's thrust must reach a standing player at 140 px");
}

/// Spec §7: the thrust is a narrow line — 40 px wide in total. A player 60 px
/// off the line is missed; the identical swing against a player on the line
/// hits, so the miss is the line's shape, not a dead swing.
#[test]
fn thrust_misses_a_player_60px_off_the_line() {
    let mut sim = sim(73);
    let spear = spear_def(&sim.content);
    // The spearman at the origin facing +x; the player 100 px down the line
    // but 60 px off it.
    let enemy = sim.spawn_enemy(spear, Vec2::ZERO);
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(100.0, 60.0);
    }
    let hp0 = hp_at(&sim, sim.player_key);
    let fd = enemy_melee_frame_data();
    {
        let c = sim.entities.get_mut(enemy).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.facing = Vec2::X;
        c.fighter.begin_attack(fd);
    }
    sim.resolve_melee();
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "60 px off the line is outside the 20 px half-width + 22 px body"
    );
    // Control: the identical setup with the player on the line hits — the
    // swing is live, the miss is the line's shape.
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(100.0, 0.0);
        let c = sim.entities.get_mut(enemy).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        for _ in 0..fd.total_frames() {
            c.fighter.tick();
        }
        c.fighter.begin_attack(fd);
    }
    sim.resolve_melee();
    assert_eq!(
        hp0 - hp_at(&sim, sim.player_key),
        8,
        "the same swing hits with the player on the line"
    );
    assert_invariants(&sim);
}

/// Spec §5.1/§9: dodge i-frames make the target untouchable — every other
/// rule of `resolve_swing` is preserved, the thrust included. The player is
/// squarely on the line but dodging; the swing connects with nothing.
#[test]
fn thrust_misses_a_player_dodging_on_iframes() {
    let mut sim = sim(79);
    let spear = spear_def(&sim.content);
    let enemy = sim.spawn_enemy(spear, Vec2::new(100.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    {
        let p = sim.player_mut().expect("player");
        assert!(p.fighter.begin_dodge(), "the dodge must start from idle");
    }
    {
        let c = sim.entities.get_mut(enemy).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.facing = Vec2::NEG_X; // toward the player
        c.fighter.begin_attack(enemy_melee_frame_data());
    }
    sim.resolve_melee();
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "dodge i-frames make the player untouchable, thrust or not"
    );
    assert_invariants(&sim);
}

/// Spec §5.3/§9: the thrust is parriable like any swing — a perfect parry
/// negates its damage and staggers the spearman (彈劍破勢), emitting the
/// Parry event at the defender.
#[test]
fn perfect_parry_staggers_the_spearman() {
    let mut sim = sim(83);
    let spear = spear_def(&sim.content);
    let enemy = sim.spawn_enemy(spear, Vec2::new(50.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    {
        let p = sim.player_mut().expect("player");
        assert!(p.fighter.begin_parry(), "the parry must start from idle");
    }
    {
        let c = sim.entities.get_mut(enemy).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.facing = Vec2::NEG_X; // toward the player
        c.fighter.begin_attack(enemy_melee_frame_data());
    }
    sim.resolve_melee();
    assert_eq!(
        count_events(&sim, EventKind::Parry),
        1,
        "the thrust is parried"
    );
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "a perfect parry negates the damage"
    );
    match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => assert!(
            c.fighter.in_hitstun(),
            "the perfect parry staggers the spearman"
        ),
        _ => unreachable!("the test key must name a combatant"),
    }
    assert_invariants(&sim);
}

/// Spec §7 + the token invariant: hitstun during the telegraph cancels the
/// pending thrust — the wind-up never becomes a swing — and the brain frees
/// the spearman's attack token once it sees the stun.
#[test]
fn hitstun_during_the_telegraph_cancels_the_thrust_and_frees_the_token() {
    let mut sim = sim(89);
    let spear = spear_def(&sim.content);
    let enemy = sim.spawn_enemy(spear, Vec2::new(140.0, 0.0));
    // Frame 1: the spearman winds up on its token — the thrust sees its full
    // 140 px range, so it never closes in.
    sim.step_enemies(FIXED_DT_SEC);
    assert_eq!(
        sim.tokens.melee_held(),
        1,
        "the wind-up runs on a held token"
    );
    // The player's light swing lands on the wind-up: the katana light circle
    // covers 140 px (62.5 centre + 86 radius + 24 body).
    let enemy_hp0 = hp_at(&sim, enemy);
    assert!(swing_once(&mut sim, false), "the player's swing must start");
    assert_eq!(
        enemy_hp0 - hp_at(&sim, enemy),
        sim.weapon_light.damage,
        "the wind-up eats the katana light"
    );
    // Hitstop freezes the spearman a few frames; once the brain sees the
    // hitstun it drops the token and the wind-up dies with the stun.
    let hp0 = hp_at(&sim, sim.player_key);
    let mut freed = false;
    for _ in 0..10 {
        sim.step_enemies(FIXED_DT_SEC);
        if sim.tokens.melee_held() == 0 {
            freed = true;
            break;
        }
    }
    assert!(freed, "hitstun must free the spearman's attack token");
    // The cancelled wind-up never becomes a swing: nothing lands on the way
    // out of the stun (18 frames, minus the 3 frozen ones).
    for _ in 0..12 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        assert_eq!(
            hp_at(&sim, sim.player_key),
            hp0,
            "the cancelled telegraph must not hit"
        );
    }
    assert_invariants(&sim);
}

/// Spec §7 + the token invariant: hitstun during the swing cancels the live
/// thrust before it can resolve, and the brain frees the token once it sees
/// the stun. The stun mirrors what `apply_melee_hit` applies (damage + 18
/// frames + light hitstop).
#[test]
fn hitstun_during_the_swing_cancels_the_hit_and_frees_the_token() {
    let mut sim = sim(97);
    let spear = spear_def(&sim.content);
    let enemy = sim.spawn_enemy(spear, Vec2::new(140.0, 0.0));
    // Drive the real AI: 26 frames of telegraph, then the thrust fires and
    // goes active on the same frame (startup 0).
    let mut active = false;
    for _ in 0..40 {
        sim.step_enemies(FIXED_DT_SEC);
        active = match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) => c.fighter.attack_is_active(),
            _ => unreachable!("the test key must name a combatant"),
        };
        if active {
            break;
        }
    }
    assert!(
        active,
        "the spearman's thrust must go active within 40 frames"
    );
    assert_eq!(
        sim.tokens.melee_held(),
        1,
        "the swing runs on its held token"
    );

    // The player's hit lands mid-swing: the live swing is cancelled before
    // `resolve_melee` can read it.
    {
        let c = sim.entities.get_mut(enemy).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.hurt(18);
        c.fighter.enter_hitstun(MELEE_HITSTUN_FRAMES);
        c.body.in_hitstun = true;
        c.hitstop.apply(HITSTOP_LIGHT_FRAMES);
    }
    let hp0 = hp_at(&sim, sim.player_key);
    sim.resolve_melee();
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "the cancelled swing must not hit"
    );

    // The brain sees the hitstun and frees the token.
    let mut freed = false;
    for _ in 0..10 {
        sim.step_enemies(FIXED_DT_SEC);
        if sim.tokens.melee_held() == 0 {
            freed = true;
            break;
        }
    }
    assert!(freed, "hitstun must free the spearman's attack token");
    // And the cancelled swing never lands on the way out of the stun.
    for _ in 0..12 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        assert_eq!(
            hp_at(&sim, sim.player_key),
            hp0,
            "the cancelled swing must not hit"
        );
    }
    assert_invariants(&sim);
}

/// Spec §7: the thrust commits its facing for the whole swing — a mid-swing
/// re-face would rotate the thrust line off its target. The player stepping
/// sideways during the swing stays off the line and is not hit; the facing
/// itself never moves.
#[test]
fn thrust_facing_stays_fixed_while_the_swing_runs() {
    let mut sim = sim(101);
    let spear = spear_def(&sim.content);
    // The spearman at (200, 0), the player at (60, 0): 140 px apart, squarely
    // in the thrust's seen range.
    let enemy = sim.spawn_enemy(spear, Vec2::new(200.0, 0.0));
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(60.0, 0.0);
    }
    // Run the real AI until the thrust fires (26-frame telegraph, then the
    // swing begins facing the player).
    let mut swung = false;
    for _ in 0..40 {
        sim.step_enemies(FIXED_DT_SEC);
        swung = match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) => c.fighter.attack_is_active(),
            _ => unreachable!("the test key must name a combatant"),
        };
        if swung {
            break;
        }
    }
    assert!(
        swung,
        "the spearman's thrust must go active within 40 frames"
    );
    let facing_at_swing = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.facing,
        _ => unreachable!("the test key must name a combatant"),
    };
    assert!(
        (facing_at_swing - Vec2::NEG_X).length() < 1e-3,
        "the thrust starts aimed at the player"
    );
    // The player steps 60 px off the line while the swing is still live.
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(140.0, 60.0);
    }
    let hp0 = hp_at(&sim, sim.player_key);
    // A few more frames of the live swing: the Hold branch must NOT re-face.
    for _ in 0..3 {
        sim.step_enemies(FIXED_DT_SEC);
    }
    let facing_now = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.facing,
        _ => unreachable!("the test key must name a combatant"),
    };
    assert!(
        (facing_now - facing_at_swing).length() < 1e-3,
        "the thrust's facing is committed for the whole swing"
    );
    // And the off-line player is not touched: the line never rotated onto
    // them.
    sim.resolve_melee();
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "the committed thrust line stays off the stepped-aside player"
    );
    assert_invariants(&sim);
}

// ---------------------------------------------------------------------------
// 僧兵 windmill sweep — spec §7: the monk's swing is the front half-disc of
// his own 170 px attack range, live for 10 frames (ours), hitting at most
// once per sweep; its token is held until the sweep ends
// ---------------------------------------------------------------------------

/// Spec §7: the sweep's half-disc reaches the player standing at the monk's
/// full 170 px data range — what the brain sees for `windmill_sweep`, so he
/// never closes in — carrying the monk's own 14 damage, and one sweep hits
/// the player exactly once. The 50-frame cap is what makes this test fail
/// without the special: a generic melee enemy only closes to the ~107.6 px
/// swing cap first, and its swing would not land until ~frame 60.
#[test]
fn windmill_sweep_hits_a_player_at_170px_once_for_its_data_damage() {
    let mut sim = sim(103);
    let monk = monk_def(&sim.content);
    // Exactly 170 px out: the edge of the seen range — in range from frame 1.
    sim.spawn_enemy(monk, Vec2::new(170.0, 0.0));
    let player = sim.player_key;
    let hp0 = hp_at(&sim, player);
    let mut hits = 0;
    let mut prev_hp = hp0;
    // 32 telegraph frames + the frame that flips to Attack + the sweep's
    // active window and recovery: 50 covers one whole sweep, and stays far
    // clear of a second (cooldown 24 + telegraph 32 puts it near frame 110).
    for frame in 1..=50 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        let hp = hp_at(&sim, player);
        if hp < prev_hp {
            hits += 1;
            assert_eq!(
                prev_hp - hp,
                14,
                "the sweep carries the monk's own data damage"
            );
            assert_eq!(
                frame, 34,
                "the sweep lands on its first active frame (telegraph 32 + attack + active)"
            );
            prev_hp = hp;
        }
    }
    assert_eq!(hits, 1, "one sweep hits the player at most once");
    assert_eq!(
        hp0 - hp_at(&sim, player),
        14,
        "exactly one hit of 14 damage across the whole sweep"
    );
    assert_invariants(&sim);
}

/// Spec §7: the sweep is the front half-disc of the monk's 170 px — a player
/// 60 px behind the monk is never hit; the identical swing against a player
/// in front hits for the monk's 14, so the miss is the half-disc's shape,
/// not a dead swing.
#[test]
fn windmill_sweep_misses_a_player_behind_the_monk() {
    let mut sim = sim(151);
    let monk = monk_def(&sim.content);
    // The monk at the origin facing +x; the player 60 px behind, on -x.
    let enemy = sim.spawn_enemy(monk, Vec2::ZERO);
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(-60.0, 0.0);
    }
    let hp0 = hp_at(&sim, sim.player_key);
    // The monk's own swing shape: his data damage and the sweep's 10-frame
    // active window (ours) — the same `FrameData` `step_enemies` builds.
    let mut fd = enemy_melee_frame_data();
    fd.damage = 14;
    fd.active_frames = specials::WINDMILL_ACTIVE_FRAMES;
    {
        let c = sim.entities.get_mut(enemy).expect("monk");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.facing = Vec2::X;
        c.fighter.begin_attack(fd);
    }
    sim.resolve_melee();
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "60 px behind the monk is outside the half-disc"
    );
    // Control: the identical swing with the player in front hits for the
    // monk's 14 — the sweep is live, the miss is its shape.
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(60.0, 0.0);
        let c = sim.entities.get_mut(enemy).expect("monk");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        for _ in 0..fd.total_frames() {
            c.fighter.tick();
        }
        c.fighter.begin_attack(fd);
    }
    sim.resolve_melee();
    assert_eq!(
        hp0 - hp_at(&sim, sim.player_key),
        14,
        "the same sweep hits with the player in front"
    );
    assert_invariants(&sim);
}

/// Spec §5.1/§9 + §7: dodge i-frames (12) outlast the sweep's whole 10-frame
/// active window — the hitbox stays live through every one of those frames,
/// and the dodging player is never touched.
#[test]
fn windmill_sweep_misses_a_player_dodging_through_the_active_frames() {
    let mut sim = sim(157);
    let monk = monk_def(&sim.content);
    let enemy = sim.spawn_enemy(monk, Vec2::new(100.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    {
        let p = sim.player_mut().expect("player");
        assert!(p.fighter.begin_dodge(), "the dodge must start from idle");
    }
    {
        let c = sim.entities.get_mut(enemy).expect("monk");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.facing = Vec2::NEG_X; // toward the player at the origin
        let mut fd = enemy_melee_frame_data();
        fd.damage = 14;
        fd.active_frames = specials::WINDMILL_ACTIVE_FRAMES;
        c.fighter.begin_attack(fd);
    }
    // Resolve every frame of the sweep's active window: the hitbox is live
    // throughout, the player invulnerable throughout — no hit.
    for _ in 0..specials::WINDMILL_ACTIVE_FRAMES {
        let c = sim.entities.get(enemy).expect("monk");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        assert!(
            c.fighter.attack_is_active(),
            "the sweep's hitbox must stay live through its whole window"
        );
        sim.resolve_melee();
        assert_eq!(
            hp_at(&sim, sim.player_key),
            hp0,
            "dodge i-frames cover the whole active window"
        );
        {
            let c = sim.entities.get_mut(enemy).expect("monk");
            let Entity::Combatant(c) = c else {
                unreachable!()
            };
            c.fighter.tick();
        }
        {
            let p = sim.player_mut().expect("player");
            p.fighter.tick();
        }
    }
    assert_invariants(&sim);
}

/// Spec §7, item 2: the sweep commits its facing when it starts — a
/// mid-sweep re-face would rotate the half-circle off its target. The player
/// stepping behind the monk during the sweep stays outside the locked
/// half-disc and is not hit; the facing itself never moves.
#[test]
fn windmill_facing_stays_fixed_while_the_sweep_runs() {
    let mut sim = sim(181);
    let monk = monk_def(&sim.content);
    // The monk at (100, 0), the player at the origin: 100 px apart, squarely
    // in the sweep's seen range.
    let enemy = sim.spawn_enemy(monk, Vec2::new(100.0, 0.0));
    // Run the real AI until the sweep fires (32-frame telegraph, then the
    // swing begins facing the player). No `resolve_melee`: the test is about
    // the committed facing.
    let mut swung = false;
    for _ in 0..40 {
        sim.step_enemies(FIXED_DT_SEC);
        swung = match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) => c.fighter.attack_is_active(),
            _ => unreachable!("the test key must name a combatant"),
        };
        if swung {
            break;
        }
    }
    assert!(swung, "the monk's sweep must go active within 40 frames");
    let facing_at_swing = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.facing,
        _ => unreachable!("the test key must name a combatant"),
    };
    assert!(
        (facing_at_swing - Vec2::NEG_X).length() < 1e-3,
        "the sweep starts aimed at the player"
    );
    // The player steps behind the monk while the sweep is still live: 60 px
    // away, but on the far side of the committed facing.
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(160.0, 0.0);
    }
    let hp0 = hp_at(&sim, sim.player_key);
    // A few more frames of the live sweep: the Hold branch must NOT re-face.
    for _ in 0..3 {
        sim.step_enemies(FIXED_DT_SEC);
    }
    let facing_now = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.facing,
        _ => unreachable!("the test key must name a combatant"),
    };
    assert!(
        (facing_now - facing_at_swing).length() < 1e-3,
        "the sweep's facing is committed for the whole sweep"
    );
    // And the player behind is not touched: the half-disc never rotated onto
    // them.
    sim.resolve_melee();
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "the committed half-disc stays off the player who stepped behind"
    );
    assert_invariants(&sim);
}

/// Spec §5.3/§9: the windmill sweep is parriable like any swing — a perfect
/// parry negates its damage and staggers the 僧兵 (彈劍破勢), emitting the
/// Parry event at the defender.
#[test]
fn perfect_parry_staggers_the_monk() {
    let mut sim = sim(163);
    let monk = monk_def(&sim.content);
    let enemy = sim.spawn_enemy(monk, Vec2::new(50.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    {
        let p = sim.player_mut().expect("player");
        assert!(p.fighter.begin_parry(), "the parry must start from idle");
    }
    {
        let c = sim.entities.get_mut(enemy).expect("monk");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.facing = Vec2::NEG_X; // toward the player
        let mut fd = enemy_melee_frame_data();
        fd.damage = 14;
        fd.active_frames = specials::WINDMILL_ACTIVE_FRAMES;
        c.fighter.begin_attack(fd);
    }
    sim.resolve_melee();
    assert_eq!(
        count_events(&sim, EventKind::Parry),
        1,
        "the sweep is parried"
    );
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "a perfect parry negates the damage"
    );
    match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => assert!(
            c.fighter.in_hitstun(),
            "the perfect parry staggers the 僧兵"
        ),
        _ => unreachable!("the test key must name a combatant"),
    }
    assert_invariants(&sim);
}

/// Spec §7 + the token invariant: hitstun during the wind-up cancels the
/// pending sweep — the telegraph never becomes a swing — and the brain frees
/// the monk's attack token once it sees the stun.
#[test]
fn hitstun_during_the_telegraph_cancels_the_windmill_and_frees_the_token() {
    let mut sim = sim(167);
    let monk = monk_def(&sim.content);
    let enemy = sim.spawn_enemy(monk, Vec2::new(170.0, 0.0));
    // Frame 1: the monk winds up on its token — the sweep sees its full
    // 170 px range, so it never closes in.
    sim.step_enemies(FIXED_DT_SEC);
    assert_eq!(
        sim.tokens.melee_held(),
        1,
        "the wind-up runs on a held token"
    );
    // The player's light swing lands on the wind-up: the katana light circle
    // covers 170 px (62.5 centre + 86 radius + 24 body = 172.5).
    let enemy_hp0 = hp_at(&sim, enemy);
    assert!(swing_once(&mut sim, false), "the player's swing must start");
    assert_eq!(
        enemy_hp0 - hp_at(&sim, enemy),
        sim.weapon_light.damage,
        "the wind-up eats the katana light"
    );
    // Hitstop freezes the monk a few frames; once the brain sees the
    // hitstun it drops the token and the wind-up dies with the stun.
    let hp0 = hp_at(&sim, sim.player_key);
    let mut freed = false;
    for _ in 0..10 {
        sim.step_enemies(FIXED_DT_SEC);
        if sim.tokens.melee_held() == 0 {
            freed = true;
            break;
        }
    }
    assert!(freed, "hitstun must free the monk's attack token");
    // The cancelled wind-up never becomes a sweep: nothing lands on the way
    // out of the stun (18 frames, minus the 3 frozen ones).
    for _ in 0..12 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        assert_eq!(
            hp_at(&sim, sim.player_key),
            hp0,
            "the cancelled telegraph must not hit"
        );
    }
    assert_invariants(&sim);
}

/// Spec §7 + the token invariant: hitstun during the sweep cancels the live
/// half-disc before it can resolve a hit, and the brain frees the token once
/// it sees the stun. The stun mirrors what `apply_melee_hit` applies
/// (damage + 18 frames + light hitstop).
#[test]
fn hitstun_during_the_sweep_cancels_the_hit_and_frees_the_token() {
    let mut sim = sim(173);
    let monk = monk_def(&sim.content);
    let enemy = sim.spawn_enemy(monk, Vec2::new(170.0, 0.0));
    // Drive the real AI: 32 frames of telegraph, then the sweep fires and
    // goes active on the same frame (startup 0).
    let mut active = false;
    for _ in 0..40 {
        sim.step_enemies(FIXED_DT_SEC);
        active = match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) => c.fighter.attack_is_active(),
            _ => unreachable!("the test key must name a combatant"),
        };
        if active {
            break;
        }
    }
    assert!(active, "the monk's sweep must go active within 40 frames");
    assert_eq!(
        sim.tokens.melee_held(),
        1,
        "the sweep runs on its held token"
    );

    // The player's hit lands mid-sweep: the live half-disc is cancelled
    // before `resolve_melee` can read it.
    {
        let c = sim.entities.get_mut(enemy).expect("monk");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.hurt(18);
        c.fighter.enter_hitstun(MELEE_HITSTUN_FRAMES);
        c.body.in_hitstun = true;
        c.hitstop.apply(HITSTOP_LIGHT_FRAMES);
    }
    let hp0 = hp_at(&sim, sim.player_key);
    sim.resolve_melee();
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "the cancelled sweep must not hit"
    );

    // The brain sees the hitstun and frees the token.
    let mut freed = false;
    for _ in 0..10 {
        sim.step_enemies(FIXED_DT_SEC);
        if sim.tokens.melee_held() == 0 {
            freed = true;
            break;
        }
    }
    assert!(freed, "hitstun must free the monk's attack token");
    // And the cancelled sweep never lands on the way out of the stun.
    for _ in 0..12 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        assert_eq!(
            hp_at(&sim, sim.player_key),
            hp0,
            "the cancelled sweep must not hit"
        );
    }
    assert_invariants(&sim);
}

/// Spec §7, item 4: the sweep (20 frames total — 0 startup + 10 active + 10
/// recovery) outlives the brain's RECOVER_FRAMES (12), so the attack token
/// may not be free before the sweep ends; it frees the frame the swing does.
#[test]
fn windmill_token_held_until_the_sweep_ends() {
    let mut sim = sim(179);
    let monk = monk_def(&sim.content);
    let enemy = sim.spawn_enemy(monk, Vec2::new(170.0, 0.0));
    // Drive the real AI until the sweep fires (32-frame telegraph). No
    // `resolve_melee` anywhere: the test is about the token, not the hit.
    let mut active = false;
    for _ in 0..40 {
        sim.step_enemies(FIXED_DT_SEC);
        active = match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) => c.fighter.attack_is_active(),
            _ => unreachable!("the test key must name a combatant"),
        };
        if active {
            break;
        }
    }
    assert!(active, "the monk's sweep must go active within 40 frames");
    assert_eq!(sim.tokens.melee_held(), 1);
    // RECOVER_FRAMES (12) elapse while the sweep is still running — the
    // swing needs 20 frames (0 + 10 + 10): the token may not be free.
    for _ in 0..(jh_ai::RECOVER_FRAMES + 2) {
        sim.step_enemies(FIXED_DT_SEC);
    }
    assert_eq!(
        sim.tokens.melee_held(),
        1,
        "the token may not be free before the sweep ends"
    );
    match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => assert!(
            matches!(c.fighter.action, Action::Attack { .. }),
            "the sweep must still be running at that point"
        ),
        _ => unreachable!("the test key must name a combatant"),
    }
    // Run the sweep out: it ends at its total frame count, and the token
    // frees that very frame.
    let mut freed = false;
    for _ in 0..20 {
        sim.step_enemies(FIXED_DT_SEC);
        if sim.tokens.melee_held() == 0 {
            freed = true;
            break;
        }
    }
    assert!(freed, "the token frees once the sweep ends");
    assert_invariants(&sim);
}

// ---------------------------------------------------------------------------
// 鴉天狗 dive kick — spec §7: the tengu commits its facing at the telegraph's
// end and flies at the player's position at 700 px/s (ours) for the distance
// plus the 60 px overshoot (capped at 40 frames), hitting with its own body
// circle (+10 px, ours) at most once per dive; the hover Z falls evenly to 0
// across the recorded travel; a perfect parry grounds it for 90 frames (ours)
// ---------------------------------------------------------------------------

/// Arm a 鴉天狗 for a manual dive (spec §7, `dive_kick`): facing the player
/// at the origin, the tengu's own 14 damage, the dive's active window for
/// `dist` px, and the Z fall recorded across it. The flight is advanced by
/// hand — no `step_enemies` — exactly like the windmill's manual hit tests,
/// so the hit test, parry and confirm rules are the ones under test.
fn arm_manual_dive(sim: &mut Sim, enemy: EntityKey, dist: f32) {
    let c = sim.entities.get_mut(enemy).expect("tengu");
    let Entity::Combatant(c) = c else {
        unreachable!("the test key must name a combatant")
    };
    c.facing = Vec2::NEG_X; // toward the player at the origin
    let mut fd = enemy_melee_frame_data();
    fd.damage = 14;
    fd.active_frames = specials::dive_active_frames(dist, FIXED_DT_SEC);
    c.dive_travel_px = dist;
    assert!(c.fighter.begin_attack(fd), "the dive must begin from idle");
}

/// Spec §7: the dive reaches a player standing at the tengu's full 200 px
/// data range — what the brain sees for `dive_kick`, so the tengu never
/// closes in — carrying the tengu's own 14 damage, and one dive hits exactly
/// once. The 45-frame cap is what makes this test fail without the special:
/// a generic tengu closes to melee range first, and its generic swing never
/// lands on a player standing 200 px out; with the special the dive bridges
/// the full range in one committed flight.
#[test]
fn dive_hits_a_player_at_200px_once_for_its_data_damage() {
    let mut sim = sim(211);
    let tengu = tengu_def(&sim.content);
    // Exactly 200 px out: the edge of the seen range — in range from frame 1.
    sim.spawn_enemy(tengu, Vec2::new(200.0, 0.0));
    let player = sim.player_key;
    let hp0 = hp_at(&sim, player);
    let mut hits = 0;
    let mut prev_hp = hp0;
    // 24 telegraph frames, then the flip frame's dive decision (the flight
    // begins frame 26): 13 travel frames of 11.67 px bring the body hitbox
    // (56 px of touch) onto the still player on frame 38. 45 covers the
    // whole first dive and stays far clear of a second (the token frees
    // ~frame 59, cooldown 24 + telegraph 24 put the next dive near 109).
    for frame in 1..=45 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        let hp = hp_at(&sim, player);
        if hp < prev_hp {
            hits += 1;
            assert_eq!(
                prev_hp - hp,
                14,
                "the dive carries the tengu's own data damage"
            );
            assert_eq!(
                frame, 38,
                "the dive lands 13 travel frames in (telegraph 24 + the flip frame + 13)"
            );
            prev_hp = hp;
        }
    }
    assert_eq!(hits, 1, "one dive hits the player at most once");
    assert_eq!(
        hp0 - hp_at(&sim, player),
        14,
        "exactly one hit of 14 damage across the whole dive"
    );
    assert_invariants(&sim);
}

/// Spec §7: the dive commits its facing at the telegraph's end — a player
/// who sidesteps 80 px after the wind-up is never touched: the flight runs
/// along the committed facing, 80 px off its line (the body-circle touch is
/// 56 px). The still-player control is
/// [`dive_hits_a_player_at_200px_once_for_its_data_damage`]: same spawn,
/// same telegraph, a player who stands still — hit.
#[test]
fn dive_misses_a_player_who_sidesteps_after_the_telegraph() {
    let mut sim = sim(223);
    let tengu = tengu_def(&sim.content);
    let enemy = sim.spawn_enemy(tengu, Vec2::new(200.0, 0.0));
    // Drive the real AI until the dive fires: 24 telegraph frames, then the
    // flight begins facing the player.
    let mut active = false;
    for _ in 0..30 {
        sim.step_enemies(FIXED_DT_SEC);
        active = match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) => c.fighter.attack_is_active(),
            _ => unreachable!("the test key must name a combatant"),
        };
        if active {
            break;
        }
    }
    assert!(active, "the tengu's dive must go active within 30 frames");
    // The committed facing: at the player's position when the telegraph
    // ended — the tengu at (200, 0), the player at the origin: -x.
    let facing = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.facing,
        _ => unreachable!("the test key must name a combatant"),
    };
    assert!(
        (facing - Vec2::NEG_X).length() < 1e-3,
        "the dive starts aimed at the player"
    );
    // The sidestep: 80 px off the flight line, after the telegraph.
    let player = sim.player_key;
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(0.0, 80.0);
    }
    let hp0 = hp_at(&sim, player);
    // The rest of the flight and the landing: the committed line stays 80 px
    // off the player.
    for _ in 0..25 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        assert_eq!(
            hp_at(&sim, player),
            hp0,
            "the committed dive line stays off the sidestepped player"
        );
    }
    assert_invariants(&sim);
}

/// Spec §5.1/§7: dodge i-frames (12) outlast the dive's contact frames —
/// the body hitbox stays live through every one of them, and the dodging
/// player is never touched. The control in the same test proves the flight
/// is live: without the dodge, the identical setup lands for the tengu's 14.
#[test]
fn dive_misses_a_player_dodging_through_the_contact_frames() {
    // The dodging run: the tengu 70 px out, the player begins a dodge the
    // frame before the flight — the 12 i-frames cover every contact frame.
    let mut dodging = sim(241);
    let tengu = tengu_def(&dodging.content);
    let enemy = dodging.spawn_enemy(tengu, Vec2::new(70.0, 0.0));
    let hp0 = hp_at(&dodging, dodging.player_key);
    {
        let p = dodging.player_mut().expect("player");
        assert!(p.fighter.begin_dodge(), "the dodge must start from idle");
    }
    arm_manual_dive(&mut dodging, enemy, 70.0);
    let frames = specials::dive_active_frames(70.0, FIXED_DT_SEC);
    // Fly the tengu through the player, resolving every frame of the active
    // window: the hitbox is live throughout, the player invulnerable
    // throughout — not one touch lands.
    for i in 0..frames {
        {
            let c = dodging.entities.get_mut(enemy).expect("tengu");
            let Entity::Combatant(c) = c else {
                unreachable!("the test key must name a combatant")
            };
            c.body.pos_xy += c.facing * specials::DIVE_SPEED_PX_S * FIXED_DT_SEC;
        }
        let c = dodging.entities.get(enemy).expect("tengu");
        let Entity::Combatant(c) = c else {
            unreachable!("the test key must name a combatant")
        };
        assert!(
            c.fighter.attack_is_active(),
            "the dive's hitbox stays live through its whole window (frame {i})"
        );
        dodging.resolve_melee();
        assert_eq!(
            hp_at(&dodging, dodging.player_key),
            hp0,
            "the i-frames cover the whole contact window (frame {i})"
        );
        {
            let c = dodging.entities.get_mut(enemy).expect("tengu");
            let Entity::Combatant(c) = c else {
                unreachable!("the test key must name a combatant")
            };
            c.fighter.tick();
        }
        {
            let p = dodging.player_mut().expect("player");
            p.fighter.tick();
        }
    }
    assert_invariants(&dodging);

    // Control: the identical flight without the dodge — the first contact
    // frame lands for the tengu's 14, and the confirmed dive never strikes
    // again.
    let mut control = sim(241);
    let enemy = control.spawn_enemy(tengu, Vec2::new(70.0, 0.0));
    let hp0 = hp_at(&control, control.player_key);
    arm_manual_dive(&mut control, enemy, 70.0);
    let mut hits = 0;
    let mut prev_hp = hp0;
    for _ in 0..frames {
        {
            let c = control.entities.get_mut(enemy).expect("tengu");
            let Entity::Combatant(c) = c else {
                unreachable!("the test key must name a combatant")
            };
            c.body.pos_xy += c.facing * specials::DIVE_SPEED_PX_S * FIXED_DT_SEC;
        }
        control.resolve_melee();
        let hp = hp_at(&control, control.player_key);
        if hp < prev_hp {
            hits += 1;
            assert_eq!(
                prev_hp - hp,
                14,
                "the dive carries the tengu's own data damage"
            );
            prev_hp = hp;
        }
    }
    assert_eq!(
        hits, 1,
        "the identical flight lands exactly once without the dodge"
    );
    assert_invariants(&control);
}

/// Spec §7/§9: the dive is the flight itself — it reaches the player at any
/// height: an airborne player above the 95 px ground-slash gate (spec §9)
/// is still touched, because the Z gate is skipped for the dive. Without
/// the skip the gate would block this hit and the test would see 0.
#[test]
fn dive_reaches_a_player_airborne_above_the_z_gate() {
    let mut sim = sim(251);
    let tengu = tengu_def(&sim.content);
    // 50 px out: inside the 56 px body-circle touch from the first frame —
    // no flight advance needed, the gate question is the only variable.
    let enemy = sim.spawn_enemy(tengu, Vec2::new(50.0, 0.0));
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_z = 120.0; // above the 95 px ground-slash gate
    }
    let hp0 = hp_at(&sim, sim.player_key);
    arm_manual_dive(&mut sim, enemy, 50.0);
    sim.resolve_melee();
    assert_eq!(
        hp0 - hp_at(&sim, sim.player_key),
        14,
        "the dive reaches an airborne player (the Z gate is skipped for it)"
    );
    // One dive, one hit: the confirmed flight never strikes again.
    sim.resolve_melee();
    assert_eq!(
        hp0 - hp_at(&sim, sim.player_key),
        14,
        "the confirmed dive never strikes again"
    );
    assert_invariants(&sim);
}

/// Spec §5.3/§7: the dive is parriable like any swing — a perfect parry
/// negates its damage and grounds the 鴉天狗: Z 0 and 90 frames of hitstun
/// (ours) instead of the usual stagger, so the floater lies where it landed.
#[test]
fn perfect_parry_grounds_the_diving_tengu() {
    let mut sim = sim(227);
    let tengu = tengu_def(&sim.content);
    // 40 px out: inside the 56 px body-circle touch from the first active
    // frame — the parry meets the dive on its very first contact frame.
    let enemy = sim.spawn_enemy(tengu, Vec2::new(40.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    {
        let p = sim.player_mut().expect("player");
        assert!(p.fighter.begin_parry(), "the parry must start from idle");
    }
    arm_manual_dive(&mut sim, enemy, 40.0);
    sim.resolve_melee();
    assert_eq!(
        count_events(&sim, EventKind::Parry),
        1,
        "the dive is parried"
    );
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "a perfect parry negates the damage"
    );
    match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => {
            assert!(c.fighter.in_hitstun(), "the parried dive grounds the tengu");
            assert_eq!(c.body.pos_z, 0.0, "the grounded dive lies at Z 0");
            assert!(
                matches!(c.fighter.action, Action::Hitstun { remaining: 90 }),
                "the grounding hitstun lasts 90 frames (ours), got {:?}",
                c.fighter.action
            );
        }
        _ => unreachable!("the test key must name a combatant"),
    }
    // The 90 frames are real: 89 ticks still leave one frame of stun; the
    // 90th frees the grounded tengu.
    for _ in 0..89 {
        let c = sim.entities.get_mut(enemy).expect("tengu");
        let Entity::Combatant(c) = c else {
            unreachable!("the test key must name a combatant")
        };
        c.fighter.tick();
    }
    match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => assert!(
            matches!(c.fighter.action, Action::Hitstun { remaining: 1 }),
            "89 frames in, the grounding stun still holds"
        ),
        _ => unreachable!("the test key must name a combatant"),
    }
    {
        let c = sim.entities.get_mut(enemy).expect("tengu");
        let Entity::Combatant(c) = c else {
            unreachable!("the test key must name a combatant")
        };
        c.fighter.tick();
    }
    match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => assert!(
            !c.fighter.in_hitstun(),
            "the 90th frame frees the grounded tengu"
        ),
        _ => unreachable!("the test key must name a combatant"),
    }
    assert_invariants(&sim);
}

/// Spec §7 + the token invariant: hitstun during the dive cancels the live
/// flight before it can resolve a hit, and the brain frees the tengu's
/// attack token once it sees the stun. The stun mirrors what `apply_melee_hit`
/// applies: damage, 18 frames of hitstun, light hitstop.
#[test]
fn hitstun_during_the_dive_cancels_the_flight_and_frees_the_token() {
    let mut sim = sim(229);
    let tengu = tengu_def(&sim.content);
    let enemy = sim.spawn_enemy(tengu, Vec2::new(200.0, 0.0));
    // Drive the real AI: 24 frames of telegraph, then the dive fires and
    // goes active on the same frame (startup 0).
    let mut active = false;
    for _ in 0..30 {
        sim.step_enemies(FIXED_DT_SEC);
        active = match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) => c.fighter.attack_is_active(),
            _ => unreachable!("the test key must name a combatant"),
        };
        if active {
            break;
        }
    }
    assert!(active, "the tengu's dive must go active within 30 frames");
    assert_eq!(
        sim.tokens.melee_held(),
        1,
        "the dive runs on its held token"
    );
    // The player's hit lands mid-flight: the live dive is cancelled before
    // `resolve_melee` can read it.
    {
        let c = sim.entities.get_mut(enemy).expect("tengu");
        let Entity::Combatant(c) = c else {
            unreachable!("the test key must name a combatant")
        };
        c.hurt(18);
        c.fighter.enter_hitstun(MELEE_HITSTUN_FRAMES);
        c.body.in_hitstun = true;
        c.hitstop.apply(HITSTOP_LIGHT_FRAMES);
    }
    let hp0 = hp_at(&sim, sim.player_key);
    sim.resolve_melee();
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "the cancelled dive must not hit"
    );
    // The brain sees the hitstun and frees the token.
    let mut freed = false;
    for _ in 0..10 {
        sim.step_enemies(FIXED_DT_SEC);
        if sim.tokens.melee_held() == 0 {
            freed = true;
            break;
        }
    }
    assert!(freed, "hitstun must free the tengu's attack token");
    // And the cancelled dive never lands on the way out of the stun.
    for _ in 0..12 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        assert_eq!(
            hp_at(&sim, sim.player_key),
            hp0,
            "the cancelled dive must not hit"
        );
    }
    assert_invariants(&sim);
}

/// Spec §7: the dive leaves the hover deliberately — the Z falls evenly from
/// 110 px to 0 across the recorded travel — and the hover climb restores the
/// rest height once the dive's attack action ends. A 100-frame window covers
/// the whole first dive (lands ~frame 43, action ends ~frame 59, climb
/// completes ~frame 88) and stays clear of a second dive (~frame 109).
#[test]
fn after_the_dive_the_tengu_is_back_at_its_110px_hover() {
    let mut sim = sim(233);
    let tengu = tengu_def(&sim.content);
    let enemy = sim.spawn_enemy(tengu, Vec2::new(200.0, 0.0));
    // Drive the real AI for the whole first dive cycle. No `resolve_melee`:
    // the test is about the height, not the hit.
    let mut dived = false;
    let mut min_z = f32::INFINITY;
    for _ in 0..100 {
        sim.step_enemies(FIXED_DT_SEC);
        match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) => {
                dived |= c.fighter.attack_is_active();
                min_z = min_z.min(c.body.pos_z);
            }
            _ => unreachable!("the test key must name a combatant"),
        }
    }
    assert!(dived, "the tengu must dive within 100 frames");
    assert!(
        min_z <= 0.5,
        "the dive must ground the tengu (min z {min_z})"
    );
    let z = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => c.body.pos_z,
        _ => unreachable!("the test key must name a combatant"),
    };
    assert!(
        (z - 110.0).abs() < 0.01,
        "the hover climb restores the 110 px rest height after the dive, got {z}"
    );
    assert_invariants(&sim);
}

// ---------------------------------------------------------------------------
// 鴉天狗 feather blades — spec §7: the dive's start throws a pair of feather
// blades, 20° either side of the dive direction (ours), 6 damage each (ours),
// parried and sent back exactly like the ball
// ---------------------------------------------------------------------------

/// The first 鴉天狗 feather blade in flight (`dive_kick`, spec §7): its
/// position and velocity, or `None` while no feather is in the air.
fn feather_in_air(sim: &Sim) -> Option<(Vec2, Vec2)> {
    sim.entities.iter().find_map(|(_, ent)| match ent {
        Entity::Projectile(p) if p.kind == ProjectileKind::Feather => Some((p.pos_xy, p.vel_xy)),
        _ => None,
    })
}

/// Spec §7: the dive's start throws exactly two feather blades — one 20°
/// left and one 20° right of the dive direction (ours). The tengu at
/// (200, 0), the player at the origin: the dive flies along -X, so the pair
/// sits at ±20° around the -X line, one on each side of it.
#[test]
fn the_tengus_dive_throws_two_feathers_twenty_degrees_apart() {
    let mut sim = sim(257);
    let tengu = tengu_def(&sim.content);
    // Exactly 200 px out: in range from frame 1; the dive starts ~frame 26.
    sim.spawn_enemy(tengu, Vec2::new(200.0, 0.0));
    let half = specials::FEATHER_FAN_HALF_DEGREES.to_radians();
    for _ in 1..=60 {
        sim.step_enemies(FIXED_DT_SEC);
        let dirs: Vec<Vec2> = sim
            .entities
            .iter()
            .filter_map(|(_, ent)| match ent {
                Entity::Projectile(p) if p.kind == ProjectileKind::Feather => {
                    Some(p.vel_xy.normalize())
                }
                _ => None,
            })
            .collect();
        if dirs.is_empty() {
            sim.step_projectiles(FIXED_DT_SEC);
            continue;
        }
        // The first frame with feathers in the air: the dive just started.
        assert_eq!(dirs.len(), 2, "the dive throws exactly two feathers");
        // The dive direction is -X (the tengu at (200, 0), the player at the
        // origin): each feather sits 20° off it, one above and one below.
        for d in &dirs {
            assert!(
                (d.x + half.cos()).abs() < 0.01 && (d.y.abs() - half.sin()).abs() < 0.01,
                "each feather sits 20° off the dive direction, got ({}, {})",
                d.x,
                d.y
            );
        }
        assert!(
            dirs[0].y * dirs[1].y < 0.0,
            "the pair straddles the dive line: one left, one right"
        );
        assert_invariants(&sim);
        return;
    }
    panic!("the tengu must throw feathers when its dive starts");
}

/// Spec §7: a feather blade lands for 6 damage (ours) — its own number, not
/// the tengu's 14. The fan leaves a player standing at the origin ~73 px off
/// both blades at the throw's distance, so the player steps onto the first
/// blade's flight line the frame the pair appears. No `resolve_melee` runs:
/// the dive's body hitbox is not the subject, the blade's flight is.
#[test]
fn a_feather_blade_lands_for_six_damage() {
    let mut sim = sim(263);
    let tengu = tengu_def(&sim.content);
    sim.spawn_enemy(tengu, Vec2::new(200.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    let mut on_the_line = false;
    for _ in 1..=120 {
        sim.step_enemies(FIXED_DT_SEC);
        if !on_the_line {
            if let Some((pos, vel)) = feather_in_air(&sim) {
                // Step onto the blade's line 160 px along its flight: the
                // swept ray meets the player head-on.
                let p = sim.player_mut().expect("player");
                p.body.pos_xy = pos + vel.normalize() * 160.0;
                on_the_line = true;
            }
        }
        sim.step_projectiles(FIXED_DT_SEC);
        let hp = hp_at(&sim, sim.player_key);
        if hp < hp0 {
            assert_eq!(hp0 - hp, 6, "the feather blade lands for 6 damage (ours)");
            assert_invariants(&sim);
            return;
        }
    }
    panic!("a feather blade must reach the player stepped onto its line");
}

/// Spec §7: the feather blades are parried and sent back exactly like the
/// ball — a perfect parry reverses one back toward the tengu and still
/// grants the parry gauge. The player steps onto the blade's flight line
/// (the fan leaves a player at the origin off both blades); the player's
/// fighter is not ticked, so the parry stays perfect on arrival — the same
/// seam `perfect_parry_reflects_the_ninjas_knife` uses.
#[test]
fn perfect_parry_reflects_a_feather_blade() {
    let mut sim = sim(269);
    let tengu = tengu_def(&sim.content);
    sim.spawn_enemy(tengu, Vec2::new(200.0, 0.0));
    {
        let p = sim.player_mut().expect("player");
        assert!(p.fighter.begin_parry(), "the parry must start from idle");
    }
    let mut reflected = None;
    let mut on_the_line = false;
    for _ in 1..=120 {
        sim.step_enemies(FIXED_DT_SEC);
        if !on_the_line {
            if let Some((pos, vel)) = feather_in_air(&sim) {
                let p = sim.player_mut().expect("player");
                p.body.pos_xy = pos + vel.normalize() * 160.0;
                on_the_line = true;
            }
        }
        sim.step_projectiles(FIXED_DT_SEC);
        for (_, ent) in sim.entities.iter() {
            if let Entity::Projectile(pr) = ent {
                if pr.side == Side::Player {
                    reflected = Some(pr.vel_xy);
                }
            }
        }
        if reflected.is_some() {
            break;
        }
    }
    let vel = reflected.expect("the feather blade must be reflected back at the tengu");
    assert!(
        vel.x > 0.0,
        "the reflected feather flies back toward the tengu (it was thrown in -X)"
    );
    assert!(
        sim.special_gauge >= PARRY_SPECIAL_GAIN,
        "reflecting a feather blade still grants the perfect-parry gauge"
    );
    assert_invariants(&sim);
}

// ---------------------------------------------------------------------------
// 輪入道 rolling charge — spec §7: the wheel telegraphs by sliding along Y
// only (landing on the player's line at the last telegraph frame), then
// commits one long attack: it rolls along X at roll speed (ours), facing the
// player, turning at the arena's side walls exactly twice (`wall_bounce_x2`),
// and runs out 60 frames (ours) after the second bounce. The body circle
// widened by 10 px (ours) is the hitbox, tested every active frame, landing at
// most once per leg — a bounce clears the confirm so the new leg may strike
// again. Hitstun ends the charge and resets the counters with it.
// ---------------------------------------------------------------------------

/// The 輪入道's rolling-charge state under `key`: bounce count, tail counter,
/// and whether the charge's hitbox is live.
fn rolling_state(sim: &Sim, key: EntityKey) -> (u8, u16, bool) {
    match sim.entities.get(key) {
        Some(Entity::Combatant(c)) => (
            c.roll_bounces,
            c.roll_tail_frames,
            c.fighter.attack_is_active(),
        ),
        _ => unreachable!("the test key must name a combatant"),
    }
}

/// Arm a 輪入道 for a manual rolling charge (spec §7,
/// `rolling_charge_wall_bounce_x2`): facing the player at the origin, the
/// wanyudo's own 14 damage, and the charge's full active window (two arena-
/// width legs plus the tail). The roll is advanced by hand — no `step_enemies`
/// — exactly like the dive's manual hit tests, so the hit test, i-frame and
/// confirm rules are the ones under test.
fn arm_manual_rolling(sim: &mut Sim, enemy: EntityKey) {
    let c = sim.entities.get_mut(enemy).expect("wanyudo");
    let Entity::Combatant(c) = c else {
        unreachable!("the test key must name a combatant")
    };
    c.facing = Vec2::NEG_X; // toward the player at the origin
    let mut fd = enemy_melee_frame_data();
    fd.damage = 14;
    fd.active_frames =
        specials::rolling_charge_active_frames(sim.arena.max_x - sim.arena.min_x, FIXED_DT_SEC);
    assert!(
        c.fighter.begin_attack(fd),
        "the charge must begin from idle"
    );
}

/// Spec §7: the wheel bridges its full 300 px data range in one committed
/// roll — a player 300 px out and 100 px off in Y is run down for the
/// wanyudo's own 14 damage, exactly once. This is what makes the special
/// observable: without `rolling_charge_wall_bounce_x2` the unit sees only
/// melee reach (~108 px), walks into range far too late, and its generic
/// 4-frame swing never lands inside this window.
#[test]
fn the_rolling_charge_runs_down_a_player_300px_out_for_its_data_damage() {
    let mut sim = sim(263);
    sim.spawn_enemy(wanyudo_def(&sim.content), Vec2::new(300.0, 100.0));
    let player = sim.player_key;
    let hp0 = hp_at(&sim, player);
    let mut hits = 0;
    let mut prev_hp = hp0;
    // The approach closes the 316→300 px gap in 4 frames, the 24-frame
    // telegraph slides along Y onto the player's line, the flip frame commits
    // the roll (frame 30), and 10.33 px per frame brings the 56 px body touch
    // onto the still player on frame 51. 60 covers the first contact and
    // stays far clear of a second leg.
    for frame in 1..=60 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        let hp = hp_at(&sim, player);
        if hp < prev_hp {
            hits += 1;
            assert_eq!(
                prev_hp - hp,
                14,
                "the roll carries the wanyudo's own data damage"
            );
            assert_eq!(
                frame, 51,
                "the roll lands on frame 51: approach 4 + telegraph 24 + the flip frame + 22 roll frames"
            );
            prev_hp = hp;
        }
    }
    assert_eq!(hits, 1, "the first leg lands exactly once");
    assert_eq!(
        hp0 - hp_at(&sim, player),
        14,
        "exactly one hit of 14 damage across the window"
    );
    assert_invariants(&sim);
}

/// Spec §7: the charge turns at the walls exactly twice and each leg may
/// strike at most once — a bounce clears the hit confirm so the new leg can
/// land, but a single leg never lands twice. Two well-separated hits (28
/// damage total) across a 420-frame window are the proof: a per-leg repeat
/// would show a third hit or two hits close together, and the generic
/// once-per-swing confirm would show only one.
#[test]
fn the_rolling_charge_lands_at_most_one_hit_per_leg() {
    let mut sim = sim(269);
    sim.spawn_enemy(wanyudo_def(&sim.content), Vec2::new(300.0, 100.0));
    let player = sim.player_key;
    let hp0 = hp_at(&sim, player);
    let mut hits = 0;
    let mut first_hit = 0;
    let mut second_hit = 0;
    let mut prev_hp = hp0;
    // 420 covers both legs and the tail (the charge ends ~frame 395) and
    // stays clear of a re-charge (cooldown 24 + telegraph 24 land the next
    // charge well past the window).
    for frame in 1..=420 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        let hp = hp_at(&sim, player);
        if hp < prev_hp {
            assert_eq!(
                prev_hp - hp,
                14,
                "the roll carries the wanyudo's own data damage"
            );
            hits += 1;
            if hits == 1 {
                first_hit = frame;
            }
            if hits == 2 {
                second_hit = frame;
            }
            prev_hp = hp;
        }
    }
    assert_eq!(
        hits, 2,
        "the two legs land exactly once each — never twice on one leg"
    );
    assert!(
        second_hit - first_hit > 100,
        "the two hits are on separate legs (frames {first_hit}, {second_hit})"
    );
    assert_eq!(
        hp0 - hp_at(&sim, player),
        28,
        "exactly two hits of 14 damage across the charge"
    );
    assert_invariants(&sim);
}

/// Spec §7: the wheel turns at the arena's side walls exactly twice
/// (`wall_bounce_x2`) and the charge runs out 60 frames after the second
/// bounce — still live at +59, over at +60. A third wall reach never happens
/// in a standard arena (the tail always expires first), so the bounce count
/// caps at two and stays on record after the charge ends.
#[test]
fn the_rolling_charge_bounces_exactly_twice_then_stops() {
    let mut sim = sim(271);
    let enemy = sim.spawn_enemy(wanyudo_def(&sim.content), Vec2::new(300.0, 100.0));
    // Drive the real AI (no `resolve_melee`: this is about the bounce count
    // and the tail, not the hits). Track the bounce count; the wheel must
    // reach the far wall exactly twice, then run out 60 frames after the
    // second bounce.
    let mut max_bounces = 0;
    let mut bounce2_frame = 0;
    let mut attack_at_59 = None;
    let mut attack_at_60 = None;
    for frame in 1..=420 {
        sim.step_enemies(FIXED_DT_SEC);
        let (bounces, _tail, active) = rolling_state(&sim, enemy);
        max_bounces = max_bounces.max(bounces);
        if bounces == 2 && bounce2_frame == 0 {
            bounce2_frame = frame;
        }
        if bounce2_frame > 0 {
            let off = frame - bounce2_frame;
            if off == 59 {
                attack_at_59 = Some(active);
            }
            if off == 60 {
                attack_at_60 = Some(active);
                break;
            }
        }
    }
    assert_eq!(max_bounces, 2, "the wheel turns at the walls exactly twice");
    assert!(
        bounce2_frame > 0,
        "the wheel must reach the far wall twice within the window"
    );
    assert_eq!(
        attack_at_59,
        Some(true),
        "the charge is still live 59 frames after the second bounce"
    );
    assert_eq!(
        attack_at_60,
        Some(false),
        "the charge ends exactly 60 frames after the second bounce"
    );
    // The counters persist after the charge ends (they reset at the next
    // `begin_attack` or hitstun), so both bounces stay on record.
    assert_eq!(
        rolling_state(&sim, enemy).0,
        2,
        "both bounces stay on record after the charge ends"
    );
    assert_invariants(&sim);
}

/// Spec §7: the rolling charge stays inside the arena — the wheel turns at the
/// side walls (never past them) and rolls along X only (Y never drifts). Every
/// frame of a full charge and its aftermath is checked against the arena
/// bounds.
#[test]
fn the_rolling_charge_never_leaves_the_arena() {
    let mut sim = sim(277);
    let enemy = sim.spawn_enemy(wanyudo_def(&sim.content), Vec2::new(300.0, 100.0));
    // Drive the real AI (no `resolve_melee`: the bounds hold regardless of
    // hits). 420 covers the whole charge and the recovery after it.
    for frame in 1..=420 {
        sim.step_enemies(FIXED_DT_SEC);
        let pos = match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) => c.body.pos_xy,
            _ => unreachable!("the test key must name a combatant"),
        };
        assert!(
            pos.x >= sim.arena.min_x - 1e-3 && pos.x <= sim.arena.max_x + 1e-3,
            "the wheel's center stays inside the arena's X bounds on frame {frame}"
        );
        assert!(
            pos.y >= sim.arena.min_y - 1e-3 && pos.y <= sim.arena.max_y + 1e-3,
            "the wheel's center stays inside the arena's Y bounds on frame {frame}"
        );
    }
    assert_invariants(&sim);
}

/// Spec §7: the charge commits its roll line at the telegraph's end — a
/// player who sidesteps 80 px off that line after the wind-up is never
/// touched: the wheel rolls along the committed line, 80 px off the player
/// (the body-circle touch is 56 px). The charge is driven to its end and the
/// loop stops there, because a re-charge would re-slide its telegraph onto
/// the sidestepped player's new Y.
#[test]
fn the_rolling_charge_misses_a_player_80px_off_its_line() {
    let mut sim = sim(281);
    let enemy = sim.spawn_enemy(wanyudo_def(&sim.content), Vec2::new(300.0, 100.0));
    // Drive the real AI until the charge goes active (the telegraph has
    // already slid the wheel onto the player's original Y).
    let mut active = false;
    for _ in 0..40 {
        sim.step_enemies(FIXED_DT_SEC);
        active = rolling_state(&sim, enemy).2;
        if active {
            break;
        }
    }
    assert!(active, "the rolling charge must go active within 40 frames");
    // The sidestep: 80 px off the roll line, after the telegraph.
    let player = sim.player_key;
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(0.0, 80.0);
    }
    let hp0 = hp_at(&sim, player);
    // The rest of the charge: the committed roll line stays 80 px off the
    // player. Stop as soon as the charge ends — a re-charge would re-slide
    // onto the sidestepped Y and could land.
    let mut frames_run = 0;
    while frames_run < 400 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        frames_run += 1;
        assert_eq!(
            hp_at(&sim, player),
            hp0,
            "the committed roll line stays off the sidestepped player (frame {frames_run})"
        );
        if !rolling_state(&sim, enemy).2 {
            break;
        }
    }
    assert!(
        frames_run > 300,
        "the charge must run to its end, not stop early (ran {frames_run} frames)"
    );
    assert_invariants(&sim);
}

/// Spec §5.1/§7: dodge i-frames (12) outlast the rolling charge's contact
/// frames — the body hitbox stays live through every one of them, and the
/// dodging player is never touched. The control in the same test proves the
/// roll is live: without the dodge, the identical setup lands for the
/// wanyudo's 14.
#[test]
fn the_rolling_charge_is_dodged_for_its_whole_pass_by_the_i_frames() {
    // The dodging run: the wheel 64 px out, the player begins a dodge the
    // frame before the roll — the 12 i-frames cover every contact frame.
    let mut dodging = sim(283);
    let enemy = dodging.spawn_enemy(wanyudo_def(&dodging.content), Vec2::new(64.0, 0.0));
    let hp0 = hp_at(&dodging, dodging.player_key);
    {
        let p = dodging.player_mut().expect("player");
        assert!(p.fighter.begin_dodge(), "the dodge must start from idle");
    }
    arm_manual_rolling(&mut dodging, enemy);
    // Roll the wheel through and past the player over 13 frames (the 56 px
    // touch spans 11 contact frames at 10.33 px per frame; 13 leaves margin):
    // the hitbox is live throughout, the player invulnerable throughout — not
    // one touch lands. Advancing by hand keeps the wheel inside the arena;
    // stepping the sim would carry it far past the far wall.
    for i in 0..13 {
        {
            let c = dodging.entities.get_mut(enemy).expect("wanyudo");
            let Entity::Combatant(c) = c else {
                unreachable!("the test key must name a combatant")
            };
            c.body.pos_xy += c.facing * specials::ROLLING_CHARGE_SPEED_PX_S * FIXED_DT_SEC;
        }
        let c = dodging.entities.get(enemy).expect("wanyudo");
        let Entity::Combatant(c) = c else {
            unreachable!("the test key must name a combatant")
        };
        assert!(
            c.fighter.attack_is_active(),
            "the charge's hitbox stays live through its whole window (frame {i})"
        );
        dodging.resolve_melee();
        assert_eq!(
            hp_at(&dodging, dodging.player_key),
            hp0,
            "the i-frames cover the whole contact window (frame {i})"
        );
        {
            let c = dodging.entities.get_mut(enemy).expect("wanyudo");
            let Entity::Combatant(c) = c else {
                unreachable!("the test key must name a combatant")
            };
            c.fighter.tick();
        }
        {
            let p = dodging.player_mut().expect("player");
            p.fighter.tick();
        }
    }
    assert_invariants(&dodging);

    // Control: the identical roll without the dodge — the first contact frame
    // lands for the wanyudo's 14, and the confirmed charge never strikes
    // again on this leg.
    let mut control = sim(283);
    let enemy = control.spawn_enemy(wanyudo_def(&control.content), Vec2::new(64.0, 0.0));
    let hp0 = hp_at(&control, control.player_key);
    arm_manual_rolling(&mut control, enemy);
    let mut hits = 0;
    let mut prev_hp = hp0;
    for _ in 0..13 {
        {
            let c = control.entities.get_mut(enemy).expect("wanyudo");
            let Entity::Combatant(c) = c else {
                unreachable!("the test key must name a combatant")
            };
            c.body.pos_xy += c.facing * specials::ROLLING_CHARGE_SPEED_PX_S * FIXED_DT_SEC;
        }
        control.resolve_melee();
        let hp = hp_at(&control, control.player_key);
        if hp < prev_hp {
            hits += 1;
            assert_eq!(
                prev_hp - hp,
                14,
                "the roll carries the wanyudo's own data damage"
            );
            prev_hp = hp;
        }
    }
    assert_eq!(
        hits, 1,
        "the identical roll lands exactly once without the dodge"
    );
    assert_invariants(&control);
}

/// Spec §7 + the token invariant: hitstun during the rolling charge cancels
/// the live roll before it can resolve a hit, and the brain frees the
/// wanyudo's attack token once it sees the stun. The stagger is applied after
/// the wheel's first wall bounce, so the reset is proven from a real, non-zero
/// bounce count. The stun mirrors what `apply_melee_hit` applies: damage, 18
/// frames of hitstun, light hitstop.
#[test]
fn hitstun_during_the_rolling_charge_stops_it_and_frees_the_token() {
    let mut sim = sim(293);
    let enemy = sim.spawn_enemy(wanyudo_def(&sim.content), Vec2::new(300.0, 100.0));
    let player = sim.player_key;
    // Drive the real AI until the wheel has turned at the far wall once
    // (bounce 1) and is mid-leg. Leg 1 has already landed once by then, so
    // the damage baseline is captured after that hit.
    let mut reached_bounce = false;
    for _ in 0..200 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        let (bounces, _tail, active) = rolling_state(&sim, enemy);
        if bounces >= 1 && active {
            reached_bounce = true;
            break;
        }
    }
    assert!(
        reached_bounce,
        "the charge must reach its first bounce within 200 frames"
    );
    let hp_mid = hp_at(&sim, player);
    {
        let c = sim.entities.get_mut(enemy).expect("wanyudo");
        let Entity::Combatant(c) = c else {
            unreachable!("the test key must name a combatant")
        };
        c.hurt(18);
        c.fighter.enter_hitstun(MELEE_HITSTUN_FRAMES);
        c.body.in_hitstun = true;
        c.hitstop.apply(HITSTOP_LIGHT_FRAMES);
    }
    sim.resolve_melee();
    assert_eq!(
        hp_at(&sim, player),
        hp_mid,
        "the cancelled charge must not hit"
    );
    // The brain sees the hitstun and frees the token.
    let mut freed = false;
    for _ in 0..10 {
        sim.step_enemies(FIXED_DT_SEC);
        if sim.tokens.melee_held() == 0 {
            freed = true;
            break;
        }
    }
    assert!(freed, "hitstun must free the wanyudo's attack token");
    // The stagger reset the bounce count and the tail with it, and the
    // cancelled charge is no longer live.
    let (bounces, tail, active) = rolling_state(&sim, enemy);
    assert_eq!(bounces, 0, "hitstun resets the bounce count");
    assert_eq!(tail, 0, "hitstun resets the tail");
    assert!(!active, "the cancelled charge is no longer live");
    // And the cancelled charge never lands on the way out of the stun.
    for _ in 0..12 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.resolve_melee();
        assert_eq!(
            hp_at(&sim, player),
            hp_mid,
            "the cancelled charge must not hit"
        );
    }
    assert_invariants(&sim);
}

// ---------------------------------------------------------------------------
// 輪入道 parry derailment — spec §5.3/§7 + ours: a successful parry of the
// rolling charge derails the wheel — it tumbles away from the player along
// the line player → wheel at 500 px/s (ours) for 60 frames (ours), in
// hitstun the whole time, and its body strikes every other enemy it touches
// with 30 damage (ours) + the melee hitstun, each at most once per tumble.
// The parry negates the charge's damage: the player takes nothing, and the
// wheel itself takes nothing extra.
// ---------------------------------------------------------------------------

/// Spec §5.3/§7: a perfect parry derails the 輪入道 — 60 frames (ours) of
/// hitstun for the whole tumble, the wheel tumbling away from the player at
/// tumble speed (ours), and the brain freeing the held attack token like any
/// stagger. The charge's damage is negated: the player takes nothing.
#[test]
fn a_perfect_parry_derails_the_rolling_wheel() {
    let mut sim = sim(311);
    let enemy = sim.spawn_enemy(wanyudo_def(&sim.content), Vec2::new(280.0, 0.0));
    let player = sim.player_key;
    let hp0 = hp_at(&sim, player);
    let wheel_hp0 = hp_at(&sim, enemy);
    // Drive the real AI: the wheel spawns inside its 300 px range, the
    // 24-frame telegraph slides along Y (already on the player's line), and
    // the flip frame commits the roll toward the player. The parry starts
    // the moment the charge is live — the roll needs ~22 frames to reach
    // the player and the player never ticks here, so it is still perfect on
    // the contact frame.
    let mut parry_started = false;
    let mut parried = false;
    for _ in 0..80 {
        sim.step_enemies(FIXED_DT_SEC);
        if !parry_started && rolling_state(&sim, enemy).2 {
            let p = sim.player_mut().expect("player");
            assert!(p.fighter.begin_parry(), "the parry must start from idle");
            parry_started = true;
        }
        sim.resolve_melee();
        match sim.entities.get(enemy) {
            Some(Entity::Combatant(c)) if c.tumble_frames > 0 => {
                parried = true;
                break;
            }
            Some(Entity::Combatant(_)) => {}
            _ => unreachable!("the test key must name a combatant"),
        }
    }
    assert!(parried, "the charge must be parried within 80 frames");
    assert_eq!(
        count_events(&sim, EventKind::Parry),
        1,
        "the charge is parried"
    );
    assert_eq!(
        sim.tokens.melee_held(),
        1,
        "the charge runs on its held token"
    );
    assert_eq!(
        hp_at(&sim, player),
        hp0,
        "the parry negates the charge's damage"
    );
    let player_pos = sim.player_pos();
    let start_dist = match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => {
            assert!(c.fighter.in_hitstun(), "the parried wheel is in hitstun");
            assert!(
                matches!(
                    c.fighter.action,
                    Action::Hitstun { remaining }
                        if remaining == specials::ROLLING_PARRY_TUMBLE_FRAMES
                ),
                "the derailment hitstun lasts the tumble window (ours), got {:?}",
                c.fighter.action
            );
            assert_eq!(
                c.tumble_frames,
                specials::ROLLING_PARRY_TUMBLE_FRAMES,
                "the tumble counter is armed with the hitstun"
            );
            (c.body.pos_xy - player_pos).length()
        }
        _ => unreachable!("the test key must name a combatant"),
    };
    // 9 frames of crit hitstop freeze the wheel — the counters pause with
    // it — then the 60-frame tumble runs. Halfway through, the wheel is
    // still in hitstun with half the tumble left and already further from
    // the player than the parry left it.
    for _ in 0..9 + 30 {
        sim.step_enemies(FIXED_DT_SEC);
    }
    match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => {
            assert!(c.fighter.in_hitstun(), "the tumble holds the hitstun");
            assert_eq!(c.tumble_frames, 30, "half the tumble is left");
            assert!(
                (c.body.pos_xy - player_pos).length() > start_dist,
                "the wheel tumbles away from the player"
            );
        }
        _ => unreachable!("the test key must name a combatant"),
    }
    assert_eq!(
        sim.tokens.melee_held(),
        0,
        "the brain frees the wheel's token on the hitstun"
    );
    // The other 30 frames spend the tumble: the counter is out, the
    // hitstun ended with it, and the wheel lies further from the player
    // than the parry left it — having taken nothing extra on the way.
    for _ in 0..30 {
        sim.step_enemies(FIXED_DT_SEC);
    }
    match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => {
            assert_eq!(c.tumble_frames, 0, "the tumble window is spent");
            assert!(!c.fighter.in_hitstun(), "the hitstun ended with the tumble");
            assert!(
                (c.body.pos_xy - player_pos).length() > start_dist,
                "the wheel ended further from the player"
            );
            assert_eq!(c.hp, wheel_hp0, "the derailed wheel takes nothing extra");
        }
        _ => unreachable!("the test key must name a combatant"),
    }
    assert_eq!(hp_at(&sim, player), hp0, "the player takes nothing");
    assert_invariants(&sim);
}

/// Spec §7 + ours: while the derailed wheel tumbles, every OTHER enemy its
/// body touches takes the tumble damage (ours) and the melee hitstun — each
/// at most once per tumble, so the dedup holds while the wheel rolls through
/// the victim. An enemy off the tumble line is untouched; the player takes
/// nothing; the wheel itself takes nothing extra.
#[test]
fn the_derailed_wheel_strikes_enemies_in_its_path_once() {
    let mut sim = sim(313);
    // 50 px out: inside the 56 px body-circle touch, so the manual charge's
    // first active frame is parried — the player never ticks here, so the
    // parry stays perfect. The victim sits on the tumble line (the wheel
    // tumbles away from the player along +X); the off-path enemy does not.
    let wheel = sim.spawn_enemy(wanyudo_def(&sim.content), Vec2::new(50.0, 0.0));
    let victim = sim.spawn_enemy(first_melee_enemy(&sim.content), Vec2::new(400.0, 0.0));
    let off_path = sim.spawn_enemy(first_melee_enemy(&sim.content), Vec2::new(400.0, 400.0));
    let player = sim.player_key;
    let hp0 = hp_at(&sim, player);
    let wheel_hp0 = hp_at(&sim, wheel);
    let victim_hp0 = hp_at(&sim, victim);
    let off_hp0 = hp_at(&sim, off_path);
    {
        let p = sim.player_mut().expect("player");
        assert!(p.fighter.begin_parry(), "the parry must start from idle");
    }
    arm_manual_rolling(&mut sim, wheel);
    sim.resolve_melee();
    assert_eq!(
        count_events(&sim, EventKind::Parry),
        1,
        "the charge is parried"
    );
    let player_pos = sim.player_pos();
    let start_dist = match sim.entities.get(wheel) {
        Some(Entity::Combatant(c)) => {
            assert!(
                matches!(
                    c.fighter.action,
                    Action::Hitstun { remaining }
                        if remaining == specials::ROLLING_PARRY_TUMBLE_FRAMES
                ),
                "the parry derails the wheel into the tumble hitstun, got {:?}",
                c.fighter.action
            );
            assert_eq!(c.tumble_frames, specials::ROLLING_PARRY_TUMBLE_FRAMES);
            (c.body.pos_xy - player_pos).length()
        }
        _ => unreachable!("the test key must name a combatant"),
    };
    // The full tumble: 9 frames of crit hitstop freeze the wheel, then 60
    // frames roll it away down +X, through the victim. The strike lands
    // once — 30 damage (ours) + the melee hitstun — and the dedup holds for
    // the rest of the tumble while the wheel rolls through the victim.
    let mut strikes = 0;
    let mut prev_victim_hp = victim_hp0;
    for _ in 0..69 {
        sim.step_enemies(FIXED_DT_SEC);
        let hp = hp_at(&sim, victim);
        if hp < prev_victim_hp {
            strikes += 1;
            assert_eq!(
                prev_victim_hp - hp,
                specials::ROLLING_PARRY_TUMBLE_DAMAGE,
                "the tumble strike carries its data damage"
            );
            match sim.entities.get(victim) {
                Some(Entity::Combatant(v)) => assert!(
                    matches!(
                        v.fighter.action,
                        Action::Hitstun { remaining } if remaining == MELEE_HITSTUN_FRAMES
                    ),
                    "the tumble strike hits with the melee hitstun, got {:?}",
                    v.fighter.action
                ),
                _ => unreachable!("the test key must name a combatant"),
            }
            prev_victim_hp = hp;
        }
    }
    assert_eq!(strikes, 1, "each enemy is struck at most once per tumble");
    assert_eq!(
        prev_victim_hp,
        victim_hp0 - specials::ROLLING_PARRY_TUMBLE_DAMAGE,
        "the victim lost exactly the tumble damage"
    );
    assert_eq!(
        hp_at(&sim, off_path),
        off_hp0,
        "an enemy off the line is untouched"
    );
    assert_eq!(
        hp_at(&sim, wheel),
        wheel_hp0,
        "the wheel takes nothing extra"
    );
    assert_eq!(hp_at(&sim, player), hp0, "the player takes nothing");
    match sim.entities.get(wheel) {
        Some(Entity::Combatant(c)) => {
            assert_eq!(c.tumble_frames, 0, "the tumble window is spent");
            assert!(!c.fighter.in_hitstun(), "the hitstun ended with the tumble");
            assert!(
                (c.body.pos_xy - player_pos).length() > start_dist,
                "the wheel ended further from the player"
            );
        }
        _ => unreachable!("the test key must name a combatant"),
    }
    assert_invariants(&sim);
}

// ---------------------------------------------------------------------------
// 輪入道 fire trail — spec §7 + ours: the rolling charge leaves fire behind
// (撞牆反彈留火) — one Fire zone at the wheel's position every 90 px (ours)
// of travel: radius 50, delay 20, life 120, damage 4, tick every 30 (all
// ours), owned by the Enemy so the fire burns the player and spares the
// other enemies.
// ---------------------------------------------------------------------------

/// The positions of every zone in the map (spec §7 fire-trail tests).
fn zone_positions(sim: &Sim) -> Vec<Vec2> {
    sim.entities
        .iter()
        .filter_map(|(_, ent)| match ent {
            Entity::Zone(z) => Some(z.pos_xy),
            _ => None,
        })
        .collect()
}

/// Drive a 輪入道 spawned at `pos` until its charge goes active plus `extra`
/// more roll frames (spec §7 fire-trail tests). The charge is still live at
/// the end; the wheel is left frozen — no further `step_enemies` — so the
/// trail zones it dropped are the only thing left moving. Returns the
/// wanyudo's key.
fn trail_setup(sim: &mut Sim, pos: Vec2, extra: u32) -> EntityKey {
    let enemy = sim.spawn_enemy(wanyudo_def(&sim.content), pos);
    let mut active = false;
    let mut frames = 0;
    while frames < 80 {
        sim.step_enemies(FIXED_DT_SEC);
        frames += 1;
        active = rolling_state(sim, enemy).2;
        if active {
            break;
        }
    }
    assert!(active, "the rolling charge must go active within 80 frames");
    for _ in 0..extra {
        sim.step_enemies(FIXED_DT_SEC);
    }
    assert!(
        rolling_state(sim, enemy).2,
        "the charge must still be rolling after the extra frames"
    );
    enemy
}

/// Spec §7 + the fire trail (ours): the wheel leaves a Fire zone at its
/// position every 90 px (ours) of travel — the zones sit on the roll line
/// and consecutive zones are one threshold step apart: 90 px plus the
/// overshoot of the crossing frame, at most one frame of travel either way.
#[test]
fn the_rolling_charge_leaves_a_fire_zone_every_90px_of_travel() {
    let mut sim = sim(307);
    let enemy = sim.spawn_enemy(wanyudo_def(&sim.content), Vec2::new(300.0, 100.0));
    let step_px = specials::ROLLING_CHARGE_SPEED_PX_S * FIXED_DT_SEC;
    // Drive the real AI, counting the frames the wheel actually rolls, up
    // to 41 (the flip frame + 40). No `step_zones`: the zones neither tick
    // nor expire here, so the whole trail is still in the map.
    let mut roll_frames = 0;
    while roll_frames < 41 {
        sim.step_enemies(FIXED_DT_SEC);
        if rolling_state(&sim, enemy).2 {
            roll_frames += 1;
        }
    }
    assert_eq!(
        roll_frames, 41,
        "the charge must roll 41 frames inside the window"
    );
    // The window stays clear of the far wall (the wheel rolls ~424 px from
    // ~300 px out toward -X), so every counted frame moved a full step.
    let travel = roll_frames as f32 * step_px;
    let expected = (travel / specials::ROLLING_FIRE_SPACING_PX) as usize;
    let mut zs = zone_positions(&sim);
    assert_eq!(
        zs.len(),
        expected,
        "one zone per 90 px of travel over {travel:.1} px of roll"
    );
    assert!(expected >= 4, "the window must roll several zones' worth");
    // The trail runs along the roll line: every zone sits at the wheel's Y.
    let y0 = zs[0].y;
    for z in &zs {
        assert!(
            (z.y - y0).abs() < 0.01,
            "the trail stays on the roll line (y {} vs {})",
            z.y,
            y0
        );
    }
    // Leg 1 rolls toward -X: sorted descending, consecutive spawns are one
    // threshold crossing apart — the wheel travels 90 px plus the crossing
    // frame's overshoot, so the gap stays within one frame of travel of 90.
    zs.sort_by(|a, b| b.x.total_cmp(&a.x));
    for pair in zs.windows(2) {
        let gap = pair[0].x - pair[1].x;
        assert!(
            gap > specials::ROLLING_FIRE_SPACING_PX - step_px
                && gap < specials::ROLLING_FIRE_SPACING_PX + step_px,
            "consecutive trail zones are one 90 px step apart (gap {gap:.2})"
        );
    }
    assert_invariants(&sim);
}

/// Spec §7 + the fire trail (ours): a player standing in the trail fire
/// loses the fire's damage (ours: 4) every tick (ours: 30 frames) after the
/// warm-up (ours: 20 frames) — and nothing between ticks. The fire ticks
/// five times over its life (ours: 120 frames): at activation and every 30
/// frames after, the last tick landing on the zone's expiry frame.
#[test]
fn a_player_standing_in_the_trail_fire_loses_4_hp_per_tick() {
    let mut sim = sim(311);
    // The wanyudo spawns in range (140 < 300 px): it winds up from its spot
    // and charges straight at the player at the origin. Ten roll frames put
    // the first zone at 90 px of travel — x ≈ 47, inside the player by the
    // 50 px (ours) radius. The wheel is frozen here (no more
    // `step_enemies`), so only the fire moves.
    trail_setup(&mut sim, Vec2::new(140.0, 0.0), 9);
    let player = sim.player_key;
    let hp0 = hp_at(&sim, player);
    let zs = zone_positions(&sim);
    assert_eq!(zs.len(), 1, "the first 90 px of travel drop one zone");
    for _ in 0..19 {
        sim.step_zones(FIXED_DT_SEC);
    }
    assert_eq!(
        hp_at(&sim, player),
        hp0,
        "the fire must not burn before its 20-frame warm-up"
    );
    sim.step_zones(FIXED_DT_SEC); // frame 20: the zone activates and ticks
    assert_eq!(
        hp0 - hp_at(&sim, player),
        specials::ROLLING_FIRE_DAMAGE,
        "the activation frame ticks the fire for its damage"
    );
    for tick in 1..=4 {
        for _ in 0..30 {
            sim.step_zones(FIXED_DT_SEC);
        }
        assert_eq!(
            hp0 - hp_at(&sim, player),
            specials::ROLLING_FIRE_DAMAGE * (tick + 1),
            "tick {tick} lands 30 frames after the last one"
        );
    }
    assert!(
        zone_positions(&sim).is_empty(),
        "the fire expires with its last tick"
    );
    for _ in 0..30 {
        sim.step_zones(FIXED_DT_SEC);
    }
    assert_eq!(
        hp0 - hp_at(&sim, player),
        specials::ROLLING_FIRE_DAMAGE * 5,
        "no tick lands after the fire is out"
    );
    assert_invariants(&sim);
}

/// Spec §7 + the fire trail (ours): the trail fire is owned by the Enemy —
/// `zone_damage` skips the owner's side — so an enemy standing right in the
/// same fire loses nothing while it burns.
#[test]
fn an_enemy_standing_in_the_trail_fire_loses_nothing() {
    let mut sim = sim(313);
    // Same setup as the player-damage test: one zone at x ≈ 47.
    trail_setup(&mut sim, Vec2::new(140.0, 0.0), 9);
    let zs = zone_positions(&sim);
    assert_eq!(zs.len(), 1, "the first 90 px of travel drop one zone");
    // A bystander enemy stands right in the fire.
    let bystander = sim.spawn_enemy(first_melee_enemy(&sim.content), zs[0]);
    let hp_b = hp_at(&sim, bystander);
    // Tick the fire past its whole life — the zones expire on their own.
    for _ in 0..150 {
        sim.step_zones(FIXED_DT_SEC);
    }
    assert_eq!(
        hp_at(&sim, bystander),
        hp_b,
        "the enemy-owned trail fire spares enemies"
    );
    assert_invariants(&sim);
}

/// Spec §7 + the fire trail (ours): the trail only exists with the charge —
/// no Fire zone drops during the approach and wind-up, and none drops after
/// the charge runs out.
#[test]
fn the_rolling_charge_leaves_no_fire_without_a_charge() {
    let mut sim = sim(317);
    let enemy = sim.spawn_enemy(wanyudo_def(&sim.content), Vec2::new(300.0, 100.0));
    // Approach + wind-up: the wheel has not committed yet — no fire may drop.
    let mut active = false;
    let mut frame = 0;
    while frame < 80 {
        sim.step_enemies(FIXED_DT_SEC);
        frame += 1;
        active = rolling_state(&sim, enemy).2;
        if active {
            break;
        }
        assert!(
            zone_positions(&sim).is_empty(),
            "no fire may drop before the charge commits (frame {frame})"
        );
    }
    assert!(active, "the rolling charge must go active within 80 frames");
    // The charge itself leaves fire; run it to its end and count the trail.
    let mut zones_at_end = 0;
    let mut ended = false;
    for _ in 0..600 {
        sim.step_enemies(FIXED_DT_SEC);
        if !rolling_state(&sim, enemy).2 {
            ended = true;
            zones_at_end = zone_positions(&sim).len();
            break;
        }
    }
    assert!(ended, "the charge must run to its end within 600 frames");
    assert!(zones_at_end > 0, "the charge must have left fire");
    // Recovery: the wheel is idle again — a re-charge (cooldown + wind-up)
    // cannot even start within 30 frames, and no fire may drop.
    for _ in 0..30 {
        sim.step_enemies(FIXED_DT_SEC);
    }
    assert_eq!(
        zone_positions(&sim).len(),
        zones_at_end,
        "the fire trail stops with the charge"
    );
    assert_invariants(&sim);
}

/// Spec §7 + the fire trail (ours): every zone the trail leaves expires —
/// after the warm-up (ours: 20 frames) and the life (ours: 120 frames) none
/// is left in the map.
#[test]
fn every_trail_fire_zone_expires() {
    let mut sim = sim(331);
    trail_setup(&mut sim, Vec2::new(300.0, 100.0), 40);
    let spawned = zone_positions(&sim).len();
    assert!(
        spawned >= 4,
        "the window must leave several zones ({spawned})"
    );
    // The enemies stop moving; now the fire ages out. Every zone is already
    // in the map, so warm-up + life + one frame expires the youngest.
    for _ in 0..(u32::from(specials::ROLLING_FIRE_DELAY_FRAMES)
        + u32::from(specials::ROLLING_FIRE_LIFE_FRAMES)
        + 2)
    {
        sim.step_zones(FIXED_DT_SEC);
    }
    assert!(
        zone_positions(&sim).is_empty(),
        "every trail zone must expire"
    );
    assert_invariants(&sim);
}

// ---------------------------------------------------------------------------
// 火繩槍足輕 aimed shot — spec §7: the gunner keeps his distance, and his
// aim locks 8 frames before the shot
// ---------------------------------------------------------------------------

/// The combatant's aim direction under `key` (spec §7, `aimed_shot`); `None`
/// when the entity is gone or not aiming.
fn aim_of(sim: &Sim, key: EntityKey) -> Option<Vec2> {
    match sim.entities.get(key) {
        Some(Entity::Combatant(c)) => c.aim,
        _ => None,
    }
}

/// The combatant's X-Y position under `key`.
fn pos_of(sim: &Sim, key: EntityKey) -> Vec2 {
    match sim.entities.get(key) {
        Some(Entity::Combatant(c)) => c.body.pos_xy,
        _ => unreachable!("the test key must name a combatant"),
    }
}

/// True while an enemy-owned projectile (the gunner's ball) is in flight.
fn enemy_ball_in_flight(sim: &Sim) -> bool {
    sim.entities
        .iter()
        .any(|(_, ent)| matches!(ent, Entity::Projectile(p) if p.side == Side::Enemy))
}

/// True while a 影眾忍者 throwing knife (`teleport_backstab`, spec §7) is
/// in flight.
fn enemy_knife_in_flight(sim: &Sim) -> bool {
    sim.entities.iter().any(|(_, ent)| {
        matches!(
            ent,
            Entity::Projectile(p) if p.kind == ProjectileKind::Knife
        )
    })
}

/// Spec §7: the gunner's aimed shot reaches a player standing still at his
/// full data range — 420 px, the range the brain sees for a ranged unit, so
/// he never closes in — carrying his own 10 damage.
#[test]
fn aimed_shot_hits_a_still_player_at_full_range() {
    let mut sim = sim(103);
    let gunner = gunner_def(&sim.content);
    sim.spawn_enemy(gunner, Vec2::new(-420.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    for _ in 1..=90 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
        let hp = hp_at(&sim, sim.player_key);
        if hp < hp0 {
            assert_eq!(
                hp0 - hp,
                10,
                "the aimed shot lands with the gunner's own damage"
            );
            assert_invariants(&sim);
            return;
        }
    }
    panic!("the gunner's aimed shot must reach a standing player at 420 px");
}

/// Spec §7: the aim locks 8 frames before the telegraph ends — a player who
/// runs sideways during those frames is not hit: the ball flies along the
/// locked direction, not at his position at the shot. This test fails when
/// the gunner's `aimed_shot` special is removed: a generic ranged unit aims
/// along its facing on the shot frame — at the player's position then — and
/// the runner is hit.
#[test]
fn aimed_shot_misses_a_player_who_runs_in_the_last_eight_frames() {
    let mut sim = sim(107);
    let gunner = gunner_def(&sim.content);
    let key = sim.spawn_enemy(gunner, Vec2::new(-300.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);

    // Frame 1: in range from spawn, so the wind-up starts immediately and
    // the aim appears.
    sim.step_enemies(FIXED_DT_SEC);
    assert!(
        aim_of(&sim, key).is_some(),
        "the gunner aims from the first telegraph frame"
    );

    // The aim tracks the still player up to the lock frame
    // (`telegraph_frames - AIMED_SHOT_AIM_LOCK_FRAMES` frames in).
    for _ in 1..=33 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert!(
        aim_of(&sim, key).is_some(),
        "the aim is live up to the lock frame"
    );

    // The lock frame and the 7 after it — the last 8 frames of the
    // telegraph: the player runs sideways and stops just before the shot.
    for _ in 0..8 {
        if let Some(p) = sim.player_mut() {
            p.body.pos_xy.y += 6.0;
        }
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert_eq!(
        aim_of(&sim, key),
        Some(Vec2::X),
        "the aim locked before the runner moved: it no longer tracks him"
    );

    // The wind-up's last frame (Hold) and the shot frame: the ball leaves
    // along the locked aim, which the sideways runner has already beaten.
    let mut ball_seen = false;
    for _ in 0..2 {
        sim.step_enemies(FIXED_DT_SEC);
        ball_seen |= enemy_ball_in_flight(&sim);
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert!(
        ball_seen,
        "the gunner must actually shoot for the dodge to mean anything"
    );
    // The ball's flight: 270 px at 760 px/s ≈ 22 frames, well inside 30.
    for _ in 0..30 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "the sideways runner is not hit: the aim locked before he ran"
    );
    assert_invariants(&sim);
}

/// Spec §7: the render snapshot carries the gunner's aim — `Some` (the unit
/// direction at the player) during the telegraph, `None` once the ball has
/// left the barrel.
#[test]
fn snapshot_carries_the_aim_during_the_telegraph() {
    let mut sim = sim(109);
    let gunner = gunner_def(&sim.content);
    let key = sim.spawn_enemy(gunner, Vec2::new(-300.0, 0.0));

    sim.step_enemies(FIXED_DT_SEC); // frame 1: the wind-up starts
    let snap = sim.snapshot();
    let gunner_snap = snap
        .combatants
        .iter()
        .find(|c| !c.is_player)
        .expect("the gunner's snapshot");
    assert_eq!(
        gunner_snap.aim,
        Some(Vec2::X),
        "the gunner aims at the still player from the first telegraph frame"
    );
    assert_eq!(gunner_snap.id, slotmap::Key::data(&key).as_ffi());

    let mut shot = false;
    for _ in 0..60 {
        sim.step_enemies(FIXED_DT_SEC);
        if enemy_ball_in_flight(&sim) {
            shot = true;
            break;
        }
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert!(
        shot,
        "the gunner must fire for the snapshot check to mean anything"
    );
    let snap = sim.snapshot();
    let gunner_snap = snap
        .combatants
        .iter()
        .find(|c| !c.is_player)
        .expect("the gunner's snapshot");
    assert_eq!(
        gunner_snap.aim, None,
        "the aim is gone once the ball has left the barrel"
    );
    assert_invariants(&sim);
}

/// Spec §7: the gunner keeps his distance — with the player inside 60% of
/// his 420 px range and the cooldown running (no wind-up possible), he
/// backs away facing the player instead of besieging at pushbox range.
#[test]
fn gunner_retreats_when_close_and_on_cooldown() {
    let mut sim = sim(113);
    let gunner = gunner_def(&sim.content);
    let key = sim.spawn_enemy(gunner, Vec2::new(-100.0, 0.0));
    {
        // Force the cooldown: the wind-up is impossible, the standoff is.
        let c = sim.entities.get_mut(key).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.brain.as_mut().expect("enemy brain").cooldown = jh_ai::COOLDOWN_FRAMES + 6;
    }
    let d0 = sim.player_pos().distance(pos_of(&sim, key));
    for _ in 0..6 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
    }
    let d1 = sim.player_pos().distance(pos_of(&sim, key));
    assert!(
        d1 > d0 + 8.0,
        "the gunner must back away from a player at 100 px on cooldown ({} -> {} px)",
        d0,
        d1
    );
    // He faces the player while backing off, and never winds up.
    {
        let c = sim.entities.get(key).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        assert!(c.facing.x > 0.9, "the retreating gunner faces the player");
        assert!(!c.telegraphing, "a gunner on cooldown does not telegraph");
        assert_eq!(c.aim, None, "no aim without a wind-up");
    }
    assert_invariants(&sim);
}

/// Spec §7: a gunner who can wind up does so even at point-blank range —
/// cornered against the arena wall he still shoots instead of trying to
/// back off into it.
#[test]
fn cornered_gunner_still_shoots() {
    let mut sim = sim(127);
    let gunner = gunner_def(&sim.content);
    // Cornered at the arena's bottom-left; the player stands 100 px away —
    // inside the 252 px standoff, where a cooling-down gunner would retreat.
    let key = sim.spawn_enemy(gunner, Vec2::new(-950.0, -530.0));
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(-850.0, -530.0);
    }
    // The wind-up is possible (cooldown 0, token free), so he takes it even
    // this close: no retreat, the tell goes up, the aim locks on the player.
    sim.step_enemies(FIXED_DT_SEC);
    {
        let c = sim.entities.get(key).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        assert!(
            c.telegraphing,
            "a gunner who can wind up does so even at point-blank range"
        );
        assert_eq!(
            c.aim,
            Some(Vec2::X),
            "he aims at the player from the corner"
        );
    }
    // The shot lands: 42-frame wind-up, then a 70 px flight.
    let hp0 = hp_at(&sim, sim.player_key);
    for _ in 1..=70 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
        let hp = hp_at(&sim, sim.player_key);
        if hp < hp0 {
            assert_eq!(
                hp0 - hp,
                10,
                "the cornered shot lands with the gunner's own damage"
            );
            assert_invariants(&sim);
            return;
        }
    }
    panic!("the cornered gunner must still shoot the player 100 px away");
}

/// Spec §7: hitstun breaks the wind-up — the aim clears, no ball comes from
/// the broken telegraph, and the ranged token returns to the quota. The
/// player leaves range so the broken wind-up cannot simply be restarted
/// inside the window.
#[test]
fn hitstun_in_the_telegraph_clears_aim_and_frees_the_token() {
    let mut sim = sim(131);
    let gunner = gunner_def(&sim.content);
    let key = sim.spawn_enemy(gunner, Vec2::new(-300.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);

    // Wind up and track for a few frames.
    for _ in 0..5 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert!(
        aim_of(&sim, key).is_some(),
        "the gunner is aiming mid-telegraph"
    );
    assert_eq!(
        sim.tokens.ranged_held(),
        1,
        "the wind-up holds the ranged token"
    );

    // A stagger mid-telegraph (the stun mirrors what `apply_melee_hit`
    // applies: 18 frames).
    {
        let c = sim.entities.get_mut(key).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        c.fighter.enter_hitstun(MELEE_HITSTUN_FRAMES);
    }
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(600.0, 0.0);
    }

    // The frame after the stagger: the aim is gone and the token is free.
    sim.step_enemies(FIXED_DT_SEC);
    assert_eq!(aim_of(&sim, key), None, "hitstun clears the aim");
    assert_eq!(
        sim.tokens.ranged_held(),
        0,
        "hitstun frees the ranged token"
    );
    {
        let c = sim.entities.get(key).expect("enemy");
        let Entity::Combatant(c) = c else {
            unreachable!()
        };
        assert!(
            !c.brain.as_ref().expect("enemy brain").holds_token,
            "the brain let the token go"
        );
        assert!(!c.telegraphing, "the wind-up is broken");
    }

    // The window in which the broken shot would have flown: no ball, no
    // aim, no hit. (The gunner approaches, but stays far outside his 420 px
    // seen range the whole way.)
    for _ in 0..80 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
        assert!(
            !enemy_ball_in_flight(&sim),
            "no ball may come from a broken wind-up"
        );
        assert_eq!(aim_of(&sim, key), None, "the aim stays gone");
    }
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "the staggered gunner never shot"
    );
    assert_invariants(&sim);
}

/// Spec §7: the gunner's ball is parriable like any other — a perfect parry
/// reflects it back at its sender, still granting the parry rewards.
#[test]
fn perfect_parry_reflects_the_gunners_ball() {
    let mut sim = sim(137);
    let gunner = gunner_def(&sim.content);
    sim.spawn_enemy(gunner, Vec2::new(-300.0, 0.0));
    {
        let p = sim.player_mut().expect("player");
        assert!(p.fighter.begin_parry(), "the parry must start from idle");
    }
    // The ball is fired on frame 44 and flies 270 px in ~22 frames; the
    // player's fighter is not ticked here, so the parry stays perfect on
    // arrival (the same seam `perfect_parry_reflects_lead_ball` uses).
    let mut reflected = None;
    for _ in 0..90 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
        for (_, ent) in sim.entities.iter() {
            if let Entity::Projectile(pr) = ent {
                if pr.side == Side::Player {
                    reflected = Some(pr.vel_xy);
                }
            }
        }
        if reflected.is_some() {
            break;
        }
    }
    let vel = reflected.expect("the gunner's ball must be reflected back at him");
    assert!(
        vel.x < 0.0,
        "the reflected ball flies back toward the gunner (it was fired in +X)"
    );
    assert!(
        sim.special_gauge >= PARRY_SPECIAL_GAIN,
        "reflecting the gunner's ball still grants the perfect-parry gauge"
    );
    assert_invariants(&sim);
}

// ---------------------------------------------------------------------------
// 影眾忍者 — `teleport_backstab` (spec §7)
// ---------------------------------------------------------------------------

/// Spec §7: the ninja's knife reaches a player standing still at his full
/// data range — 180 px, the range the brain sees because the special throws
/// knives instead of swinging (the generic melee cap would make him close
/// in first) — carrying his own 6 damage. This test fails when the ninja's
/// `teleport_backstab` special is removed: a generic melee unit is capped
/// at the swing reach, never winds up at 180 px, and no knife ever flies.
#[test]
fn the_ninjas_knife_hits_a_still_player_at_full_range() {
    let mut sim = sim(149);
    let ninja = ninja_def(&sim.content);
    sim.spawn_enemy(ninja, Vec2::new(180.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    let mut last_knife_frame = None;
    for frame in 1..=90 {
        sim.step_enemies(FIXED_DT_SEC);
        if enemy_knife_in_flight(&sim) {
            last_knife_frame = Some(frame);
        }
        sim.step_projectiles(FIXED_DT_SEC);
        let hp = hp_at(&sim, sim.player_key);
        if hp < hp0 {
            let since = frame - last_knife_frame.expect("the hit must be a knife in flight");
            assert!(
                since <= 6,
                "the hit lands within the knife's flight (thrown {since} frames ago)"
            );
            assert!(hp0 - hp >= 6, "the knife carries the ninja's own damage");
            assert_invariants(&sim);
            return;
        }
    }
    panic!("the ninja's knife must reach a standing player at 180 px");
}

/// Spec §7: on the first frame of the wind-up the ninja vanishes to 90 px
/// behind the player (the player's position minus the player's facing,
/// ours), clamped into the arena, and faces them. The spot he left and the
/// spot he arrive each push a `Teleport` event, and the wind-up runs on a
/// held melee token like every other enemy.
#[test]
fn the_ninjas_first_teleport_lands_90_px_behind_the_player() {
    let mut sim = sim(151);
    let ninja = ninja_def(&sim.content);
    let key = sim.spawn_enemy(ninja, Vec2::new(180.0, 0.0));
    // Frame 1: the player stands at the origin facing +X; the ninja spawns
    // at exactly his 180 px data range, so the wind-up starts immediately.
    sim.step_enemies(FIXED_DT_SEC);
    let Entity::Combatant(c) = &sim.entities[key] else {
        panic!("the ninja must survive his own wind-up");
    };
    let behind = Vec2::new(-specials::TELEPORT_BEHIND_PX, 0.0);
    assert!(
        c.body.pos_xy.distance(behind) <= 1.0,
        "the ninja lands 90 px behind the player's facing: {:?}",
        c.body.pos_xy
    );
    assert!(
        c.facing.dot(Vec2::X) > 0.9,
        "the ninja faces the player after the teleport"
    );
    let teleports = sim
        .events
        .iter()
        .filter(|e| e.kind == EventKind::Teleport)
        .count();
    assert_eq!(
        teleports, 2,
        "the spot he left and the spot he arrive each push an event"
    );
    assert_eq!(
        sim.tokens.melee_held(),
        1,
        "the wind-up runs on a held melee token"
    );
    assert_invariants(&sim);
}

/// Spec §7: the teleport target is clamped into the arena — a player pinned
/// to the +x wall leaves the ninja landing on the wall itself, still behind
/// him, and the volley still reaches.
#[test]
fn the_ninjas_teleport_is_clamped_when_the_player_is_wall_pinned() {
    let mut sim = sim(157);
    let ninja = ninja_def(&sim.content);
    let key = sim.spawn_enemy(ninja, Vec2::new(720.0, 0.0));
    {
        let p = sim.player_mut().expect("player");
        p.body.pos_xy = Vec2::new(900.0, 0.0);
        p.facing = Vec2::NEG_X;
    }
    sim.step_enemies(FIXED_DT_SEC);
    let pos = pos_of(&sim, key);
    assert!(
        pos.x <= sim.arena.max_x + 1.0,
        "the teleport clamps into the arena: {:?}",
        pos
    );
    assert!(
        pos.x > 900.0,
        "the ninja still lands behind the wall-pinned player: {:?}",
        pos
    );
    // 900 + 90 = 990 px is past the +960 wall: the clamp lands him on it.
    assert!(
        (pos.x - sim.arena.max_x).abs() <= 1.0,
        "the clamp lands the ninja on the wall: {:?}",
        pos
    );
    let hp0 = hp_at(&sim, sim.player_key);
    for _ in 1..=60 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
        if hp_at(&sim, sim.player_key) < hp0 {
            assert_invariants(&sim);
            return;
        }
    }
    panic!("the wall-pinned player must still be hit by the knives");
}

/// Spec §7: only every other attack teleports (the first does; ours) — the
/// latch flips with every wind-up. Two full attack cycles: the first attack
/// teleports (two events), the second throws from where it stands (no more
/// events), and both volleys reach the player. The window stops before the
/// third wind-up, which teleports again by design.
#[test]
fn the_ninjas_second_attack_throws_without_teleporting() {
    let mut sim = sim(163);
    let ninja = ninja_def(&sim.content);
    sim.spawn_enemy(ninja, Vec2::new(180.0, 0.0));
    let mut knives_in_air = 0;
    let mut volleys = 0;
    let mut hit = false;
    for _ in 1..=100 {
        sim.step_enemies(FIXED_DT_SEC);
        let knives = sim
            .entities
            .iter()
            .filter(|(_, ent)| {
                matches!(
                    ent,
                    Entity::Projectile(p) if p.kind == ProjectileKind::Knife
                )
            })
            .count();
        if knives > 0 && knives_in_air == 0 {
            volleys += 1;
        }
        knives_in_air = knives;
        sim.step_projectiles(FIXED_DT_SEC);
        if hp_at(&sim, sim.player_key) < PLAYER_MAX_HP {
            hit = true;
        }
    }
    // The seam tests never clear the event feed (only `tick` does), so the
    // feed holds every `Teleport` event the whole run pushed.
    let teleport_events = sim
        .events
        .iter()
        .filter(|e| e.kind == EventKind::Teleport)
        .count();
    assert_eq!(
        teleport_events, 2,
        "only the first attack teleports: two events, not four"
    );
    assert!(
        volleys >= 2,
        "the ninja attacks again: {} volleys seen",
        volleys
    );
    assert!(hit, "the volleys reach the player");
    assert_invariants(&sim);
}

/// Spec §7: the wind-up ends in a three-knife volley thrown at once — the
/// middle knife at the player's position at the throw, the other two a 15°
/// fan step off (ours). The ninja teleported to (-90, 0) and the player
/// stands at the origin, so the fan is centred on +X.
#[test]
fn the_ninjas_volley_is_three_knives_fifteen_degrees_apart() {
    let mut sim = sim(167);
    let ninja = ninja_def(&sim.content);
    sim.spawn_enemy(ninja, Vec2::new(180.0, 0.0));
    let half = specials::KNIFE_FAN_HALF_DEGREES.to_radians();
    for _ in 1..=60 {
        sim.step_enemies(FIXED_DT_SEC);
        let dirs: Vec<Vec2> = sim
            .entities
            .iter()
            .filter_map(|(_, ent)| match ent {
                Entity::Projectile(p) if p.kind == ProjectileKind::Knife => {
                    Some(p.vel_xy.normalize())
                }
                _ => None,
            })
            .collect();
        if dirs.is_empty() {
            sim.step_projectiles(FIXED_DT_SEC);
            continue;
        }
        assert_eq!(dirs.len(), 3, "the volley throws exactly three knives");
        let mut angles: Vec<f32> = dirs.iter().map(|d| d.y.atan2(d.x)).collect();
        angles.sort_by(f32::total_cmp);
        assert!(
            (angles[1] - angles[0] - half).abs() < 0.01,
            "the knives sit {:?} rad apart, got {:?}",
            half,
            angles[1] - angles[0]
        );
        assert!(
            (angles[2] - angles[1] - half).abs() < 0.01,
            "the knives sit {:?} rad apart, got {:?}",
            half,
            angles[2] - angles[1]
        );
        assert!(
            dirs.iter().any(|d| d.distance(Vec2::X) < 0.01),
            "the middle knife flies at the player's position at the throw"
        );
        assert_invariants(&sim);
        return;
    }
    panic!("the ninja must throw knives");
}

/// Spec §7: the knives are parried exactly like the gunner's ball — a
/// perfect parry sends one back toward the ninja and still grants the
/// parry gauge. The player's fighter is not ticked here, so the parry stays
/// perfect on arrival (the same seam `perfect_parry_reflects_the_gunners_ball`
/// uses).
#[test]
fn perfect_parry_reflects_the_ninjas_knife() {
    let mut sim = sim(173);
    let ninja = ninja_def(&sim.content);
    sim.spawn_enemy(ninja, Vec2::new(180.0, 0.0));
    {
        let p = sim.player_mut().expect("player");
        assert!(p.fighter.begin_parry(), "the parry must start from idle");
    }
    // The ninja teleports behind the player on frame 1 and throws on frame
    // 20; the knives fly the 90 px in ~3 frames.
    let mut reflected = None;
    for _ in 0..90 {
        sim.step_enemies(FIXED_DT_SEC);
        sim.step_projectiles(FIXED_DT_SEC);
        for (_, ent) in sim.entities.iter() {
            if let Entity::Projectile(pr) = ent {
                if pr.side == Side::Player {
                    reflected = Some(pr.vel_xy);
                }
            }
        }
        if reflected.is_some() {
            break;
        }
    }
    let vel = reflected.expect("the ninja's knife must be reflected back at him");
    assert!(
        vel.x < 0.0,
        "the reflected knife flies back toward the ninja (it was thrown in +X)"
    );
    assert!(
        sim.special_gauge >= PARRY_SPECIAL_GAIN,
        "reflecting the ninja's knife still grants the perfect-parry gauge"
    );
    assert_invariants(&sim);
}

/// Spec §7 + the token invariant: hitstun during the wind-up cancels the
/// volley — no knives fly on the way out of the stun — and the brain frees
/// the melee token on its first stunned frame. The stun mirrors what a hit
/// applies (`MELEE_HITSTUN_FRAMES`); the window stops before the next,
/// independent wind-up can throw.
#[test]
fn hitstun_during_the_ninjas_telegraph_cancels_the_volley_and_frees_the_token() {
    let mut sim = sim(179);
    let ninja = ninja_def(&sim.content);
    let key = sim.spawn_enemy(ninja, Vec2::new(180.0, 0.0));
    // Frame 1: the wind-up begins — the ninja teleports behind the player
    // and holds the melee token.
    sim.step_enemies(FIXED_DT_SEC);
    assert_eq!(
        sim.tokens.melee_held(),
        1,
        "the wind-up runs on a held token"
    );
    {
        let c = match sim.entities.get_mut(key) {
            Some(Entity::Combatant(c)) => c,
            _ => panic!("the ninja must survive the stun setup"),
        };
        c.fighter.enter_hitstun(MELEE_HITSTUN_FRAMES);
    }
    for frame in 2..=30 {
        sim.step_enemies(FIXED_DT_SEC);
        assert_eq!(
            projectile_count(&sim),
            0,
            "the cancelled wind-up must not throw on frame {frame}"
        );
        if frame == 2 {
            assert_eq!(
                sim.tokens.melee_held(),
                0,
                "hitstun must free the ninja's attack token"
            );
        }
    }
    assert_invariants(&sim);
}

// ---------------------------------------------------------------------------
// 骸骨武士 block_first — spec §7: the raised guard stops the first light hit;
// HEAVY and 奧義 break it; the guard drops 180 frames, then returns
// ---------------------------------------------------------------------------

/// Index of the 骸骨武士 — the block_first skeleton samurai (spec §7).
fn skeleton_def(content: &GameContent) -> usize {
    content
        .enemies
        .iter()
        .position(|e| e.id == "skeleton_samurai")
        .unwrap_or_else(|| panic!("skeleton_samurai must ship in the content"))
}

/// True while the combatant under `key` guards (spec §7, `block_first`).
fn guarding(sim: &Sim, key: EntityKey) -> bool {
    match sim.entities.get(key) {
        Some(Entity::Combatant(c)) => c.is_guarding(),
        _ => unreachable!("test key must name a combatant"),
    }
}

/// Spec §7: the skeleton samurai guards from spawn — the first light hit is
/// stopped dead (no damage, no hitstun, no combo, no gauge, one `Block`
/// event, no landed-hit event) and the guard drops; the second light hit
/// inside the drop window lands. Removing his `block_first` tag must fail
/// this test.
#[test]
fn skeleton_samurai_blocks_the_first_light_hit() {
    let mut sim = sim(97);
    let sk = skeleton_def(&sim.content);
    let enemy = sim.spawn_enemy(sk, Vec2::new(60.0, 0.0));
    set_hp(&mut sim, enemy, 10_000); // no death clamp — measure the damage
    assert!(guarding(&sim, enemy), "the guard is up from spawn");
    assert!(swing_once(&mut sim, false), "the first light swing starts");
    assert_eq!(
        hp_at(&sim, enemy),
        10_000,
        "the raised guard stops the light hit dead"
    );
    assert_eq!(
        count_events(&sim, EventKind::Block),
        1,
        "the blocked hit pushes one Block event"
    );
    assert_eq!(
        count_events(&sim, EventKind::LightHit),
        0,
        "a blocked light hit is not a landed hit"
    );
    assert_eq!(sim.combo.hits(), 0, "the blocked hit gives no combo hit");
    assert_eq!(sim.special_gauge, 0.0, "the blocked hit gives no gauge");
    // The guard is down for BLOCK_GUARD_DOWN_FRAMES — the second light hit
    // inside that window lands (the cancel window lets it start at once).
    assert!(swing_once(&mut sim, false), "the second light swing starts");
    assert!(
        hp_at(&sim, enemy) < 10_000,
        "the second light hit lands while the guard is down"
    );
    assert_eq!(
        count_events(&sim, EventKind::Block),
        1,
        "the landed hit pushes no second Block event"
    );
}

/// Spec §7: the dropped guard comes back up after exactly
/// [`specials::BLOCK_GUARD_DOWN_FRAMES`] frames (counted down in
/// `step_enemies`) — and blocks again.
#[test]
fn skeleton_samurai_guard_returns_after_180_frames() {
    let mut sim = sim(98);
    let sk = skeleton_def(&sim.content);
    let enemy = sim.spawn_enemy(sk, Vec2::new(60.0, 0.0));
    set_hp(&mut sim, enemy, 10_000);
    // The probe drives only the guard timer — a brainless skeleton holds.
    match sim.entities.get_mut(enemy) {
        Some(Entity::Combatant(c)) => c.brain = None,
        _ => unreachable!("test key must name a combatant"),
    }
    assert!(swing_once(&mut sim, false), "the first light swing starts");
    assert_eq!(hp_at(&sim, enemy), 10_000, "the first light hit is blocked");
    assert!(!guarding(&sim, enemy), "the blocked hit drops the guard");
    // One frame short of the timer: still down.
    for _ in 0..specials::BLOCK_GUARD_DOWN_FRAMES - 1 {
        sim.step_enemies(FIXED_DT_SEC);
    }
    assert!(
        !guarding(&sim, enemy),
        "one frame short: the guard is still down"
    );
    // The last frame brings it up — and the next light hit is blocked again.
    sim.step_enemies(FIXED_DT_SEC);
    assert!(
        guarding(&sim, enemy),
        "the guard is up again at BLOCK_GUARD_DOWN_FRAMES frames"
    );
    assert!(swing_once(&mut sim, false), "the second light swing starts");
    assert_eq!(
        hp_at(&sim, enemy),
        10_000,
        "the raised guard stops the second light hit too"
    );
    assert_eq!(
        count_events(&sim, EventKind::Block),
        2,
        "both blocked hits pushed a Block event"
    );
}

/// Spec §7: a HEAVY hit on the raised guard breaks it — the heavy lands in
/// full: the same damage as on a guardless copy of the skeleton.
#[test]
fn skeleton_samurai_heavy_breaks_the_raised_guard() {
    // Damage the heavy deals with the guard up vs. a control copy with the
    // special stripped — the break must not reduce it at all.
    let damage_on = |special: bool| -> i32 {
        let mut sim = sim(99);
        let sk = skeleton_def(&sim.content);
        let enemy = sim.spawn_enemy(sk, Vec2::new(60.0, 0.0));
        set_hp(&mut sim, enemy, 10_000);
        if !special {
            match sim.entities.get_mut(enemy) {
                Some(Entity::Combatant(c)) => c.special = None,
                _ => unreachable!("test key must name a combatant"),
            }
        }
        assert!(swing_once(&mut sim, true), "the heavy swing starts");
        10_000 - hp_at(&sim, enemy)
    };
    let guarded = damage_on(true);
    assert!(guarded > 0, "the heavy lands on the raised guard");
    assert_eq!(
        guarded,
        damage_on(false),
        "the guard break does not reduce the heavy's damage"
    );
}

/// Spec §7: breaking the raised guard carries the guard-break stun (at
/// least [`GUARD_BREAK_FRAMES`], not the light melee hitstun) and drops
/// the guard for the full [`specials::BLOCK_GUARD_DOWN_FRAMES`] window.
#[test]
fn skeleton_samurai_guard_break_stuns_and_drops_the_guard() {
    let mut sim = sim(100);
    let sk = skeleton_def(&sim.content);
    let enemy = sim.spawn_enemy(sk, Vec2::new(60.0, 0.0));
    set_hp(&mut sim, enemy, 10_000);
    assert!(swing_once(&mut sim, true), "the heavy swing starts");
    match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => {
            assert!(
                matches!(
                    &c.fighter.action,
                    Action::Hitstun { remaining } if *remaining >= GUARD_BREAK_FRAMES
                ),
                "the guard break stuns at least GUARD_BREAK_FRAMES, got {:?}",
                c.fighter.action
            );
            assert_eq!(
                c.guard_frames,
                specials::BLOCK_GUARD_DOWN_FRAMES,
                "the broken guard drops for the full window"
            );
        }
        _ => unreachable!("test key must name a combatant"),
    }
    assert!(!guarding(&sim, enemy), "the broken guard is down");
}

/// Spec §7/§1: the 奧義 finisher heavy breaks the raised guard too — its
/// hit lands (a blocked hit would leave hp untouched) and the guard drops.
#[test]
fn skeleton_samurai_finisher_heavy_breaks_the_guard() {
    let mut sim = sim(101);
    let sk = skeleton_def(&sim.content);
    let enemy = sim.spawn_enemy(sk, Vec2::new(60.0, 0.0));
    set_hp(&mut sim, enemy, 10_000);
    sim.finisher = true; // the latch marks the next swing as the finisher
    assert!(
        swing_once(&mut sim, true),
        "the finisher heavy swing starts"
    );
    assert!(
        hp_at(&sim, enemy) < 10_000,
        "the finisher's hit lands on the raised guard"
    );
    assert!(!guarding(&sim, enemy), "the finisher breaks the guard");
}

/// Spec §7: a player ball counts as light unless it carries `heavy` or
/// `finisher` — the raised guard stops the light ball dead: no damage, no
/// combo hit, no gauge, one `Block` event — and drops.
#[test]
fn skeleton_samurai_guard_covers_light_projectiles() {
    let mut sim = sim(102);
    let sk = skeleton_def(&sim.content);
    let enemy = sim.spawn_enemy(sk, Vec2::new(300.0, 0.0));
    set_hp(&mut sim, enemy, 10_000);
    sim.spawn_projectile(Vec2::ZERO, Vec2::X, Side::Player, PROJECTILE_DAMAGE);
    for _ in 0..60 {
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert_eq!(hp_at(&sim, enemy), 10_000, "the light ball is stopped dead");
    assert_eq!(
        count_events(&sim, EventKind::Block),
        1,
        "the blocked ball pushes one Block event"
    );
    assert_eq!(sim.combo.hits(), 0, "the blocked ball gives no combo hit");
    assert_eq!(sim.special_gauge, 0.0, "the blocked ball gives no gauge");
    assert!(!guarding(&sim, enemy), "the blocked ball drops the guard");
}

/// Spec §7: the heavy ball is not light — it breaks the raised guard and
/// lands in full; nothing is blocked.
#[test]
fn skeleton_samurai_heavy_projectile_breaks_the_guard() {
    let mut sim = sim(103);
    let sk = skeleton_def(&sim.content);
    let enemy = sim.spawn_enemy(sk, Vec2::new(300.0, 0.0));
    set_hp(&mut sim, enemy, 10_000);
    sim.spawn_projectile(Vec2::ZERO, Vec2::X, Side::Player, PROJECTILE_DAMAGE);
    for (_, ent) in sim.entities.iter_mut() {
        if let Entity::Projectile(p) = ent {
            p.heavy = true;
        }
    }
    for _ in 0..60 {
        sim.step_projectiles(FIXED_DT_SEC);
    }
    assert!(
        hp_at(&sim, enemy) < 10_000,
        "the heavy ball breaks the guard and lands"
    );
    assert!(!guarding(&sim, enemy), "the broken guard drops");
    assert_eq!(
        count_events(&sim, EventKind::Block),
        0,
        "the heavy ball is not blocked"
    );
}

/// Spec §7/§6: burn ticks ignore the guard — `step_statuses` hurts through
/// it, and the guard never drops from them.
#[test]
fn skeleton_samurai_burn_hurts_through_the_guard() {
    let mut sim = sim(104);
    let sk = skeleton_def(&sim.content);
    let enemy = sim.spawn_enemy(sk, Vec2::new(60.0, 0.0));
    set_hp(&mut sim, enemy, 10_000);
    assert!(guarding(&sim, enemy), "the guard is up from spawn");
    match sim.entities.get_mut(enemy) {
        Some(Entity::Combatant(c)) => c.ignite(BURN_TICK_FRAMES * 3),
        _ => unreachable!("test key must name a combatant"),
    }
    // The burn cadence: the first tick lands after BURN_TICK_FRAMES steps.
    for _ in 0..BURN_TICK_FRAMES {
        sim.step_statuses();
    }
    assert!(
        hp_at(&sim, enemy) <= 10_000 - BURN_DAMAGE,
        "the burn tick hurts through the raised guard"
    );
    assert!(guarding(&sim, enemy), "the burn never drops the guard");
}

/// Spec §7/§6: a unit in shock or hitstun cannot block — while either
/// holds, the light hit lands on the skeleton samurai instead of being
/// stopped.
#[test]
fn skeleton_samurai_cannot_block_while_shocked_or_in_hitstun() {
    let mut sim = sim(106);
    let sk = skeleton_def(&sim.content);
    let enemy = sim.spawn_enemy(sk, Vec2::new(60.0, 0.0));
    set_hp(&mut sim, enemy, 10_000);
    assert!(guarding(&sim, enemy), "the guard is up from spawn");
    // 麻痺 shock (spec §6): the guard does not hold while the shock runs.
    match sim.entities.get_mut(enemy) {
        Some(Entity::Combatant(c)) => c.shock_frames = 10,
        _ => unreachable!("test key must name a combatant"),
    }
    assert!(!guarding(&sim, enemy), "a shocked unit cannot block");
    assert!(swing_once(&mut sim, false), "the light swing starts");
    assert!(
        hp_at(&sim, enemy) < 10_000,
        "the light hit lands on the shocked skeleton"
    );
    // Hitstun: likewise the guard does not hold while the stun runs.
    match sim.entities.get_mut(enemy) {
        Some(Entity::Combatant(c)) => {
            c.shock_frames = 0;
            c.fighter.action = Action::Hitstun { remaining: 10 };
        }
        _ => unreachable!("test key must name a combatant"),
    }
    assert!(!guarding(&sim, enemy), "a unit in hitstun cannot block");
    assert!(swing_once(&mut sim, false), "the second light swing starts");
    assert!(
        hp_at(&sim, enemy) < 10_000,
        "the light hit lands on the stunned skeleton"
    );
    assert_eq!(
        count_events(&sim, EventKind::Block),
        0,
        "neither hit was blocked"
    );
}

/// Spec §7: the render snapshot reports the guard — up from spawn, down
/// after a blocked light hit, up again after the drop window, and never up
/// for a plain enemy.
#[test]
fn skeleton_samurai_snapshot_reports_guarding() {
    let mut sim = sim(105);
    let sk = skeleton_def(&sim.content);
    sim.spawn_enemy(sk, Vec2::new(60.0, 0.0));
    let spear = spear_def(&sim.content);
    sim.spawn_enemy(spear, Vec2::new(-60.0, 0.0));
    let guarding_in_snapshot = |sim: &Sim, def: usize| -> bool {
        sim.snapshot()
            .combatants
            .iter()
            .find(|c| c.def_index == Some(def))
            .is_some_and(|c| c.guarding)
    };
    assert!(guarding_in_snapshot(&sim, sk), "the guard is up from spawn");
    assert!(
        !guarding_in_snapshot(&sim, spear),
        "a plain enemy never guards"
    );
    assert!(swing_once(&mut sim, false), "the light swing starts");
    assert!(
        !guarding_in_snapshot(&sim, sk),
        "the blocked light hit drops the guard"
    );
    for _ in 0..specials::BLOCK_GUARD_DOWN_FRAMES {
        sim.step_enemies(FIXED_DT_SEC);
    }
    assert!(
        guarding_in_snapshot(&sim, sk),
        "the guard is up again after the drop window"
    );
}

// ---------------------------------------------------------------------------
// 提燈小僧 self_destruct — spec §7: the telegraph is a fuse that drifts at
// half speed toward the player; when it burns out the spirit bursts instead
// of swinging — the player at full damage (i-frames dodge, no parry stops
// it), every other enemy at half; killed or staggered before it ends,
// nothing bursts and the fuse starts anew
// ---------------------------------------------------------------------------

/// Index of the 提燈小僧 — the self-destructing lantern spirit (spec §7).
fn chochin_def(content: &GameContent) -> usize {
    content
        .enemies
        .iter()
        .position(|e| e.id == "chochin_spirit")
        .expect("chochin_spirit must ship in the content")
}

/// True while the combatant under `key` is winding up (spec §5.1 tell).
fn telegraphing(sim: &Sim, key: EntityKey) -> bool {
    match sim.entities.get(key) {
        Some(Entity::Combatant(c)) => c.telegraphing,
        _ => unreachable!("the test key must name a combatant"),
    }
}

/// Number of soulfire drops currently on the field.
fn soulfire_drops(sim: &Sim) -> usize {
    sim.entities
        .iter()
        .filter(|(_, e)| {
            matches!(
                e,
                Entity::Drop(d) if matches!(d.payload, DropPayload::Soulfire(n) if n > 0)
            )
        })
        .count()
}

/// Spec §7: the spirit spawns at exactly its 120 px data range — the range
/// the brain sees because the fuse ends in a burst, not a swing (the
/// generic melee cap would make it close in first) — and burns its 35-frame
/// fuse drifting toward the standing player at half speed. When the fuse
/// burns out it bursts instead of swinging: the player loses the spirit's
/// 18 attack damage, exactly one `Explosion` event marks the burst at the
/// spirit's position, and the spirit dies by its own blast — gone through
/// the normal reap with its soulfire drops and its held attack token handed
/// back, exactly once. Removing the `self_destruct` tag must fail this
/// test: a generic melee unit never winds up at 120 px, never bursts, and
/// never dies to its own wind-up.
#[test]
fn the_lantern_spirit_bursts_when_its_fuse_burns_out() {
    let mut sim = sim(191);
    let lantern = chochin_def(&sim.content);
    let enemy = sim.spawn_enemy(lantern, Vec2::new(120.0, 0.0));
    let player = sim.player_key;
    let hp0 = hp_at(&sim, player);
    // Frame 1: at exactly 120 px the fuse is lit at once — the seen range
    // is the full data range, not the ~108 px swing cap.
    sim.step_enemies(FIXED_DT_SEC);
    assert!(telegraphing(&sim, enemy), "the fuse lights at 120 px");
    assert_eq!(sim.tokens.melee_held(), 1, "the fuse runs on a held token");
    // Drive the fuse out: 35 telegraph frames, then the burst fires the
    // frame the wind-up completes.
    let mut burst = None;
    for frame in 2..=60 {
        sim.step_enemies(FIXED_DT_SEC);
        if count_events(&sim, EventKind::Explosion) == 1 {
            burst = Some(frame);
            break;
        }
    }
    let burst = burst.expect("the fuse must burn out within 60 frames");
    assert!(
        burst <= 40,
        "the burst fires at the end of the 35-frame fuse, got frame {}",
        burst
    );
    // The drift: half of the spirit's ground speed over the fuse frames —
    // it ended up well inside its 120 px spawn ring, and the `Explosion`
    // event marks its position.
    let pos = pos_of(&sim, enemy);
    assert!(
        pos.x < 100.0,
        "the fuse drifts toward the player: {:?}",
        pos
    );
    let ev = sim
        .events
        .iter()
        .find(|e| e.kind == EventKind::Explosion)
        .expect("the burst pushes an Explosion event");
    assert!(
        ev.pos.distance(pos) <= 0.5,
        "the event marks the burst spot"
    );
    // The standing player eats the spirit's full 18 attack damage.
    assert_eq!(hp0 - hp_at(&sim, player), 18, "the burst carries 18 damage");
    // The spirit dies by its own blast — exactly once: further frames add
    // no second burst and no further damage.
    for _ in 0..10 {
        sim.step_enemies(FIXED_DT_SEC);
    }
    assert_eq!(
        count_events(&sim, EventKind::Explosion),
        1,
        "the burst is once"
    );
    assert_eq!(
        hp0 - hp_at(&sim, player),
        18,
        "the dead spirit hurts no more"
    );
    // The corpse is reaped through the normal path: gone, drops rolled,
    // and the token the fuse held comes back to the quota.
    sim.reap_dead();
    assert!(sim.entities.get(enemy).is_none(), "the spirit is gone");
    assert_eq!(soulfire_drops(&sim), 1, "the spirit drops its soulfire");
    assert_eq!(sim.tokens.melee_held(), 0, "the reap frees the held token");
    assert_invariants(&sim);
}

/// Spec §7: a spearman frozen 80 px off the burst line (hitstop holds him
/// still through the fuse, so the blast is the only thing that touches
/// him) takes half the spirit's damage — 9 of the 18 — and survives it;
/// the standing player near the burst centre still eats the full 18, and
/// the spirit dies by its own blast.
#[test]
fn the_burst_deals_half_damage_to_other_enemies() {
    let mut sim = sim(193);
    let lantern = chochin_def(&sim.content);
    let enemy = sim.spawn_enemy(lantern, Vec2::new(120.0, 0.0));
    let spear = spear_def(&sim.content);
    let bystander = sim.spawn_enemy(spear, Vec2::new(65.0, 80.0));
    // Freeze the spearman through the fuse: he neither acts nor moves, so
    // the ~80 px he stands off the burst line is the only distance that
    // matters — inside the 120 px radius plus his own circle.
    match sim.entities.get_mut(bystander) {
        Some(Entity::Combatant(c)) => c.hitstop.apply(90),
        _ => unreachable!("the test key must name a combatant"),
    }
    let hp0 = hp_at(&sim, bystander);
    let player_hp0 = hp_at(&sim, sim.player_key);
    let mut burst = false;
    for _ in 0..60 {
        sim.step_enemies(FIXED_DT_SEC);
        if count_events(&sim, EventKind::Explosion) == 1 {
            burst = true;
            break;
        }
    }
    assert!(burst, "the fuse must burn out within 60 frames");
    assert_eq!(
        hp0 - hp_at(&sim, bystander),
        9,
        "the burst deals half the spirit's 18 damage to other enemies"
    );
    assert!(
        sim.entities
            .get(bystander)
            .is_some_and(|e| matches!(e, Entity::Combatant(c) if c.is_alive())),
        "half of 18 leaves the 70 hp spearman standing"
    );
    assert_eq!(
        player_hp0 - hp_at(&sim, sim.player_key),
        18,
        "the player near the burst centre eats the full damage"
    );
    assert!(
        !sim.entities
            .get(enemy)
            .is_some_and(|e| matches!(e, Entity::Combatant(c) if c.is_alive())),
        "the spirit dies by its own burst"
    );
    assert_invariants(&sim);
}

/// Spec §7: the burst is not a swing — it cannot be parried. A player who
/// raises the guard on the last fuse frame still eats the full 18 damage,
/// no `Parry` event fires, and the spirit is not staggered: it dies by its
/// own blast and is reaped through the normal path.
#[test]
fn a_parrying_player_still_loses_hp_to_the_burst() {
    let mut sim = sim(197);
    let lantern = chochin_def(&sim.content);
    let enemy = sim.spawn_enemy(lantern, Vec2::new(120.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    // Drive the fuse to the frame the wind-up completes: the telegraph is
    // up until then, the burst fires on the next frame.
    for _ in 0..60 {
        sim.step_enemies(FIXED_DT_SEC);
        if !telegraphing(&sim, enemy) {
            break;
        }
    }
    assert!(!telegraphing(&sim, enemy), "the fuse must burn out");
    // The guard goes up with one frame left on the fuse.
    let p = sim.player_mut().expect("the player must exist");
    assert!(p.fighter.begin_parry(), "the player can raise the guard");
    sim.step_enemies(FIXED_DT_SEC);
    assert_eq!(
        count_events(&sim, EventKind::Explosion),
        1,
        "the burst fires"
    );
    assert_eq!(
        count_events(&sim, EventKind::Parry),
        0,
        "the burst is not parriable"
    );
    assert_eq!(
        hp0 - hp_at(&sim, sim.player_key),
        18,
        "the parry does not stop the burst"
    );
    // The spirit is not staggered — it is dead by its own blast, reaped
    // through the normal path with its drops and token.
    match sim.entities.get(enemy) {
        Some(Entity::Combatant(c)) => assert!(
            matches!(c.fighter.action, Action::Dead),
            "the burst kills the spirit outright, not staggers it"
        ),
        _ => unreachable!("the test key must name a combatant"),
    }
    sim.reap_dead();
    assert!(sim.entities.get(enemy).is_none(), "the spirit is gone");
    assert_eq!(soulfire_drops(&sim), 1, "the spirit drops its soulfire");
    assert_eq!(sim.tokens.melee_held(), 0, "the reap frees the held token");
    assert_invariants(&sim);
}

/// Spec §5.1 + §7: the dodge's i-frames cover the burst — a player who
/// rolls on the last fuse frame loses no hp, though the burst still fires
/// (the `Explosion` event is pushed) and the spirit still dies by it.
#[test]
fn the_burst_is_dodged_by_the_i_frames() {
    let mut sim = sim(199);
    let lantern = chochin_def(&sim.content);
    let enemy = sim.spawn_enemy(lantern, Vec2::new(120.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    for _ in 0..60 {
        sim.step_enemies(FIXED_DT_SEC);
        if !telegraphing(&sim, enemy) {
            break;
        }
    }
    assert!(!telegraphing(&sim, enemy), "the fuse must burn out");
    let p = sim.player_mut().expect("the player must exist");
    assert!(p.fighter.begin_dodge(), "the player can roll");
    assert!(p.fighter.is_invulnerable(), "the roll opens the i-frames");
    sim.step_enemies(FIXED_DT_SEC);
    assert_eq!(
        count_events(&sim, EventKind::Explosion),
        1,
        "the burst fires"
    );
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "the i-frames dodge the burst"
    );
    // The spirit still dies by its own blast.
    assert!(
        !sim.entities
            .get(enemy)
            .is_some_and(|e| matches!(e, Entity::Combatant(c) if c.is_alive())),
        "the spirit dies by its own burst"
    );
    sim.reap_dead();
    assert!(sim.entities.get(enemy).is_none(), "the spirit is gone");
    assert_eq!(soulfire_drops(&sim), 1, "the spirit drops its soulfire");
    assert_invariants(&sim);
}

/// Spec §7: a spirit killed before its fuse burns out bursts nothing — no
/// `Explosion` event ever, no damage to anyone — and its corpse is reaped
/// through the normal path: drops roll, the held token comes back.
#[test]
fn killing_the_lantern_spirit_during_its_fuse_bursts_nothing() {
    let mut sim = sim(211);
    let lantern = chochin_def(&sim.content);
    let enemy = sim.spawn_enemy(lantern, Vec2::new(120.0, 0.0));
    // Burn the fuse for a few frames — the wind-up is live, the token held.
    for _ in 0..5 {
        sim.step_enemies(FIXED_DT_SEC);
    }
    assert!(telegraphing(&sim, enemy), "the fuse is burning");
    assert_eq!(sim.tokens.melee_held(), 1, "the fuse runs on a held token");
    // The player's light swing finishes the spirit mid-fuse.
    set_hp(&mut sim, enemy, 1);
    assert!(swing_once(&mut sim, false), "the light swing starts");
    assert!(
        !sim.entities
            .get(enemy)
            .is_some_and(|e| matches!(e, Entity::Combatant(c) if c.is_alive())),
        "the spirit dies before the fuse ends"
    );
    // The fuse would have burned out around frame 37 — step well past it:
    // nothing bursts and nobody is hurt.
    let hp0 = hp_at(&sim, sim.player_key);
    for _ in 0..60 {
        sim.step_enemies(FIXED_DT_SEC);
        assert_eq!(
            count_events(&sim, EventKind::Explosion),
            0,
            "a dead spirit bursts nothing"
        );
        assert_eq!(
            hp_at(&sim, sim.player_key),
            hp0,
            "the dead spirit hurts no one"
        );
    }
    sim.reap_dead();
    assert!(sim.entities.get(enemy).is_none(), "the corpse is reaped");
    assert_eq!(soulfire_drops(&sim), 1, "the kill drops normally");
    assert_eq!(sim.tokens.melee_held(), 0, "the reap frees the held token");
    assert_invariants(&sim);
}

/// Spec §7 + the token invariant: hitstun during the fuse cancels the
/// burst — the stun drops the token, nothing explodes while the spirit is
/// staggered — and the fuse starts anew once the stun ends, still ending in
/// the burst exactly once, with the token handed back through the reap.
#[test]
fn hitstun_during_the_fuse_cancels_the_burst_and_relights_it() {
    let mut sim = sim(223);
    let lantern = chochin_def(&sim.content);
    let enemy = sim.spawn_enemy(lantern, Vec2::new(120.0, 0.0));
    // Frame 1: the fuse is lit on its token.
    sim.step_enemies(FIXED_DT_SEC);
    assert!(telegraphing(&sim, enemy), "the fuse is burning");
    assert_eq!(sim.tokens.melee_held(), 1, "the fuse runs on a held token");
    // The player's light swing staggers the spirit mid-fuse (its 45 hp
    // survives the katana's 18): the stun drops the token and cancels the
    // burst — the wind-up never completes.
    assert!(swing_once(&mut sim, false), "the light swing starts");
    let hp0 = hp_at(&sim, sim.player_key);
    let mut freed = false;
    for _ in 0..10 {
        sim.step_enemies(FIXED_DT_SEC);
        if sim.tokens.melee_held() == 0 {
            freed = true;
            break;
        }
    }
    assert!(freed, "the stun must free the lantern's attack token");
    // Staggered, the spirit does not burst — and does not hurt the player —
    // for the rest of the stun (18 frames, minus the frozen ones).
    for _ in 0..14 {
        sim.step_enemies(FIXED_DT_SEC);
        assert_eq!(
            count_events(&sim, EventKind::Explosion),
            0,
            "a staggered spirit does not burst"
        );
        assert_eq!(
            hp_at(&sim, sim.player_key),
            hp0,
            "the cancelled fuse hurts no one"
        );
    }
    // The stun ends; the fuse relights from scratch — the spirit re-acquires
    // a token and winds up anew — and still ends in the burst, exactly once.
    // The knockback may have thrown it out of range, so the relight may be
    // preceded by a short re-approach.
    let mut relit = false;
    let mut burst = false;
    for _ in 0..200 {
        sim.step_enemies(FIXED_DT_SEC);
        if telegraphing(&sim, enemy) {
            relit = true;
        }
        if count_events(&sim, EventKind::Explosion) == 1 {
            burst = true;
            break;
        }
    }
    assert!(relit, "the fuse must start anew after the stun");
    assert!(burst, "the relit fuse must still end in the burst");
    assert_eq!(
        hp0 - hp_at(&sim, sim.player_key),
        18,
        "the burst carries 18 damage"
    );
    sim.reap_dead();
    assert!(sim.entities.get(enemy).is_none(), "the spirit is gone");
    assert_eq!(soulfire_drops(&sim), 1, "the spirit drops its soulfire");
    assert_eq!(sim.tokens.melee_held(), 0, "the reap frees the held token");
    assert_invariants(&sim);
}

/// Spec §5.3 + §7: a room whose only enemies are lantern spirits counts as
/// cleared when their own bursts kill them — `update_waves` sees zero
/// living enemies, starts the clear countdown, and the room progresses (the
/// shrine opens or the wave advances) with the player alive through both
/// 18-damage bursts.
#[test]
fn a_room_of_only_lanterns_counts_as_cleared() {
    let mut sim = sim(227);
    let lantern = chochin_def(&sim.content);
    // Mark the room spawned up front: the two lanterns ARE the wave — a
    // first tick with nothing spawned would draw the real act-1 wave into
    // the field instead.
    sim.wave.mark_spawned();
    let a = sim.spawn_enemy(lantern, Vec2::new(100.0, 0.0));
    let b = sim.spawn_enemy(lantern, Vec2::new(-100.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    let mut bursts = 0;
    let mut cleared = false;
    let mut progressed = false;
    for _ in 0..300 {
        sim.tick(&PlayerInput::none());
        bursts += count_events(&sim, EventKind::Explosion);
        if !cleared && sim.living_enemies() == 0 {
            // The burst tick: both lanterns died by their own blasts and
            // were reaped the same tick — update_waves must count the room
            // cleared and start the breather.
            assert_eq!(bursts, 2, "both lanterns burst");
            assert!(sim.wave_delay > 0, "the cleared room starts its countdown");
            cleared = true;
        }
        if sim.shrine.is_some() || !sim.wave.is_spawned() || sim.wave.wave_index != 0 {
            progressed = true;
            break;
        }
    }
    assert!(cleared, "the lantern-only room must clear");
    assert_eq!(bursts, 2, "exactly one burst per lantern");
    assert!(progressed, "the cleared room must progress");
    assert!(
        sim.entities.get(a).is_none() && sim.entities.get(b).is_none(),
        "both lanterns are reaped"
    );
    let p = sim.player().expect("the player must exist");
    assert_eq!(
        p.hp,
        hp0 - 36,
        "two 18-damage bursts leave the player at 64"
    );
    assert!(p.is_alive(), "the player survives the double burst");
    assert!(!sim.run_over, "the run continues after the cleared room");
    assert_invariants(&sim);
}

// ---------------------------------------------------------------------------
// First three enemy specials — safety soak (spec §7 specials under §9 rules)
// ---------------------------------------------------------------------------

/// Soak length of the specials fuzz — this task's number, not from the manual.
const SPECIALS_FUZZ_FRAMES: u32 = 5_000;
/// Death deadline for an idle player: 3 minutes of game time at 60 Hz. No
/// slow-mo can occur without input, so frames are game time. This task's
/// number, not from the manual.
const IDLE_DEATH_BUDGET_FRAMES: u32 = 3 * 60 * 60;
/// "No later than wave 3" of act 1 (`wave_index` is 0-based). This task's
/// bound, not from the manual.
const IDLE_DEATH_LAST_WAVE: usize = 2;

/// The first three enemy specials — the spearman's thrust, the gunner's aimed
/// shot and the ninja's teleport backstab (spec §7) — must hold the §9 safety
/// rules through 5 000 frames of seeded random play with two of each on the
/// field: the siege quota never exceeds (≤ 2 melee + 1 ranged attackers),
/// nobody leaves the arena, no coordinate goes NaN — and clearing the field
/// hands every token back.
#[test]
fn the_first_three_specials_soak_is_clean() {
    let mut sim = sim(0x5EED_0001);
    let spear = spear_def(&sim.content);
    let gunner = gunner_def(&sim.content);
    let ninja = ninja_def(&sim.content);
    // Two of each special; the keys let dead enemies be respawned per frame.
    let defs = [spear, spear, gunner, gunner, ninja, ninja];
    let mut keys = Vec::with_capacity(defs.len());
    for (i, &def) in defs.iter().enumerate() {
        let a = i as f32 * (std::f32::consts::TAU / defs.len() as f32);
        keys.push(sim.spawn_enemy(def, Vec2::new(a.cos(), a.sin()) * 150.0));
    }
    // Separate RNG so the fuzz stream is independent of the sim's own.
    let mut rng = ChaCha8Rng::seed_from_u64(0xF00D);

    for frame in 0..SPECIALS_FUZZ_FRAMES {
        god_mode(&mut sim);
        // Keep the field populated: every dead special is spawned again.
        for (i, &def) in defs.iter().enumerate() {
            let alive = sim
                .entities
                .get(keys[i])
                .is_some_and(|e| matches!(e, Entity::Combatant(c) if c.is_alive()));
            if !alive {
                let a = rng.random_range(0.0f32..std::f32::consts::TAU);
                keys[i] = sim.spawn_enemy(def, Vec2::new(a.cos(), a.sin()) * 150.0);
            }
        }
        let input = random_input(&mut rng);
        sim.tick(&input);
        assert_invariants(&sim);
        assert!(
            sim.tokens.melee_held() <= ATTACK_TOKEN_MELEE_MAX,
            "frame {frame}: melee attackers exceeded the quota of {} (held {})",
            ATTACK_TOKEN_MELEE_MAX,
            sim.tokens.melee_held()
        );
        assert!(
            sim.tokens.ranged_held() <= ATTACK_TOKEN_RANGED_MAX,
            "frame {frame}: ranged attackers exceeded the quota of {} (held {})",
            ATTACK_TOKEN_RANGED_MAX,
            sim.tokens.ranged_held()
        );
    }

    // Clear the field: kill every enemy, step once — every token must come
    // back, so no death may leak the token its brain held.
    god_mode(&mut sim);
    let enemies: Vec<EntityKey> = sim
        .entities
        .iter()
        .filter(|(_, e)| matches!(e, Entity::Combatant(c) if c.side == Side::Enemy))
        .map(|(k, _)| k)
        .collect();
    assert!(
        !enemies.is_empty(),
        "the soak must leave enemies on the field to clear"
    );
    for key in enemies {
        if let Some(Entity::Combatant(c)) = sim.entities.get_mut(key) {
            c.hurt(c.hp);
        }
    }
    sim.tick(&PlayerInput::none());
    assert!(
        sim.tokens.is_free(),
        "clearing the field must return every attack token"
    );
}

/// All six regular enemy specials at once — the spearman's thrust, the
/// gunner's aimed shot, the ninja's teleport backstab, the skeleton
/// samurai's guard, the monk's windmill sweep and two lantern spirits'
/// self-destruct (spec §7) — must hold the §9 safety rules through
/// 5 000 frames of seeded random play with one of each on the field (two
/// lanterns): the siege quota never exceeds (≤ 2 melee + 1 ranged
/// attackers), nobody leaves the arena, no coordinate goes NaN. The feed is
/// per-tick, so the specials are counted across the run: it must contain at
/// least one Explosion, one Block and one Teleport — the specials really
/// happened. Clearing the field at the end hands every token back.
#[test]
fn all_six_specials_soak_is_clean() {
    let mut sim = sim(0x5EED_0002);
    let spear = spear_def(&sim.content);
    let gunner = gunner_def(&sim.content);
    let ninja = ninja_def(&sim.content);
    let skeleton = skeleton_def(&sim.content);
    let monk = monk_def(&sim.content);
    let chochin = chochin_def(&sim.content);
    // One each of the six specials; two lantern spirits. The keys let dead
    // enemies be respawned per frame.
    let defs = [spear, gunner, ninja, skeleton, monk, chochin, chochin];
    let mut keys = Vec::with_capacity(defs.len());
    for (i, &def) in defs.iter().enumerate() {
        let a = i as f32 * (std::f32::consts::TAU / defs.len() as f32);
        keys.push(sim.spawn_enemy(def, Vec2::new(a.cos(), a.sin()) * 150.0));
    }
    // Separate RNG so the fuzz stream is independent of the sim's own.
    let mut rng = ChaCha8Rng::seed_from_u64(0xF00D_0002);
    // Per-tick feed tallies for the run (the feed itself is cleared each tick).
    let mut bursts = 0u32;
    let mut blocks = 0u32;
    let mut teleports = 0u32;

    for frame in 0..SPECIALS_FUZZ_FRAMES {
        god_mode(&mut sim);
        // Keep the field populated: every dead special is spawned again.
        for (i, &def) in defs.iter().enumerate() {
            let alive = sim
                .entities
                .get(keys[i])
                .is_some_and(|e| matches!(e, Entity::Combatant(c) if c.is_alive()));
            if !alive {
                let a = rng.random_range(0.0f32..std::f32::consts::TAU);
                keys[i] = sim.spawn_enemy(def, Vec2::new(a.cos(), a.sin()) * 150.0);
            }
        }
        let input = random_input(&mut rng);
        sim.tick(&input);
        bursts += count_events(&sim, EventKind::Explosion) as u32;
        blocks += count_events(&sim, EventKind::Block) as u32;
        teleports += count_events(&sim, EventKind::Teleport) as u32;
        assert_invariants(&sim);
        assert!(
            sim.tokens.melee_held() <= ATTACK_TOKEN_MELEE_MAX,
            "frame {frame}: melee attackers exceeded the quota of {} (held {})",
            ATTACK_TOKEN_MELEE_MAX,
            sim.tokens.melee_held()
        );
        assert!(
            sim.tokens.ranged_held() <= ATTACK_TOKEN_RANGED_MAX,
            "frame {frame}: ranged attackers exceeded the quota of {} (held {})",
            ATTACK_TOKEN_RANGED_MAX,
            sim.tokens.ranged_held()
        );
    }

    // The specials really happened: a lantern burst, a stopped light hit,
    // a ninja reappearing behind the player.
    assert!(
        bursts > 0,
        "the soak must contain at least one Explosion (self_destruct)"
    );
    assert!(
        blocks > 0,
        "the soak must contain at least one Block (block_first)"
    );
    assert!(
        teleports > 0,
        "the soak must contain at least one Teleport (teleport_backstab)"
    );

    // Clear the field: kill every enemy, step once — every token must come
    // back, so no death may leak the token its brain held.
    god_mode(&mut sim);
    let enemies: Vec<EntityKey> = sim
        .entities
        .iter()
        .filter(|(_, e)| matches!(e, Entity::Combatant(c) if c.side == Side::Enemy))
        .map(|(k, _)| k)
        .collect();
    assert!(
        !enemies.is_empty(),
        "the soak must leave enemies on the field to clear"
    );
    for key in enemies {
        if let Some(Entity::Combatant(c)) = sim.entities.get_mut(key) {
            c.hurt(c.hp);
        }
    }
    sim.tick(&PlayerInput::none());
    assert!(
        sim.tokens.is_free(),
        "clearing the field must return every attack token"
    );
}

/// Three crow tengu at once (spec §7) — the dive's feather pair, the dive
/// flight, the hover and the siege quota — must hold the §9 safety rules
/// through 5 000 frames of seeded random play: nobody leaves the arena, no
/// coordinate goes NaN, the quota never exceeds (≤ 2 melee + 1 ranged
/// attackers). The feathers really fly: at least one frame sees a feather in
/// the air. Clearing the field at the end hands every token back.
#[test]
fn three_crow_tengu_soak_is_clean() {
    let mut sim = sim(0x5EED_0003);
    let tengu = tengu_def(&sim.content);
    // Three diving crows; the keys let dead enemies be respawned per frame.
    let defs = [tengu, tengu, tengu];
    let mut keys = Vec::with_capacity(defs.len());
    for (i, &def) in defs.iter().enumerate() {
        let a = i as f32 * (std::f32::consts::TAU / defs.len() as f32);
        keys.push(sim.spawn_enemy(def, Vec2::new(a.cos(), a.sin()) * 150.0));
    }
    // Separate RNG so the fuzz stream is independent of the sim's own.
    let mut rng = ChaCha8Rng::seed_from_u64(0xF00D_0003);
    // Per-frame tally for the run: a feather in the air at least once.
    let mut feathers_seen = false;

    for frame in 0..SPECIALS_FUZZ_FRAMES {
        god_mode(&mut sim);
        // Keep the field populated: every dead tengu is spawned again.
        for (i, &def) in defs.iter().enumerate() {
            let alive = sim
                .entities
                .get(keys[i])
                .is_some_and(|e| matches!(e, Entity::Combatant(c) if c.is_alive()));
            if !alive {
                let a = rng.random_range(0.0f32..std::f32::consts::TAU);
                keys[i] = sim.spawn_enemy(def, Vec2::new(a.cos(), a.sin()) * 150.0);
            }
        }
        let input = random_input(&mut rng);
        sim.tick(&input);
        feathers_seen |= sim.entities.iter().any(|(_, e)| {
            matches!(
                e,
                Entity::Projectile(p) if p.kind == ProjectileKind::Feather
            )
        });
        assert_invariants(&sim);
        assert!(
            sim.tokens.melee_held() <= ATTACK_TOKEN_MELEE_MAX,
            "frame {frame}: melee attackers exceeded the quota of {} (held {})",
            ATTACK_TOKEN_MELEE_MAX,
            sim.tokens.melee_held()
        );
        assert!(
            sim.tokens.ranged_held() <= ATTACK_TOKEN_RANGED_MAX,
            "frame {frame}: ranged attackers exceeded the quota of {} (held {})",
            ATTACK_TOKEN_RANGED_MAX,
            sim.tokens.ranged_held()
        );
    }

    // The feathers really fly: the dive's pair was in the air at least once.
    assert!(
        feathers_seen,
        "the soak must see at least one feather blade in the air (dive_kick)"
    );

    // Clear the field: kill every enemy, step once — every token must come
    // back, so no death may leak the token its brain held.
    god_mode(&mut sim);
    let enemies: Vec<EntityKey> = sim
        .entities
        .iter()
        .filter(|(_, e)| matches!(e, Entity::Combatant(c) if c.side == Side::Enemy))
        .map(|(k, _)| k)
        .collect();
    assert!(
        !enemies.is_empty(),
        "the soak must leave enemies on the field to clear"
    );
    for key in enemies {
        if let Some(Entity::Combatant(c)) = sim.entities.get_mut(key) {
            c.hurt(c.hp);
        }
    }
    sim.tick(&PlayerInput::none());
    assert!(
        sim.tokens.is_free(),
        "clearing the field must return every attack token"
    );
}

/// A real act 1 run through the public tick with `PlayerInput::none()`: a
/// player who only stands still must be dead within 3 minutes of game time
/// (10 800 frames at 60 Hz) and no later than wave 3 of act 1. The death
/// frame is printed on failure — the numbers are never tuned to pass.
#[test]
fn an_idle_player_dies_in_act_one() {
    let mut sim = sim(7);
    let mut death: Option<(u32, usize, usize)> = None; // (frame, act, wave)
    for _ in 0..IDLE_DEATH_BUDGET_FRAMES {
        sim.tick(&PlayerInput::none());
        if sim.player_dead {
            death = Some((sim.frame, sim.wave.act_index, sim.wave.wave_index));
            break;
        }
    }
    let Some((frame, act, wave)) = death else {
        panic!(
            "an idle player must die within {IDLE_DEATH_BUDGET_FRAMES} frames \
             (3 min at 60 Hz); survived the whole budget (act {} wave {})",
            sim.wave.act_index, sim.wave.wave_index
        );
    };
    assert_eq!(
        act, 0,
        "the idle player must die in act 1 (death frame {frame}, died in act {act})"
    );
    assert!(
        wave <= IDLE_DEATH_LAST_WAVE,
        "the idle player must die no later than wave {IDLE_DEATH_LAST_WAVE} \
         (death frame {frame}, died on wave {wave})"
    );
}

// ---------------------------------------------------------------------------
// Spec §7: 雪女 `ice_zone_and_spikes` — the slowing ice field
// ---------------------------------------------------------------------------

/// The first ice field in the sim, if any.
fn first_ice_field(sim: &Sim) -> Option<Zone> {
    sim.entities.iter().find_map(|(_, ent)| match ent {
        Entity::Zone(z) if z.kind == ZoneKind::IceField => Some(z.clone()),
        _ => None,
    })
}

/// Spawn an enemy ice field `ahead_px` along +X of the player's start (the
/// origin) and warm it up: delay 0 activates on the first `step_zones`
/// pass, mirroring the spawn tick of the real cast (the zone is dealt in
/// `step_enemies`, after the player has already stepped).
fn spawn_ice_field_ahead(sim: &mut Sim, ahead_px: f32) {
    sim.spawn_zone(
        ZoneKind::IceField,
        Vec2::new(ahead_px, 0.0),
        specials::ICE_FIELD_RADIUS_PX,
        specials::ICE_FIELD_DELAY_FRAMES,
        specials::ICE_FIELD_LIFE_FRAMES,
        0,
        0,
        Side::Enemy,
    );
    sim.step_zones(FIXED_DT_SEC);
}

/// One measurement frame: buffer the input, step the player, then the
/// zones — the tick's order for the two systems under test, with no wave
/// spawning or enemy interference.
fn step_once(sim: &mut Sim, input: &PlayerInput) {
    sim.frame += 1;
    sim.buffer_input(input);
    sim.step_player(input, FIXED_DT_SEC);
    sim.step_zones(FIXED_DT_SEC);
}

/// Walk `frames` frames along +X from the start and return the distance
/// covered.
fn walk_distance(sim: &mut Sim, frames: u32) -> f32 {
    let start = sim.player_pos();
    let input = PlayerInput {
        move_dir: Vec2::X,
        ..PlayerInput::none()
    };
    for _ in 0..frames {
        step_once(sim, &input);
    }
    sim.player_pos().distance(start)
}

/// Press dodge along +X once, then idle past the burst, and return the
/// distance the dodge carried the player (the 12-frame burst at the dodge
/// speed).
fn dodge_distance(sim: &mut Sim) -> f32 {
    let start = sim.player_pos();
    let press = PlayerInput {
        move_dir: Vec2::X,
        dodge: true,
        ..PlayerInput::none()
    };
    step_once(sim, &press);
    let idle = PlayerInput::none();
    for _ in 0..30 {
        step_once(sim, &idle);
    }
    sim.player_pos().distance(start)
}

/// Spec §7 雪女: the wind-up ends in an ice field cast at the player's
/// position — not the generic ball — and the snapshot labels it. This is
/// the shipped-content test: strip `ice_zone_and_spikes` from the 雪女 in
/// `enemies.ron` and it fails (a tagless snow woman shoots the ball and
/// casts nothing).
#[test]
fn yuki_onna_casts_the_ice_field_at_the_player() {
    let mut sim = sim(11);
    sim.spawn_enemy(yuki_def(&sim.content), Vec2::new(200.0, 0.0));
    let player_pos = sim.player_pos();
    let mut cast: Option<Zone> = None;
    for _ in 0..120 {
        sim.tick(&PlayerInput::none());
        if let Some(z) = first_ice_field(&sim) {
            cast = Some(z);
            break;
        }
    }
    let zone = match cast {
        Some(z) => z,
        None => panic!("the snow woman must cast an ice field within 120 frames"),
    };
    assert!(
        zone.pos_xy.distance(player_pos) < 1e-3,
        "the field must land where the player stands: {:?} vs {:?}",
        zone.pos_xy,
        player_pos
    );
    assert_eq!(zone.radius_px, specials::ICE_FIELD_RADIUS_PX);
    assert_eq!(zone.owner, Side::Enemy);
    assert_eq!(zone.damage, 0, "the field deals no damage");
    // The snapshot label carries the new kind (spec §7, item 3).
    let snap = sim.snapshot();
    assert!(
        snap.zones.iter().any(|z| z.kind == ZoneLabel::IceField),
        "the zone snapshot must label the ice field"
    );
    assert_invariants(&sim);
}

/// Spec §7 雪女: walking inside an active enemy ice field covers 55% (ours)
/// of the outside distance over the same 30 frames. The field is spawned
/// directly (the in-crate seam) so the geometry is exact: its centre sits
/// 65 px ahead of the player's start, so the centre stays inside the
/// 130 px radius for the whole walk outside (140 px) and inside (77 px).
#[test]
fn ice_field_slows_the_walk_to_55_percent() {
    let mut outside = sim(11);
    let d_out = walk_distance(&mut outside, 30);

    let mut inside = sim(11);
    spawn_ice_field_ahead(&mut inside, 65.0);
    let d_in = walk_distance(&mut inside, 30);

    assert!(d_out > 0.0, "the baseline walk must move: {d_out}");
    assert!(
        (d_in / d_out - specials::ICE_FIELD_SPEED_FACTOR).abs() < 1e-3,
        "walking inside the field must run at 55% of full: {d_in} of {d_out}"
    );
}

/// Spec §7 雪女: a dodge inside an active enemy ice field covers 55% (ours)
/// of the outside distance — the dodge burst is slowed like the walk;
/// attacks are not slowed. The field centre sits 64 px ahead, so the
/// centre stays inside the radius for the whole 128 px outside burst and
/// the 70 px inside burst.
#[test]
fn ice_field_slows_the_dodge_to_55_percent() {
    let mut outside = sim(11);
    let d_out = dodge_distance(&mut outside);

    let mut inside = sim(11);
    spawn_ice_field_ahead(&mut inside, 64.0);
    let d_in = dodge_distance(&mut inside);

    assert!(d_out > 0.0, "the baseline dodge must move: {d_out}");
    assert!(
        (d_in / d_out - specials::ICE_FIELD_SPEED_FACTOR).abs() < 1e-3,
        "dodging inside the field must run at 55% of full: {d_in} of {d_out}"
    );
}

/// Spec §7 雪女: once the field has expired the player runs at full speed
/// again — the slow ends with the field, nothing latches.
#[test]
fn ice_field_speed_returns_after_expiry() {
    let mut plain = sim(11);
    let d_out = walk_distance(&mut plain, 30);

    let mut sim = sim(11);
    sim.spawn_zone(
        ZoneKind::IceField,
        Vec2::new(65.0, 0.0),
        specials::ICE_FIELD_RADIUS_PX,
        specials::ICE_FIELD_DELAY_FRAMES,
        specials::ICE_FIELD_LIFE_FRAMES,
        0,
        0,
        Side::Enemy,
    );
    // The field lives 180 active frames (ours): step past its expiry.
    for _ in 0..(specials::ICE_FIELD_LIFE_FRAMES as u32 + 10) {
        sim.step_zones(FIXED_DT_SEC);
    }
    assert!(
        first_ice_field(&sim).is_none(),
        "the field must be gone after its life"
    );
    let d = walk_distance(&mut sim, 30);
    assert!(
        (d - d_out).abs() < 1e-3,
        "full speed after the field expires: {d} vs the no-field baseline {d_out}"
    );
}

/// Spec §7 雪女: at most two ice fields are alive across all snow women —
/// a further cast while two are alive lands nothing (ours). 600 frames
/// covers several cast cycles (~68 frames each) with 181-frame field life,
/// so an uncapped snow woman would show three alive fields.
#[test]
fn yuki_onna_never_has_more_than_two_ice_fields() {
    let mut sim = sim(11);
    sim.spawn_enemy(yuki_def(&sim.content), Vec2::new(200.0, 0.0));
    let mut max_alive = 0;
    for _ in 0..600 {
        sim.tick(&PlayerInput::none());
        let alive = sim
            .entities
            .iter()
            .filter(|(_, ent)| matches!(ent, Entity::Zone(z) if z.kind == ZoneKind::IceField))
            .count();
        max_alive = max_alive.max(alive);
        assert!(
            alive <= specials::ICE_FIELD_MAX_ALIVE,
            "the cap leaked: {alive} ice fields alive"
        );
    }
    assert_eq!(
        max_alive,
        specials::ICE_FIELD_MAX_ALIVE,
        "the snow woman must cast at least twice for the cap to mean anything"
    );
}

/// Spec §7 雪女: the cast replaces the generic ball — no enemy projectile
/// ever leaves the snow woman. 120 frames covers the first cast (~frame
/// 31); a ball fired instead of a field would appear on that frame.
#[test]
fn yuki_onna_fires_no_ball() {
    let mut sim = sim(11);
    sim.spawn_enemy(yuki_def(&sim.content), Vec2::new(200.0, 0.0));
    for _ in 0..120 {
        sim.tick(&PlayerInput::none());
        assert!(
            sim.entities
                .iter()
                .all(|(_, ent)| !matches!(ent, Entity::Projectile(p) if p.side == Side::Enemy)),
            "the snow woman must cast the field, not the ball"
        );
    }
}

/// Every Icicle zone alive in the sim, as `(key, zone)` — the placed
/// icicles of the 雪女's rain (spec §7).
fn icicles(sim: &Sim) -> Vec<(EntityKey, Zone)> {
    sim.entities
        .iter()
        .filter_map(|(key, ent)| match ent {
            Entity::Zone(z) if z.kind == ZoneKind::Icicle => Some((key, z.clone())),
            _ => None,
        })
        .collect()
}

/// One frame of the combat systems under test, in the tick's order —
/// buffer the input, step the player, the enemies, then the zones. No
/// wave spawning, pushbox, projectile or melee passes: the rain's
/// geometry and timings must be exact.
fn step_combat_once(sim: &mut Sim, input: &PlayerInput) {
    sim.frame += 1;
    sim.buffer_input(input);
    sim.step_player(input, FIXED_DT_SEC);
    sim.step_enemies(FIXED_DT_SEC);
    sim.step_zones(FIXED_DT_SEC);
}

/// Spec §7 雪女: the wind-up ends in three icicles (manual) — the rain
/// drips one icicle every 12 frames (ours), the first falling with the
/// cast, each at the player's position at the moment of its drop. The
/// player is moved between the drops so the per-frame capture is proven,
/// not just "the cast position"; the ranged token is held until the third
/// icicle is placed.
#[test]
fn yuki_onna_drops_three_icicles_twelve_frames_apart() {
    let mut sim = sim(11);
    sim.spawn_enemy(yuki_def(&sim.content), Vec2::new(200.0, 0.0));
    let start = sim.player_pos();
    let mut seen: Vec<EntityKey> = Vec::new();
    let mut drops: Vec<(u32, Zone)> = Vec::new();
    for _ in 0..80 {
        step_combat_once(&mut sim, &PlayerInput::none());
        for (key, z) in icicles(&sim) {
            if !seen.contains(&key) {
                seen.push(key);
                drops.push((sim.frame, z));
            }
        }
        // Move the player between the drops — 6 frames after the first
        // and 6 frames after the second — so every icicle must carry the
        // position of its own drop frame.
        if let Some(first) = drops.first() {
            match sim.frame - first.0 {
                6 => {
                    sim.player_mut().expect("player").body.pos_xy =
                        Vec2::new(start.x + 80.0, start.y);
                }
                18 => {
                    sim.player_mut().expect("player").body.pos_xy =
                        Vec2::new(start.x, start.y + 80.0);
                }
                _ => {}
            }
        }
        if seen.len() == 2 {
            assert_eq!(
                sim.tokens.ranged_held(),
                1,
                "the ranged token is held until the third icicle is placed"
            );
        }
        if drops.len() == 3 {
            break;
        }
    }
    assert_eq!(drops.len(), 3, "the rain must place three icicles");
    assert_eq!(
        drops[1].0 - drops[0].0,
        u32::from(specials::ICICLE_DROP_SPACING_FRAMES),
        "the second icicle falls 12 frames after the first"
    );
    assert_eq!(
        drops[2].0 - drops[1].0,
        u32::from(specials::ICICLE_DROP_SPACING_FRAMES),
        "the third icicle falls 12 frames after the second"
    );
    assert!(
        drops[0].1.pos_xy.distance(start) < 1e-3,
        "the first icicle falls at the player's position: {:?} vs {:?}",
        drops[0].1.pos_xy,
        start
    );
    let second = Vec2::new(start.x + 80.0, start.y);
    assert!(
        drops[1].1.pos_xy.distance(second) < 1e-3,
        "the second icicle falls at the player's position of its frame: {:?} vs {:?}",
        drops[1].1.pos_xy,
        second
    );
    let third = Vec2::new(start.x, start.y + 80.0);
    assert!(
        drops[2].1.pos_xy.distance(third) < 1e-3,
        "the third icicle falls at the player's position of its frame: {:?} vs {:?}",
        drops[2].1.pos_xy,
        third
    );
    let zone = &drops[0].1;
    assert_eq!(zone.radius_px, specials::ICICLE_RADIUS_PX);
    assert_eq!(zone.delay_frames, specials::ICICLE_DELAY_FRAMES);
    assert_eq!(zone.life_frames, specials::ICICLE_LIFE_FRAMES);
    assert_eq!(zone.damage, specials::ICICLE_DAMAGE);
    assert_eq!(zone.owner, Side::Enemy);
    assert_eq!(
        zone.tick_every, 0,
        "the icicle deals its damage exactly once"
    );
    // The snapshot label carries the new kind (spec §7).
    let snap = sim.snapshot();
    assert!(
        snap.zones.iter().any(|z| z.kind == ZoneLabel::Icicle),
        "the zone snapshot must label the icicle"
    );
    assert_invariants(&sim);
}

/// Spec §7 雪女: a player who stands still is struck by every icicle —
/// 12 hp (ours) each, dealt once per icicle. The snow woman is killed
/// once the third icicle is placed: the placed icicles still fall (they
/// are zones now, not hers), and no second cast can muddy the count.
#[test]
fn a_still_player_loses_twelve_hp_per_icicle() {
    let mut sim = sim(11);
    let yuki = sim.spawn_enemy(yuki_def(&sim.content), Vec2::new(200.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    let mut seen: Vec<EntityKey> = Vec::new();
    let mut third: Option<u32> = None;
    for _ in 0..120 {
        step_combat_once(&mut sim, &PlayerInput::none());
        for (key, _) in icicles(&sim) {
            if !seen.contains(&key) {
                seen.push(key);
            }
        }
        if seen.len() == 3 && third.is_none() {
            third = Some(sim.frame);
            // The rain is placed: the caster steps out — the icicles are
            // zones now and still fall.
            set_hp(&mut sim, yuki, 0);
        }
        if let Some(t) = third {
            // Past the third icicle's activation, plus a few frames: the
            // icicle must deal its damage once, not every active frame.
            if sim.frame >= t + u32::from(specials::ICICLE_DELAY_FRAMES) + 6 {
                break;
            }
        }
    }
    assert_eq!(seen.len(), 3, "the rain must place three icicles");
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0 - 3 * specials::ICICLE_DAMAGE,
        "a still player loses 12 hp per icicle, once each"
    );
    assert_invariants(&sim);
}

/// Spec §7 雪女: a player who keeps walking is not hit — the icicles warn
/// for 36 frames (ours) and a walker covers far more than the 50 px
/// radius (ours) in that time, even inside the ice field's 55% (ours)
/// slow. The field is cast at the player's position, so the walk runs
/// through it; the hp must stay full past every activation frame.
#[test]
fn a_walking_player_is_not_hit_by_the_icicles() {
    let mut sim = sim(11);
    sim.spawn_enemy(yuki_def(&sim.content), Vec2::new(200.0, 0.0));
    let start = sim.player_pos();
    let hp0 = hp_at(&sim, sim.player_key);
    let input = PlayerInput {
        move_dir: Vec2::NEG_X,
        ..PlayerInput::none()
    };
    let mut seen: Vec<EntityKey> = Vec::new();
    let mut last: Option<u32> = None;
    for _ in 0..120 {
        step_combat_once(&mut sim, &input);
        for (key, _) in icicles(&sim) {
            if !seen.contains(&key) {
                seen.push(key);
                last = Some(sim.frame);
            }
        }
        if seen.len() == 3
            && last.is_some_and(|t| sim.frame >= t + u32::from(specials::ICICLE_DELAY_FRAMES) + 2)
        {
            break;
        }
    }
    assert_eq!(seen.len(), 3, "the rain must place three icicles to dodge");
    assert!(
        first_ice_field(&sim).is_some(),
        "the cast must also drop the field the walk runs through"
    );
    assert!(
        sim.player_pos().distance(start) > specials::ICICLE_RADIUS_PX,
        "the player must actually walk out of the strike radius"
    );
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "a walking player outruns every icicle — even slowed to 55% inside the field"
    );
    assert_invariants(&sim);
}

/// Spec §7 雪女: hitstun after the first icicle stops the rest — no second
/// or third drop — and frees the held ranged token; the placed icicle
/// still falls and still strikes the standing player.
#[test]
fn stun_after_the_first_icicle_stops_the_rain_and_frees_the_token() {
    let mut sim = sim(11);
    let yuki = sim.spawn_enemy(yuki_def(&sim.content), Vec2::new(200.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    let mut seen: Vec<EntityKey> = Vec::new();
    for _ in 0..60 {
        step_combat_once(&mut sim, &PlayerInput::none());
        for (key, _) in icicles(&sim) {
            if !seen.contains(&key) {
                seen.push(key);
            }
        }
        if seen.len() == 1 {
            break;
        }
    }
    assert_eq!(seen.len(), 1, "the first icicle must fall with the cast");
    assert_eq!(
        sim.tokens.ranged_held(),
        1,
        "her ranged token is held through the rain"
    );
    // A stagger stops the rain: the counter dies with the stagger…
    if let Some(Entity::Combatant(c)) = sim.entities.get_mut(yuki) {
        c.fighter.enter_hitstun(MELEE_HITSTUN_FRAMES);
    }
    step_combat_once(&mut sim, &PlayerInput::none());
    assert!(
        sim.tokens.is_free(),
        "…and the brain drops the held token with it"
    );
    // …while the placed icicle still falls: past the stagger and into her
    // next wind-up, no second or third icicle comes — but the first still
    // strikes the standing player when its warm-up ends.
    for _ in 0..38 {
        step_combat_once(&mut sim, &PlayerInput::none());
    }
    assert_eq!(
        icicles(&sim).len(),
        1,
        "the stagger must stop the remaining icicles"
    );
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0 - specials::ICICLE_DAMAGE,
        "the placed icicle still falls and strikes"
    );
    assert_invariants(&sim);
}

/// Spec §7 雪女: the icicles come also when two ice fields are alive —
/// the cap lands the cast and nothing; the rain is not gated by the cap.
/// The two pre-placed fields stand far from the player and survive the
/// whole window untouched.
#[test]
fn the_icicles_come_also_when_two_ice_fields_are_alive() {
    let mut sim = sim(11);
    spawn_ice_field_ahead(&mut sim, 400.0);
    spawn_ice_field_ahead(&mut sim, -400.0);
    sim.spawn_enemy(yuki_def(&sim.content), Vec2::new(200.0, 0.0));
    let mut seen: Vec<EntityKey> = Vec::new();
    for _ in 0..70 {
        step_combat_once(&mut sim, &PlayerInput::none());
        for (key, _) in icicles(&sim) {
            if !seen.contains(&key) {
                seen.push(key);
            }
        }
        if seen.len() == 3 {
            break;
        }
    }
    assert_eq!(
        seen.len(),
        3,
        "the rain must fall in full even with two ice fields alive"
    );
    let fields = sim
        .entities
        .iter()
        .filter(|(_, ent)| matches!(ent, Entity::Zone(z) if z.kind == ZoneKind::IceField))
        .count();
    assert_eq!(
        fields, 2,
        "the capped cast lands nothing — the two pre-placed fields are untouched"
    );
    assert_invariants(&sim);
}

/// Spec §7 雪女: death stops the remaining icicles — the dead entity steps
/// no more, so the drops that were still pending never fall; the placed
/// one still falls and still strikes.
#[test]
fn death_after_the_first_icicle_stops_the_remaining_rain() {
    let mut sim = sim(11);
    let yuki = sim.spawn_enemy(yuki_def(&sim.content), Vec2::new(200.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    let mut seen: Vec<EntityKey> = Vec::new();
    for _ in 0..60 {
        step_combat_once(&mut sim, &PlayerInput::none());
        for (key, _) in icicles(&sim) {
            if !seen.contains(&key) {
                seen.push(key);
            }
        }
        if seen.len() == 1 {
            break;
        }
    }
    assert_eq!(seen.len(), 1, "the first icicle must fall with the cast");
    set_hp(&mut sim, yuki, 0);
    // Past every activation frame the rest would have used: no second or
    // third icicle comes, and the placed one still strikes the standing
    // player.
    for _ in 0..40 {
        step_combat_once(&mut sim, &PlayerInput::none());
    }
    assert_eq!(
        icicles(&sim).len(),
        1,
        "death must stop the remaining icicles"
    );
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0 - specials::ICICLE_DAMAGE,
        "the placed icicle still falls"
    );
    assert_invariants(&sim);
}

/// Spec §7 雪女: i-frames avoid the icicle damage — the spike fires on
/// its warm-up end frame even while the player rolls inside it
/// (`zone_damage` skips invulnerable combatants). The roll begins six
/// frames before the first activation: the 12-frame i-frame window
/// covers the activation frame, and the field's 55% (ours) slow keeps
/// the player inside the 50 px (ours) radius when the spike fires — so
/// the untouched hp proves the skip, not the position.
#[test]
fn a_dodging_player_inside_the_first_icicle_takes_no_damage() {
    let mut sim = sim(11);
    sim.spawn_enemy(yuki_def(&sim.content), Vec2::new(200.0, 0.0));
    let hp0 = hp_at(&sim, sim.player_key);
    let mut drop_frame: Option<u32> = None;
    for _ in 0..60 {
        step_combat_once(&mut sim, &PlayerInput::none());
        if icicles(&sim).len() == 1 {
            drop_frame = Some(sim.frame);
            break;
        }
    }
    let drop_frame = drop_frame.expect("the cast must drop the first icicle");
    // The strike lands on the last warm-up frame — drop + delay - 1 —
    // six frames after the roll begins: the i-frames cover it, and the
    // slowed roll has not yet carried the player out of the radius.
    let strike_frame = drop_frame + u32::from(specials::ICICLE_DELAY_FRAMES) - 1;
    let dodge_frame = strike_frame - 6;
    while sim.frame < dodge_frame - 1 {
        step_combat_once(&mut sim, &PlayerInput::none());
    }
    step_combat_once(
        &mut sim,
        &PlayerInput {
            dodge: true,
            ..PlayerInput::none()
        },
    );
    assert_eq!(sim.frame, dodge_frame, "the roll must begin on its frame");
    while sim.frame < strike_frame {
        step_combat_once(&mut sim, &PlayerInput::none());
    }
    let zones = icicles(&sim);
    assert_eq!(
        zones.len(),
        3,
        "the whole rain must fall before the first strike"
    );
    let (_, struck) = zones
        .iter()
        .find(|(_, z)| z.fired)
        .expect("the first icicle must fire on its activation frame");
    assert!(
        sim.player_pos().distance(struck.pos_xy) < specials::ICICLE_RADIUS_PX,
        "the player must still stand inside the strike radius when it fires"
    );
    assert!(
        sim.player().expect("player").fighter.is_invulnerable(),
        "the dodge i-frames must cover the activation frame"
    );
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "the fired icicle must deal no damage to a dodging player"
    );
    // The second and third spikes fire after the roll ends — past their
    // radius — and the hp must still be full at the end of the rain.
    for _ in 0..40 {
        step_combat_once(&mut sim, &PlayerInput::none());
    }
    assert_eq!(
        hp_at(&sim, sim.player_key),
        hp0,
        "no icicle of the rain may touch the dodging player"
    );
    assert_invariants(&sim);
}

#[test]
fn fox_charge_tracks_the_brain_until_its_first_volley() {
    let mut s = sim(21);
    let index = s
        .content
        .enemies
        .iter()
        .position(|e| e.id == "boss_kitsune")
        .unwrap();
    let duration = s.content.enemies[index].behavior.telegraph_frames;
    s.spawn_enemy(index, Vec2::new(250.0, 0.0));
    let mut frames = 0;
    for _ in 0..120 {
        step_combat_once(&mut s, &PlayerInput::none());
        let snap = s.snapshot();
        let fox = snap.combatants.iter().find(|c| !c.is_player).unwrap();
        if fox.telegraphing {
            assert_eq!(
                fox.telegraph_progress,
                f32::from(frames) / f32::from(duration)
            );
            frames += 1;
        }
        if !snap.projectiles.is_empty() {
            assert_eq!(frames, duration);
            assert_eq!(fox.telegraph_progress, 0.0);
            return;
        }
    }
    panic!("no fox volley");
}

#[test]
fn elite_casts_and_phase_changes() {
    for (name, second) in [
        ("red_oni", false),
        ("boss_kitsune", false),
        ("boss_kitsune", true),
        ("boss_warlord", false),
        ("boss_warlord", true),
    ] {
        let mut s = sim(21);
        let index = s.content.enemies.iter().position(|e| e.id == name).unwrap();
        let key = s.spawn_enemy(index, Vec2::new(80., 0.));
        let Some(Entity::Combatant(c)) = s.entities.get_mut(key) else {
            panic!()
        };
        if second {
            c.hp = c.max_hp / 2;
        }
        if name == "red_oni" {
            assert_eq!(c.guard_break_frames(), 180);
        }
        let mut swings = 0;
        for _ in 0..120 {
            s.events.clear();
            step_combat_once(&mut s, &PlayerInput::none());
            swings += s
                .events
                .iter()
                .filter(|e| e.kind == EventKind::Swing)
                .count();
            let snap = s.snapshot();
            match name {
                "red_oni" if snap.zones.iter().any(|z| z.kind == ZoneLabel::Shockwave) => break,
                "boss_kitsune" if snap.projectiles.len() == 9 => {
                    assert!(
                        snap.projectiles
                            .iter()
                            .all(|p| p.kind == ProjectileKind::FoxFire)
                    );
                    assert_eq!(snap.projectiles.iter().any(|p| p.vel.x > 0.), second);
                    break;
                }
                "boss_warlord" if swings == 1 => {
                    if second {
                        assert_eq!(snap.zones.len(), 5);
                    } else {
                        assert_eq!(s.living_enemies(), 2);
                    }
                    break;
                }
                _ => {}
            }
            assert!(s.frame < 120, "{name} failed to cast");
        }
    }
}
