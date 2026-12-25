//! RON content loading + cross-reference validation (spec §3 data-driven,
//! §9 acceptance: "11 weapons load from `weapons.ron` with a complete
//! evolution tree; 12 enemies have clear telegraphs").

use std::fs;
use std::path::Path;

use thiserror::Error;

use crate::model::{
    ActDef, ENEMY_SPECIAL_TAGS, EnemyDef, GameContent, UpgradeDef, WeaponDef, WeaponTier,
};

/// Errors surfaced while loading or validating content.
#[derive(Debug, Error)]
pub enum LoadError {
    #[error("io error reading {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("RON parse error in {path}: {message}")]
    Parse { path: String, message: String },
    #[error("content validation failed: {0}")]
    Validation(String),
}

fn read_str(path: &Path) -> Result<String, LoadError> {
    fs::read_to_string(path).map_err(|source| LoadError::Io {
        path: path.display().to_string(),
        source,
    })
}

fn parse_ron<T: serde::de::DeserializeOwned>(path: &Path, text: &str) -> Result<T, LoadError> {
    ron::from_str(text).map_err(|e| LoadError::Parse {
        path: path.display().to_string(),
        message: e.to_string(),
    })
}

/// Load one RON file that holds a sequence of `T`.
pub fn load_list<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Vec<T>, LoadError> {
    let text = read_str(path)?;
    parse_ron(path, &text)
}

/// Load the full content bundle from a data directory containing
/// `weapons.ron`, `enemies.ron`, `waves.ron`, and `upgrades.ron`.
pub fn load_content(data_dir: &Path) -> Result<GameContent, LoadError> {
    let weapons = load_list::<WeaponDef>(&data_dir.join("weapons.ron"))?;
    let enemies = load_list::<EnemyDef>(&data_dir.join("enemies.ron"))?;
    let acts = load_list::<ActDef>(&data_dir.join("waves.ron"))?;
    let upgrades = load_list::<UpgradeDef>(&data_dir.join("upgrades.ron"))?;
    let content = GameContent {
        weapons,
        enemies,
        acts,
        upgrades,
    };
    validate(&content)?;
    Ok(content)
}

/// Structural validation of a loaded bundle. Returns the first problem found.
pub fn validate(content: &GameContent) -> Result<(), LoadError> {
    // Unique weapon / enemy / act ids.
    ensure_unique_ids(content.weapons.iter().map(|w| w.id.as_str()), "weapon")?;
    ensure_unique_ids(content.enemies.iter().map(|e| e.id.as_str()), "enemy")?;
    ensure_unique_ids(content.acts.iter().map(|a| a.id.as_str()), "act")?;

    // Enemy special tags must be one of the known mechanics (spec §7).
    for e in &content.enemies {
        if let Some(tag) = &e.behavior.special {
            if !ENEMY_SPECIAL_TAGS.contains(&tag.as_str()) {
                return Err(LoadError::Validation(format!(
                    "enemy '{}' has unknown special tag '{}'",
                    e.id, tag
                )));
            }
        }
    }

    // Evolution tree completeness (spec §6.2–6.3).
    for w in &content.weapons {
        let Some(recipe) = &w.evolution else {
            continue;
        };
        if recipe.from_weapons.is_empty() {
            return Err(LoadError::Validation(format!(
                "weapon '{}' has an evolution recipe with no base weapons",
                w.id
            )));
        }
        if recipe.from_level == 0 {
            return Err(LoadError::Validation(format!(
                "weapon '{}' evolution requires from_level >= 1",
                w.id
            )));
        }
        for base_id in &recipe.from_weapons {
            let Some(base) = content.weapon(base_id) else {
                return Err(LoadError::Validation(format!(
                    "weapon '{}' evolves from unknown base '{}'",
                    w.id, base_id
                )));
            };
            // A weapon may only evolve FROM a strictly lower tier.
            if !matches!(
                (base.tier, w.tier),
                (WeaponTier::Common, WeaponTier::Super)
                    | (WeaponTier::Common, WeaponTier::Ultimate)
                    | (WeaponTier::Super, WeaponTier::Ultimate)
            ) {
                return Err(LoadError::Validation(format!(
                    "weapon '{}' ({:?}) cannot evolve from '{}' ({:?}): tier must increase",
                    w.id, w.tier, base.id, base.tier
                )));
            }
        }
    }

    // Wave spawn references resolve to real enemies.
    for act in &content.acts {
        for (wi, wave) in act.waves.iter().enumerate() {
            for spawn in &wave.spawns {
                if content.enemy(&spawn.enemy_id).is_none() {
                    return Err(LoadError::Validation(format!(
                        "act '{}' wave {} spawns unknown enemy '{}'",
                        act.id, wi, spawn.enemy_id
                    )));
                }
            }
        }
    }

    Ok(())
}

fn ensure_unique_ids<'a, I: Iterator<Item = &'a str>>(ids: I, kind: &str) -> Result<(), LoadError> {
    let mut seen: Vec<&str> = Vec::new();
    for id in ids {
        if seen.contains(&id) {
            return Err(LoadError::Validation(format!("duplicate {kind} id '{id}'")));
        }
        seen.push(id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;

    fn weapon(id: &str, tier: WeaponTier, bases: &[&str], level: u8) -> WeaponDef {
        WeaponDef {
            id: id.into(),
            name: id.into(),
            tier,
            element: None,
            light: AttackProfile {
                startup_frames: 5,
                active_frames: 3,
                recovery_frames: 8,
                damage: 18,
                range_px: 125.0,
                knockback_impulse: 280.0,
                hitstop_frames: 3,
                poise_damage: 0.0,
                launch_z: 0.0,
            },
            heavy: AttackProfile {
                startup_frames: 11,
                active_frames: 4,
                recovery_frames: 15,
                damage: 34,
                range_px: 125.0,
                knockback_impulse: 280.0,
                hitstop_frames: 6,
                poise_damage: 0.0,
                launch_z: 0.0,
            },
            traits: vec![],
            evolution: if bases.is_empty() {
                None
            } else {
                Some(EvolutionRecipe {
                    from_weapons: bases.iter().map(|s| s.to_string()).collect(),
                    from_level: level,
                    material: EvolutionMaterial::Seal(Element::Thunder),
                })
            },
        }
    }

    fn enemy(id: &str) -> EnemyDef {
        EnemyDef {
            id: id.into(),
            name: id.into(),
            category: EnemyCategory::Regular,
            hp: 70,
            move_speed_px_s: 155.0,
            mass: 1.0,
            poise: 20.0,
            weight: BodyWeight::Medium,
            behavior: EnemyBehavior {
                telegraph_frames: 26,
                attack_range_px: 140.0,
                ranged: false,
                attack_damage: DEFAULT_ENEMY_ATTACK_DAMAGE,
                special: None,
                hover_z_px: 0.0,
            },
            drops: DropTable::default(),
        }
    }

    #[test]
    fn validate_rejects_unknown_evolution_base() {
        let mut c = GameContent::default();
        c.weapons
            .push(weapon("katana_iron", WeaponTier::Common, &[], 0));
        c.weapons
            .push(weapon("super_x", WeaponTier::Super, &["nonexistent"], 3));
        let err = validate(&c).unwrap_err();
        assert!(err.to_string().contains("unknown base"));
    }

    #[test]
    fn validate_rejects_same_tier_evolution() {
        let mut c = GameContent::default();
        c.weapons.push(weapon("super_a", WeaponTier::Super, &[], 0));
        c.weapons
            .push(weapon("super_b", WeaponTier::Super, &["super_a"], 3));
        let err = validate(&c).unwrap_err();
        assert!(err.to_string().contains("tier must increase"));
    }

    #[test]
    fn validate_accepts_valid_chain() {
        let mut c = GameContent::default();
        c.weapons
            .push(weapon("katana_iron", WeaponTier::Common, &[], 0));
        c.weapons.push(weapon(
            "super_thunder",
            WeaponTier::Super,
            &["katana_iron"],
            3,
        ));
        c.weapons.push(weapon(
            "ult_dragon",
            WeaponTier::Ultimate,
            &["super_thunder"],
            3,
        ));
        assert!(validate(&c).is_ok());
    }

    #[test]
    fn validate_rejects_unknown_wave_enemy() {
        let mut c = GameContent::default();
        c.enemies.push(enemy("ashigaru_spear"));
        c.acts.push(ActDef {
            id: "act1".into(),
            name: "act1".into(),
            waves: vec![WaveDef {
                spawns: vec![WaveSpawn {
                    enemy_id: "ghost".into(),
                    count: 3,
                }],
            }],
        });
        let err = validate(&c).unwrap_err();
        assert!(err.to_string().contains("unknown enemy"));
    }

    #[test]
    fn validate_rejects_unknown_special_tag() {
        let mut c = GameContent::default();
        let mut e = enemy("ashigaru_spear");
        e.behavior.special = Some("firebreath".into());
        c.enemies.push(e);
        let err = validate(&c).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("ashigaru_spear"),
            "error must name the enemy: {msg}"
        );
        assert!(msg.contains("firebreath"), "error must name the tag: {msg}");
    }

    #[test]
    fn validate_rejects_duplicate_ids() {
        let mut c = GameContent::default();
        c.weapons
            .push(weapon("katana_iron", WeaponTier::Common, &[], 0));
        c.weapons
            .push(weapon("katana_iron", WeaponTier::Common, &[], 0));
        let err = validate(&c).unwrap_err();
        assert!(err.to_string().contains("duplicate weapon id"));
    }

    /// A behavior tuple that omits `attack_damage` loads the default, so
    /// data written before the field keeps the generic damage.
    #[test]
    fn enemy_behavior_omitting_attack_damage_loads_the_default() {
        let b: EnemyBehavior = ron::from_str(
            "(telegraph_frames: 26, attack_range_px: 140.0, ranged: false, special: None, hover_z_px: 0.0)",
        )
        .expect("a behavior tuple without attack_damage must parse");
        assert_eq!(b.attack_damage, DEFAULT_ENEMY_ATTACK_DAMAGE);
        assert_eq!(DEFAULT_ENEMY_ATTACK_DAMAGE, 8, "the default is 8");
    }

    /// The shipped roster carries the task's per-enemy damage; behaviors
    /// without the field fall back to the default.
    #[test]
    fn shipped_enemies_carry_their_data_damage() {
        // Crates run with cwd = crate dir; assets live at the workspace root.
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data");
        let content = load_content(&dir).expect("shipped content must load + validate");
        let damage_of = |id: &str| {
            content
                .enemies
                .iter()
                .find(|e| e.id == id)
                .unwrap_or_else(|| panic!("the roster must ship {id}"))
                .behavior
                .attack_damage
        };
        assert_eq!(damage_of("ashigaru_spear"), 8);
        assert_eq!(damage_of("ashigaru_gunner"), 10);
        assert_eq!(damage_of("shinobi"), 6);
        assert_eq!(damage_of("skeleton_samurai"), 12);
        assert_eq!(damage_of("sohei_monk"), 14);
        assert_eq!(damage_of("chochin_spirit"), 18);
        assert_eq!(damage_of("crow_tengu"), 14);
        assert_eq!(damage_of("wanyudo"), 14);
        assert_eq!(damage_of("yuki_onna"), 10);
        assert_eq!(damage_of("boss_kitsune"), 10);
        for id in ["red_oni", "boss_warlord"] {
            assert_eq!(
                damage_of(id),
                DEFAULT_ENEMY_ATTACK_DAMAGE,
                "{id} keeps the default"
            );
        }
    }
}
