//! Integration test: load the shipped `assets/data/*.ron` and assert the
//! spec §9 content-completeness acceptance criteria.

use std::path::PathBuf;

use jh_core::loader::load_content;
use jh_core::model::{UpgradeKind, WeaponTier};

fn data_dir() -> PathBuf {
    // Crates run with cwd = crate dir; assets live at the workspace root.
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data")
}

#[test]
fn shipped_content_loads_and_validates() {
    let content = load_content(&data_dir()).expect("shipped content must load + validate");

    // --- 11 weapons: 5 common / 3 super / 3 ultimate (spec §6) ---
    assert_eq!(content.weapons.len(), 11, "expected exactly 11 weapons");
    let common = content
        .weapons
        .iter()
        .filter(|w| w.tier == WeaponTier::Common)
        .count();
    let super_ = content
        .weapons
        .iter()
        .filter(|w| w.tier == WeaponTier::Super)
        .count();
    let ultimate = content
        .weapons
        .iter()
        .filter(|w| w.tier == WeaponTier::Ultimate)
        .count();
    assert_eq!((common, super_, ultimate), (5, 3, 3));

    // --- 12 enemies: 6 regular / 6 elite (spec §7) ---
    assert_eq!(content.enemies.len(), 12, "expected exactly 12 enemies");
    let regular = content
        .enemies
        .iter()
        .filter(|e| e.category == jh_core::EnemyCategory::Regular)
        .count();
    let elite = content
        .enemies
        .iter()
        .filter(|e| e.category == jh_core::EnemyCategory::Elite)
        .count();
    assert_eq!((regular, elite), (6, 6));

    // --- three acts (spec §1) ---
    assert_eq!(content.acts.len(), 3, "expected three acts");
}

#[test]
fn every_super_and_ultimate_has_a_valid_evolution() {
    let content = load_content(&data_dir()).unwrap();
    for w in &content.weapons {
        if matches!(w.tier, WeaponTier::Super | WeaponTier::Ultimate) {
            let recipe = w.evolution.as_ref().unwrap_or_else(|| {
                panic!("{} ( {:?}) must have an evolution recipe", w.id, w.tier)
            });
            assert!(!recipe.from_weapons.is_empty());
            for base_id in &recipe.from_weapons {
                let base = content
                    .weapon(base_id)
                    .unwrap_or_else(|| panic!("{} evolves from missing {}", w.id, base_id));
                assert!(
                    (base.tier as u8) < (w.tier as u8),
                    "{} ({:?}) must evolve from a lower tier than {}",
                    base.id,
                    base.tier,
                    w.id
                );
            }
        } else {
            assert!(
                w.evolution.is_none(),
                "common weapon {} must not evolve",
                w.id
            );
        }
    }
}

#[test]
fn every_enemy_has_a_clear_telegraph() {
    let content = load_content(&data_dir()).unwrap();
    for e in &content.enemies {
        assert!(
            e.behavior.telegraph_frames > 0,
            "enemy {} must have a nonzero telegraph",
            e.id
        );
        assert!(e.hp > 0, "enemy {} must have hp", e.id);
        assert!(e.move_speed_px_s > 0.0, "enemy {} must move", e.id);
    }
}

#[test]
fn evolution_materials_are_represented_in_upgrades() {
    let content = load_content(&data_dir()).unwrap();
    // 3 elemental seals + 3 mythic scrolls must exist as upgrade cards.
    let seals = content
        .upgrades
        .iter()
        .filter(|u| matches!(u.kind, UpgradeKind::Seal(_)))
        .count();
    let scrolls = content
        .upgrades
        .iter()
        .filter(|u| matches!(u.kind, UpgradeKind::Scroll(_)))
        .count();
    assert_eq!(seals, 3, "expected 3 elemental seal cards");
    assert_eq!(scrolls, 3, "expected 3 mythic scroll cards");
}

#[test]
fn every_heavy_profile_carries_poise_damage() {
    // The manual gives no weapon poise-damage numbers (only odachi_heavy's
    // entry hints at 「高削韌」); weapons.ron supplies ours — every heavy
    // profile must carry a nonzero `poise_damage`.
    let content = load_content(&data_dir()).unwrap();
    for w in &content.weapons {
        assert!(
            w.heavy.poise_damage > 0.0,
            "heavy profile of {} must carry poise_damage, got {}",
            w.id,
            w.heavy.poise_damage
        );
    }
}
