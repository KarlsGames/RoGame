//! Arsenal, the three-choice forging shrine, and the anvil (spec §1, §5.3,
//! §6): two weapon slots with forge level + quality-mutator affixes, the
//! shrine that opens between rooms, and the anvil's evolve/level rules.
//!
//! Everything here is pure data + small pure functions — no `Sim` state, no
//! I/O — so the rules are unit-testable in isolation and the `Sim` wiring in
//! `lib.rs` stays thin. The anvil exposes exactly one decision function,
//! [`next_step`], shared by the heavy-attack press and the renderer preview.

use glam::Vec2;
use rand::Rng;
use rand_chacha::ChaCha8Rng;

use jh_combat::FrameData;
#[cfg(test)]
use jh_core::model::UpgradeDef;
use jh_core::model::{
    DropKind, Element, EvolutionMaterial, GameContent, ScrollKind, UpgradeKind, WeaponDef,
    WeaponTier,
};

use crate::economy::Economy;
use crate::{default_frame_data_pair, weapon_frame_data, weapon_frame_data_heavy};

// ---------------------------------------------------------------------------
// Design constants
// ---------------------------------------------------------------------------

/// The anvil's maximum forge level for a weapon slot. The manual gives no
/// max-level number (its evolution recipes only require Lv.3); ours.
pub const MAX_WEAPON_LEVEL: u8 = 3;
/// Common-tier forge level bonus — +10% damage per level, rounded. The
/// manual gives no number; ours.
pub const COMMON_LEVEL_DAMAGE_STEP: f32 = 0.10;
/// Affix 鋒利 (keen), `assets/data/upgrades.ron`: light-attack damage
/// +15% per stack.
pub const KEEN_LIGHT_DAMAGE_STEP: f32 = 0.15;
/// Affix 斬破 (break), `assets/data/upgrades.ron`: poise damage +30% per
/// stack, light + heavy.
pub const BREAK_POISE_STEP: f32 = 0.30;
/// Affix 疾風 (tempo), `assets/data/upgrades.ron`: combo recovery −2 frames
/// per stack, min 1.
pub const TEMPO_RECOVERY_CUT_FRAMES: u16 = 2;
/// Anvil koban cost per level step — `30 × current level`. The manual gives
/// no number; ours.
pub const ANVIL_KOBAN_PER_LEVEL: u32 = 30;
/// Anvil soul-fire cost per level step — `8 × current level`. The manual
/// gives no number; ours.
pub const ANVIL_SOULFIRE_PER_LEVEL: u32 = 8;
/// Shrine input lockout after opening, in frames. The manual gives no
/// number; ours.
pub const SHRINE_LOCKOUT_FRAMES: u32 = 20;
/// Move-direction |x| magnitude that counts as a cursor nudge. The manual
/// gives no number; ours.
pub const SHRINE_MOVE_THRESHOLD: f32 = 0.5;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// Quality-mutator affixes (質變詞綴, `assets/data/upgrades.ron`) — stack
/// counts on a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Affixes {
    /// 鋒利 keen — light damage +15% per stack.
    pub keen: u8,
    /// 斬破 break — poise damage +30% per stack.
    pub break_: u8,
    /// 疾風 tempo — recovery −2 frames per stack (floor 1).
    pub tempo: u8,
}

/// Spec §1 arsenal: one weapon slot — which weapon, its forge level, and its
/// affix stacks. `Default` is a level-1 katana-slot placeholder (weapon 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeaponSlot {
    /// Index into `GameContent::weapons`.
    pub weapon: usize,
    /// Forge level, `1..=MAX_WEAPON_LEVEL` (anvil, spec §6.2).
    pub level: u8,
    /// Quality-mutator stacks (shrine affix cards, spec §5.3/§6.1).
    pub affixes: Affixes,
}

impl Default for WeaponSlot {
    fn default() -> Self {
        Self {
            weapon: 0,
            level: 1,
            affixes: Affixes::default(),
        }
    }
}

/// Spec §5.3 three-choice forging shrine, open between rooms while the world
/// is frozen. `Copy` so [`crate::Sim`] can step it without borrow fights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shrine {
    /// Indices into `GameContent::upgrades` — the three offered cards.
    pub cards: [usize; 3],
    /// Highlighted card (left/right cursor), `0..=2`.
    pub cursor: usize,
    /// The **position** (`0..=2`) of the card already picked
    /// (light/interact) — not its upgrade index; a second press leaves.
    pub picked: Option<usize>,
    /// Shrine frames elapsed since opening; input is locked for the first
    /// [`SHRINE_LOCKOUT_FRAMES`].
    pub frames: u32,
}

/// Spec §6 anvil decision for one heavy-attack press — the single source of
/// truth shared by the forge action and the shrine's live preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForgeStep {
    /// Evolve the active slot into weapon `weapon`, consuming material item
    /// `item` (indices into `GameContent::weapons` / `Economy::items`).
    Evolve { weapon: usize, item: usize },
    /// Level the active slot up, paying with the anvil ticket at item
    /// `ticket` (when `Some`) or `koban` + `soulfire`.
    Level {
        ticket: Option<usize>,
        koban: u32,
        soulfire: u32,
    },
    /// A level-up is possible but the bank is short — nothing is spent.
    TooPoor { koban: u32, soulfire: u32 },
    /// Nothing left to forge (max level, no matching evolve material).
    Done,
}

// ---------------------------------------------------------------------------
// Pure rules
// ---------------------------------------------------------------------------

/// Index of the weapon with id `id`, or `None` when unknown.
#[must_use]
pub fn weapon_index(content: &GameContent, id: &str) -> Option<usize> {
    content.weapons.iter().position(|w| w.id == id)
}

/// The (light, heavy) frame-data pair for a slot with its forge level and
/// affixes applied (spec §6.1). An out-of-range weapon index falls back to
/// the defensive default pair — content validation guarantees real weapons.
#[must_use]
pub fn slot_frame_pair(content: &GameContent, slot: &WeaponSlot) -> (FrameData, FrameData) {
    let Some(def) = content.weapons.get(slot.weapon) else {
        return default_frame_data_pair();
    };
    let (light, heavy) = (weapon_frame_data(def), weapon_frame_data_heavy(def));
    apply_slot_scaling(def, slot, light, heavy)
}

/// Apply forge-level + affix scaling to a weapon's base frame-data pair
/// (spec §6.1). Pure — returns the scaled pair.
///
/// Order matters: the common-tier level bonus applies first (so 鋒利 keen
/// stacks on the leveled damage), then keen on light, then 斬破 break poise
/// on both, then 疾風 tempo recovery. Damage scales round to nearest.
fn apply_slot_scaling(
    def: &WeaponDef,
    slot: &WeaponSlot,
    mut light: FrameData,
    mut heavy: FrameData,
) -> (FrameData, FrameData) {
    // Forge level: common tier only, +10% damage per level above 1.
    if matches!(def.tier, WeaponTier::Common) && slot.level > 1 {
        let mult = 1.0 + COMMON_LEVEL_DAMAGE_STEP * f32::from(slot.level - 1);
        light.damage = scale_damage(light.damage, mult);
        heavy.damage = scale_damage(heavy.damage, mult);
    }
    // 鋒利 keen: light damage +15% per stack.
    if slot.affixes.keen > 0 {
        let mult = 1.0 + KEEN_LIGHT_DAMAGE_STEP * f32::from(slot.affixes.keen);
        light.damage = scale_damage(light.damage, mult);
    }
    // 斬破 break: poise damage +30% per stack, light and heavy.
    if slot.affixes.break_ > 0 {
        let mult = 1.0 + BREAK_POISE_STEP * f32::from(slot.affixes.break_);
        light.poise_damage *= mult;
        heavy.poise_damage *= mult;
    }
    // 疾風 tempo: recovery −2 frames per stack, floor 1.
    if slot.affixes.tempo > 0 {
        let cut = TEMPO_RECOVERY_CUT_FRAMES * u16::from(slot.affixes.tempo);
        light.recovery_frames = light.recovery_frames.saturating_sub(cut).max(1);
        heavy.recovery_frames = heavy.recovery_frames.saturating_sub(cut).max(1);
    }
    (light, heavy)
}

/// Scale a damage value by `mult`, rounding to nearest (spec §6.1).
fn scale_damage(damage: i32, mult: f32) -> i32 {
    (damage as f32 * mult).round() as i32
}

/// Cursor nudge sign from an analog move direction (spec §5.3): the x axis
/// only — −1 left, +1 right, 0 when `|x|` is below [`SHRINE_MOVE_THRESHOLD`].
/// W/S alone (x = 0) must never move the cursor.
#[must_use]
pub fn move_dir_sign(move_dir: Vec2) -> i32 {
    if move_dir.x.abs() < SHRINE_MOVE_THRESHOLD {
        0
    } else if move_dir.x < 0.0 {
        -1
    } else {
        1
    }
}

/// Indices of shrine cards eligible right now (spec §5.3): affix and seal
/// cards always; scroll cards only once some arsenal slot holds a Super-tier
/// weapon (ultimate-evolution material is pointless before that). Allocates
/// a small `Vec`, but only once per room open — never a per-frame hot path.
#[must_use]
pub fn eligible_upgrade_indices(content: &GameContent, arsenal: &[WeaponSlot; 2]) -> Vec<usize> {
    let has_super = arsenal.iter().any(|slot| {
        content
            .weapons
            .get(slot.weapon)
            .is_some_and(|w| matches!(w.tier, WeaponTier::Super))
    });
    content
        .upgrades
        .iter()
        .enumerate()
        .filter(|(_, up)| match up.kind {
            UpgradeKind::Scroll(_) => has_super,
            _ => true,
        })
        .map(|(i, _)| i)
        .collect()
}

/// Draw the three shrine cards from the eligible pool (spec §5.3), without
/// replacement. Returns `None` when fewer than three cards are eligible —
/// the cleared room then advances without a shrine. Event-driven allocation
/// (once per room), never a per-frame hot path.
#[must_use]
pub fn draw_cards(
    rng: &mut ChaCha8Rng,
    content: &GameContent,
    arsenal: &[WeaponSlot; 2],
) -> Option<[usize; 3]> {
    let mut pool = eligible_upgrade_indices(content, arsenal);
    if pool.len() < 3 {
        return None;
    }
    let mut cards = [0usize; 3];
    for card in cards.iter_mut() {
        let idx = rng.random_range(0..pool.len());
        *card = pool.swap_remove(idx);
    }
    Some(cards)
}

/// Apply a picked shrine card's effect (spec §5.3, §6.1) to the run state.
///
/// Seal / Scroll cards bank the material item; affix cards stack the matching
/// mutator on the **active** slot. An unknown upgrade id is a no-op
/// (defence in depth for hand-edited RON).
pub fn apply_card_effect(
    content: &GameContent,
    economy: &mut Economy,
    arsenal: &mut [WeaponSlot; 2],
    active: usize,
    card: usize,
) {
    let Some(up) = content.upgrades.get(card) else {
        return;
    };
    match &up.kind {
        UpgradeKind::Seal(element) => economy.items.push(DropKind::ElementSeal(*element)),
        UpgradeKind::Scroll(kind) => economy.items.push(DropKind::MythicScroll(*kind)),
        UpgradeKind::Affix => {
            // The shipped affix cards carry the ids affix_keen / affix_break /
            // affix_tempo (upgrades.ron); an unknown affix id is a no-op.
            let Some(slot) = arsenal.get_mut(active) else {
                return;
            };
            match up.id.as_str() {
                "affix_keen" => slot.affixes.keen = slot.affixes.keen.saturating_add(1),
                "affix_break" => slot.affixes.break_ = slot.affixes.break_.saturating_add(1),
                "affix_tempo" => slot.affixes.tempo = slot.affixes.tempo.saturating_add(1),
                _ => {}
            }
        }
    }
}

/// The anvil's single decision function (spec §6.2–6.3): what one
/// heavy-attack press does, given the bank and the active slot. Pure — the
/// caller applies the result with [`apply_forge_step`].
///
/// Priority: **evolve first** (newest matching material wins across all
/// targets), else level up while `level < MAX_WEAPON_LEVEL` (anvil ticket
/// first, else `30 × level` koban + `8 × level` soul-fire), else
/// [`ForgeStep::Done`].
#[must_use]
pub fn next_step(content: &GameContent, economy: &Economy, slot: &WeaponSlot) -> ForgeStep {
    // 1. Evolution — recipes live on the TARGET weapon (weapons.ron puts
    //    `evolution` on the Super/Ultimate, naming its `from_weapons`). One
    //    item can open several recipes (katana_iron evolves into both
    //    supers), so the bank — newest first — is the OUTER loop: the latest
    //    matching material wins across ALL targets, not per-target.
    if let Some(def) = content.weapons.get(slot.weapon) {
        for (rev_i, item) in economy.items.iter().rev().enumerate() {
            let item_idx = economy.items.len() - 1 - rev_i;
            for (target, candidate) in content.weapons.iter().enumerate() {
                let Some(recipe) = &candidate.evolution else {
                    continue;
                };
                if !recipe.from_weapons.iter().any(|f| f == &def.id) {
                    continue;
                }
                if slot.level < recipe.from_level {
                    continue;
                }
                if material_matches(&recipe.material, item) {
                    return ForgeStep::Evolve {
                        weapon: target,
                        item: item_idx,
                    };
                }
            }
        }
    }

    // 2. Level up while below the cap: ticket first, else currency.
    if slot.level < MAX_WEAPON_LEVEL {
        if let Some(ticket) = economy
            .items
            .iter()
            .position(|i| *i == DropKind::AnvilTicket)
        {
            return ForgeStep::Level {
                ticket: Some(ticket),
                koban: 0,
                soulfire: 0,
            };
        }
        let koban = ANVIL_KOBAN_PER_LEVEL * u32::from(slot.level);
        let soulfire = ANVIL_SOULFIRE_PER_LEVEL * u32::from(slot.level);
        if economy.koban >= koban && economy.soulfire >= soulfire {
            return ForgeStep::Level {
                ticket: None,
                koban,
                soulfire,
            };
        }
        return ForgeStep::TooPoor { koban, soulfire };
    }

    // 3. Max level, no evolution material — nothing left to forge.
    ForgeStep::Done
}

/// Apply a [`ForgeStep`] to the run state (the anvil's spend side): removes
/// the consumed material, mutates the active slot in place. Evolution keeps
/// the slot's forge level + affixes (spec §6.2). [`ForgeStep::TooPoor`] and
/// [`ForgeStep::Done`] are no-ops; a stale step whose material is gone
/// spends nothing and levels nothing.
pub fn apply_forge_step(
    content: &GameContent,
    economy: &mut Economy,
    arsenal: &mut [WeaponSlot; 2],
    active: usize,
    step: &ForgeStep,
) {
    let Some(slot) = arsenal.get_mut(active) else {
        return;
    };
    match *step {
        ForgeStep::Evolve { weapon, item } => {
            if item < economy.items.len() {
                economy.items.remove(item);
            }
            slot.weapon = weapon.min(content.weapons.len().saturating_sub(1));
            // Level + affixes carry over: evolution preserves the forge.
        }
        ForgeStep::Level {
            ticket,
            koban,
            soulfire,
        } => {
            let mut paid = false;
            if let Some(ticket) = ticket {
                if ticket < economy.items.len() {
                    economy.items.remove(ticket);
                    paid = true;
                }
            } else if economy.koban >= koban && economy.soulfire >= soulfire {
                economy.koban -= koban;
                economy.soulfire -= soulfire;
                paid = true;
            }
            if paid {
                slot.level = (slot.level + 1).min(MAX_WEAPON_LEVEL);
            }
        }
        ForgeStep::TooPoor { .. } | ForgeStep::Done => {}
    }
}

/// Count the evolution materials + anvil tickets currently banked, for the
/// shrine/anvil HUD: `(seals, scrolls, tickets)` where seals are
/// `[thunder, fire, wind]` and scrolls `[dragon_vein, demon_god, sunfire]`.
#[must_use]
pub fn held_material_counts(economy: &Economy) -> ([u8; 3], [u8; 3], usize) {
    let mut seals = [0u8; 3];
    let mut scrolls = [0u8; 3];
    let mut tickets = 0usize;
    for item in &economy.items {
        match item {
            DropKind::ElementSeal(Element::Thunder) => seals[0] = seals[0].saturating_add(1),
            DropKind::ElementSeal(Element::Fire) => seals[1] = seals[1].saturating_add(1),
            DropKind::ElementSeal(Element::Wind) => seals[2] = seals[2].saturating_add(1),
            DropKind::MythicScroll(ScrollKind::DragonVein) => {
                scrolls[0] = scrolls[0].saturating_add(1);
            }
            DropKind::MythicScroll(ScrollKind::DemonGod) => {
                scrolls[1] = scrolls[1].saturating_add(1);
            }
            DropKind::MythicScroll(ScrollKind::Sunfire) => {
                scrolls[2] = scrolls[2].saturating_add(1);
            }
            DropKind::AnvilTicket => tickets = tickets.saturating_add(1),
            _ => {}
        }
    }
    (seals, scrolls, tickets)
}

/// True when banked item `item` satisfies a recipe's required material.
fn material_matches(material: &EvolutionMaterial, item: &DropKind) -> bool {
    match (material, item) {
        (EvolutionMaterial::Seal(a), DropKind::ElementSeal(b)) => a == b,
        (EvolutionMaterial::Scroll(a), DropKind::MythicScroll(b)) => a == b,
        _ => false,
    }
}

/// Test-only constructors kept out of the hot path (used by `#[cfg(test)]`).
#[cfg(test)]
pub(crate) fn test_upgrade(id: &str, kind: UpgradeKind) -> UpgradeDef {
    UpgradeDef {
        id: id.to_owned(),
        name: id.to_owned(),
        description: String::new(),
        kind,
    }
}

// ---------------------------------------------------------------------------
// Tests — pure rules + Sim behavior
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{Entity, Side};
    use crate::{PlayerInput, Sim, WAVE_CLEAR_DELAY_FRAMES};
    use jh_core::EntityKey;
    use jh_core::model::{AttackProfile, EvolutionRecipe};
    use jh_core::rng::{RunSeed, rng_from_u64};
    use std::path::PathBuf;

    // -- synthetic content helpers -----------------------------------------

    fn weapon(id: &str, tier: WeaponTier, light_dmg: i32, heavy_dmg: i32) -> WeaponDef {
        WeaponDef {
            id: id.to_owned(),
            name: id.to_owned(),
            tier,
            element: None,
            light: AttackProfile {
                startup_frames: 5,
                active_frames: 3,
                recovery_frames: 8,
                damage: light_dmg,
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
                damage: heavy_dmg,
                range_px: 125.0,
                knockback_impulse: 280.0,
                hitstop_frames: 6,
                poise_damage: 0.0,
                launch_z: 0.0,
            },
            traits: Vec::new(),
            evolution: None,
        }
    }

    /// Two common weapons + two affix cards: fewer than three eligible cards.
    fn small_content() -> GameContent {
        GameContent {
            weapons: vec![
                weapon("a", WeaponTier::Common, 18, 34),
                weapon("b", WeaponTier::Common, 32, 62),
            ],
            enemies: Vec::new(),
            acts: Vec::new(),
            upgrades: vec![
                test_upgrade("affix_keen", UpgradeKind::Affix),
                test_upgrade("affix_break", UpgradeKind::Affix),
            ],
        }
    }

    /// `small_content` plus a Super weapon evolving from "a" (thunder seal at
    /// level 3) and its seal + a scroll card: 4 upgrades, indices
    /// 0 affix_keen / 1 affix_break / 2 seal_thunder / 3 scroll_dragon_vein.
    fn evolving_content() -> GameContent {
        let mut c = small_content();
        let mut sup = weapon("super_a", WeaponTier::Super, 30, 56);
        sup.element = Some(Element::Thunder);
        sup.evolution = Some(EvolutionRecipe {
            from_weapons: vec!["a".to_owned()],
            from_level: 3,
            material: EvolutionMaterial::Seal(Element::Thunder),
        });
        c.weapons.push(sup);
        c.upgrades.push(test_upgrade(
            "seal_thunder",
            UpgradeKind::Seal(Element::Thunder),
        ));
        c.upgrades.push(test_upgrade(
            "scroll_dragon_vein",
            UpgradeKind::Scroll(ScrollKind::DragonVein),
        ));
        c
    }

    fn data_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/data")
    }

    fn shipped_content() -> GameContent {
        jh_core::loader::load_content(&data_dir()).expect("shipped content must load + validate")
    }

    fn sim(seed: u64) -> Sim {
        Sim::new(shipped_content(), RunSeed(seed))
    }
    #[test]
    fn weapon_index_finds_and_rejects() {
        let c = small_content();
        assert_eq!(weapon_index(&c, "a"), Some(0));
        assert_eq!(weapon_index(&c, "b"), Some(1));
        assert_eq!(weapon_index(&c, "nope"), None);
    }

    #[test]
    fn slot_frame_pair_scales_level_keen_break_tempo() {
        let c = small_content();
        let base = slot_frame_pair(
            &c,
            &WeaponSlot {
                weapon: 0,
                level: 1,
                affixes: Affixes::default(),
            },
        );
        assert_eq!((base.0.damage, base.1.damage), (18, 34));

        // Level 2/3: +10% per level, rounded (18 → 19.8 → 20 → 21.6 → 22).
        let lv2 = slot_frame_pair(
            &c,
            &WeaponSlot {
                weapon: 0,
                level: 2,
                affixes: Affixes::default(),
            },
        );
        assert_eq!((lv2.0.damage, lv2.1.damage), (20, 37));
        let lv3 = slot_frame_pair(
            &c,
            &WeaponSlot {
                weapon: 0,
                level: 3,
                affixes: Affixes::default(),
            },
        );
        assert_eq!((lv3.0.damage, lv3.1.damage), (22, 41));

        // Keen stacks on the leveled damage: lv2 (20) + keen1 → 23.
        let lv2_keen = slot_frame_pair(
            &c,
            &WeaponSlot {
                weapon: 0,
                level: 2,
                affixes: Affixes {
                    keen: 1,
                    ..Affixes::default()
                },
            },
        );
        assert_eq!(lv2_keen.0.damage, 23);
        assert_eq!(lv2_keen.1.damage, 37, "keen never touches heavy damage");

        // Break: poise +30% per stack on both swings.
        let mut c2 = small_content();
        c2.weapons[0].light.poise_damage = 10.0;
        c2.weapons[0].heavy.poise_damage = 20.0;
        let poised = slot_frame_pair(
            &c2,
            &WeaponSlot {
                weapon: 0,
                level: 1,
                affixes: Affixes {
                    break_: 1,
                    ..Affixes::default()
                },
            },
        );
        assert!((poised.0.poise_damage - 13.0).abs() < 1e-4);
        assert!((poised.1.poise_damage - 26.0).abs() < 1e-4);

        // Tempo: recovery −2 per stack, floor 1.
        let tempo = slot_frame_pair(
            &c,
            &WeaponSlot {
                weapon: 0,
                level: 1,
                affixes: Affixes {
                    tempo: 4,
                    ..Affixes::default()
                },
            },
        );
        assert_eq!(tempo.0.recovery_frames, 1, "8 − 8 → floor 1");
        assert_eq!(tempo.1.recovery_frames, 7, "15 − 8");
    }

    #[test]
    fn level_bonus_is_common_tier_only() {
        let c = evolving_content();
        let sup = slot_frame_pair(
            &c,
            &WeaponSlot {
                weapon: 2,
                level: 3,
                affixes: Affixes::default(),
            },
        );
        assert_eq!(
            (sup.0.damage, sup.1.damage),
            (30, 56),
            "super tier ignores the level bonus"
        );
    }

    #[test]
    fn slot_frame_pair_out_of_range_falls_back() {
        let c = small_content();
        let (light, heavy) = slot_frame_pair(
            &c,
            &WeaponSlot {
                weapon: 99,
                level: 1,
                affixes: Affixes::default(),
            },
        );
        let (dl, dh) = default_frame_data_pair();
        assert_eq!(light, dl);
        assert_eq!(heavy, dh);
    }

    #[test]
    fn eligible_cards_gate_scrolls_until_a_super_is_held() {
        let c = evolving_content();
        let none = [
            WeaponSlot::default(),
            WeaponSlot {
                weapon: 1,
                ..Default::default()
            },
        ];
        let eligible = eligible_upgrade_indices(&c, &none);
        assert!(eligible.contains(&0)); // affix_keen
        assert!(eligible.contains(&1)); // affix_break
        assert!(eligible.contains(&2)); // seal_thunder
        assert!(
            !eligible.contains(&3),
            "scrolls are ineligible without a super"
        );

        let with_super = [
            WeaponSlot {
                weapon: 2,
                ..Default::default()
            },
            WeaponSlot {
                weapon: 1,
                ..Default::default()
            },
        ];
        let eligible = eligible_upgrade_indices(&c, &with_super);
        assert!(eligible.contains(&3), "scrolls unlock once a super is held");
    }
    #[test]
    fn draw_cards_needs_three_eligible_and_is_deterministic() {
        let c = evolving_content();
        let arsenal = [
            WeaponSlot {
                weapon: 2,
                ..Default::default()
            },
            WeaponSlot {
                weapon: 1,
                ..Default::default()
            },
        ];
        let mut rng = rng_from_u64(7);
        let a = draw_cards(&mut rng, &c, &arsenal).expect("four eligible cards");
        let b = {
            let mut rng = rng_from_u64(7);
            draw_cards(&mut rng, &c, &arsenal).expect("same seed, same draw")
        };
        assert_eq!(a, b, "same seed must draw the same cards");
        let distinct = [a[0] != a[1], a[0] != a[2], a[1] != a[2]];
        assert!(distinct.iter().all(|d| *d), "cards must be distinct");

        // Fewer than three eligible → no draw.
        let small = small_content();
        let plain = [WeaponSlot::default(), WeaponSlot::default()];
        let mut rng = rng_from_u64(1);
        assert!(draw_cards(&mut rng, &small, &plain).is_none());
    }

    #[test]
    fn draw_cards_with_shipped_content_draws_three_distinct() {
        let c = shipped_content();
        let arsenal = [
            WeaponSlot {
                weapon: weapon_index(&c, "katana_iron").expect("katana_iron"),
                ..Default::default()
            },
            WeaponSlot {
                weapon: weapon_index(&c, "odachi_heavy").expect("odachi_heavy"),
                ..Default::default()
            },
        ];
        let mut rng = rng_from_u64(42);
        let cards = draw_cards(&mut rng, &c, &arsenal).expect("shipped content has eligible cards");
        assert_ne!(cards[0], cards[1]);
        assert_ne!(cards[0], cards[2]);
        assert_ne!(cards[1], cards[2]);
        for i in cards {
            assert!(i < c.upgrades.len(), "card index within upgrades");
            assert!(
                eligible_upgrade_indices(&c, &arsenal).contains(&i),
                "every drawn card must be eligible"
            );
        }
    }
    #[test]
    fn card_effects_bank_seals_and_scroll_on_active_slot() {
        let c = evolving_content();
        let mut economy = Economy::new();
        let mut arsenal = [WeaponSlot::default(), WeaponSlot::default()];

        // Seal card (index 2 = seal_thunder) banks the material.
        apply_card_effect(&c, &mut economy, &mut arsenal, 0, 2);
        assert_eq!(economy.items, vec![DropKind::ElementSeal(Element::Thunder)]);

        // Scroll card (index 3 = scroll_dragon_vein) banks a scroll.
        apply_card_effect(&c, &mut economy, &mut arsenal, 0, 3);
        assert_eq!(
            economy.items,
            vec![
                DropKind::ElementSeal(Element::Thunder),
                DropKind::MythicScroll(ScrollKind::DragonVein)
            ]
        );

        // Affix card (index 0 = affix_keen) stacks on the ACTIVE slot only.
        arsenal[1].affixes.keen = 4;
        apply_card_effect(&c, &mut economy, &mut arsenal, 1, 0);
        assert_eq!(arsenal[1].affixes.keen, 5);
        assert_eq!(arsenal[0].affixes.keen, 0, "inactive slot untouched");

        // Out-of-range card / active → no-op, nothing banked.
        let before = economy.items.len();
        apply_card_effect(&c, &mut economy, &mut arsenal, 9, 0);
        apply_card_effect(&c, &mut economy, &mut arsenal, 0, 9);
        assert_eq!(economy.items.len(), before);
        assert_eq!(arsenal[0].affixes.keen, 0);
    }
    #[test]
    fn move_dir_sign_uses_the_x_axis_only() {
        // W/S alone (x = 0) must never nudge the cursor.
        assert_eq!(move_dir_sign(Vec2::new(0.0, -1.0)), 0);
        assert_eq!(move_dir_sign(Vec2::new(0.0, 1.0)), 0);
        // Diagonals keep the sign of x.
        assert_eq!(move_dir_sign(Vec2::new(0.707, 0.707)), 1);
        assert_eq!(move_dir_sign(Vec2::new(-0.707, 0.707)), -1);
    }

    #[test]
    fn next_step_evolve_wins_over_level_and_needs_recipe_gates() {
        let c = evolving_content();

        // Level 3 + matching seal → evolve, even though currency could level.
        let mut economy = Economy::new();
        economy.items.push(DropKind::ElementSeal(Element::Thunder));
        let slot = WeaponSlot {
            weapon: 0,
            level: 3,
            affixes: Affixes::default(),
        };
        assert_eq!(
            next_step(&c, &economy, &slot),
            ForgeStep::Evolve { weapon: 2, item: 0 }
        );

        // Level gate: level 2 + seal + currency → level-up, not evolve.
        economy.koban = 100;
        economy.soulfire = 50;
        let slot = WeaponSlot {
            weapon: 0,
            level: 2,
            affixes: Affixes::default(),
        };
        assert_eq!(
            next_step(&c, &economy, &slot),
            ForgeStep::Level {
                ticket: None,
                koban: 60,
                soulfire: 16
            }
        );

        // Material gate: level 3 + wrong seal → nothing to do.
        economy.items[0] = DropKind::ElementSeal(Element::Fire);
        let slot = WeaponSlot {
            weapon: 0,
            level: 3,
            affixes: Affixes::default(),
        };
        assert_eq!(next_step(&c, &economy, &slot), ForgeStep::Done);
    }

    #[test]
    fn next_step_newest_matching_material_wins() {
        let c = evolving_content();
        let mut economy = Economy::new();
        economy.items.push(DropKind::ElementSeal(Element::Thunder));
        economy.items.push(DropKind::ElementSeal(Element::Fire));
        economy.items.push(DropKind::ElementSeal(Element::Thunder));
        let slot = WeaponSlot {
            weapon: 0,
            level: 3,
            affixes: Affixes::default(),
        };
        assert_eq!(
            next_step(&c, &economy, &slot),
            ForgeStep::Evolve { weapon: 2, item: 2 },
            "the newest matching seal wins"
        );
    }

    #[test]
    fn next_step_newest_material_wins_across_all_targets() {
        let c = shipped_content();
        let katana = weapon_index(&c, "katana_iron").expect("katana_iron");
        let naginata = weapon_index(&c, "super_thunder_naginata").expect("naginata");
        let wakizashi = weapon_index(&c, "super_jade_wakizashi").expect("wakizashi");
        let slot = WeaponSlot {
            weapon: katana,
            level: 3,
            affixes: Affixes::default(),
        };

        // The newest seal wins even though the EARLIER target in weapons.ron
        // (super_thunder_naginata) also accepts the older thunder seal:
        // [thunder, wind] → the newer wind seal → jade wakizashi.
        let mut economy = Economy::new();
        economy.items.push(DropKind::ElementSeal(Element::Thunder));
        economy.items.push(DropKind::ElementSeal(Element::Wind));
        assert_eq!(
            next_step(&c, &economy, &slot),
            ForgeStep::Evolve {
                weapon: wakizashi,
                item: 1
            },
            "the newer wind seal wins across all targets"
        );

        // [wind, thunder] → the newer thunder seal wins.
        economy.items.clear();
        economy.items.push(DropKind::ElementSeal(Element::Wind));
        economy.items.push(DropKind::ElementSeal(Element::Thunder));
        assert_eq!(
            next_step(&c, &economy, &slot),
            ForgeStep::Evolve {
                weapon: naginata,
                item: 1
            }
        );
    }

    #[test]
    fn next_step_ticket_beats_currency_and_costs_scale() {
        let c = evolving_content();
        let mut economy = Economy::new();
        economy.koban = 100;
        economy.soulfire = 50;
        economy.items.push(DropKind::AnvilTicket);
        let slot = WeaponSlot {
            weapon: 0,
            level: 1,
            affixes: Affixes::default(),
        };
        assert_eq!(
            next_step(&c, &economy, &slot),
            ForgeStep::Level {
                ticket: Some(0),
                koban: 0,
                soulfire: 0
            },
            "ticket first, no currency quoted"
        );

        // No ticket → currency cost scales with level (30×level, 8×level).
        economy.items.clear();
        assert_eq!(
            next_step(&c, &economy, &slot),
            ForgeStep::Level {
                ticket: None,
                koban: 30,
                soulfire: 8
            }
        );
        let slot = WeaponSlot {
            weapon: 0,
            level: 2,
            affixes: Affixes::default(),
        };
        assert_eq!(
            next_step(&c, &economy, &slot),
            ForgeStep::Level {
                ticket: None,
                koban: 60,
                soulfire: 16
            }
        );

        // One koban short → TooPoor quotes the full cost.
        economy.koban = 59;
        assert_eq!(
            next_step(&c, &economy, &slot),
            ForgeStep::TooPoor {
                koban: 60,
                soulfire: 16
            }
        );

        // Max level, no material → Done.
        economy.koban = 100;
        economy.soulfire = 50;
        let slot = WeaponSlot {
            weapon: 0,
            level: 3,
            affixes: Affixes::default(),
        };
        assert_eq!(next_step(&c, &economy, &slot), ForgeStep::Done);
    }
    #[test]
    fn apply_forge_step_evolve_keeps_level_affixes_and_consumes_item() {
        let c = evolving_content();
        let mut economy = Economy::new();
        economy.items.push(DropKind::ElementSeal(Element::Fire));
        economy.items.push(DropKind::ElementSeal(Element::Thunder));
        let mut arsenal = [
            WeaponSlot {
                weapon: 0,
                level: 3,
                affixes: Affixes {
                    keen: 2,
                    ..Affixes::default()
                },
            },
            WeaponSlot::default(),
        ];
        let step = next_step(&c, &economy, &arsenal[0]);
        apply_forge_step(&c, &mut economy, &mut arsenal, 0, &step);
        assert_eq!(arsenal[0].weapon, 2, "evolved into super_a");
        assert_eq!(arsenal[0].level, 3, "level carries over");
        assert_eq!(arsenal[0].affixes.keen, 2, "affixes carry over");
        assert_eq!(
            economy.items,
            vec![DropKind::ElementSeal(Element::Fire)],
            "only the consumed seal is removed"
        );
    }

    #[test]
    fn apply_forge_step_level_pays_caps_and_ignores_stale_steps() {
        let c = evolving_content();
        let mut economy = Economy::new();
        economy.koban = 100;
        economy.soulfire = 50;
        let mut arsenal = [WeaponSlot::default(), WeaponSlot::default()];

        // Currency level-up: pay, then level.
        let step = next_step(&c, &economy, &arsenal[0]);
        apply_forge_step(&c, &mut economy, &mut arsenal, 0, &step);
        assert_eq!((economy.koban, economy.soulfire), (70, 42));
        assert_eq!(arsenal[0].level, 2);

        // Ticket level-up.
        economy.items.push(DropKind::AnvilTicket);
        let step = next_step(&c, &economy, &arsenal[0]);
        apply_forge_step(&c, &mut economy, &mut arsenal, 0, &step);
        assert!(economy.items.is_empty(), "ticket consumed");
        assert_eq!(arsenal[0].level, 3);

        // At the cap: Done spends nothing.
        let step = next_step(&c, &economy, &arsenal[0]);
        apply_forge_step(&c, &mut economy, &mut arsenal, 0, &step);
        assert_eq!(arsenal[0].level, 3);
        assert_eq!((economy.koban, economy.soulfire), (70, 42));

        // Stale step (material already gone) → no-op, no panic.
        let mut arsenal2 = [WeaponSlot::default(), WeaponSlot::default()];
        apply_forge_step(
            &c,
            &mut economy,
            &mut arsenal2,
            0,
            &ForgeStep::Level {
                ticket: Some(7),
                koban: 0,
                soulfire: 0,
            },
        );
        assert_eq!(arsenal2[0].level, 1, "stale ticket levels nothing");
        assert_eq!(economy.koban, 70, "stale ticket spends nothing");

        // TooPoor / Done are no-ops.
        apply_forge_step(
            &c,
            &mut economy,
            &mut arsenal2,
            0,
            &ForgeStep::TooPoor {
                koban: 30,
                soulfire: 8,
            },
        );
        apply_forge_step(&c, &mut economy, &mut arsenal2, 0, &ForgeStep::Done);
        assert_eq!(arsenal2[0].level, 1);
        assert_eq!((economy.koban, economy.soulfire), (70, 42));
    }

    #[test]
    fn held_material_counts_ignores_non_materials() {
        let mut economy = Economy::new();
        economy.items.push(DropKind::ElementSeal(Element::Thunder));
        economy.items.push(DropKind::ElementSeal(Element::Thunder));
        economy.items.push(DropKind::ElementSeal(Element::Fire));
        economy
            .items
            .push(DropKind::MythicScroll(ScrollKind::DragonVein));
        economy.items.push(DropKind::AnvilTicket);
        economy.items.push(DropKind::Onigiri);
        let (seals, scrolls, tickets) = held_material_counts(&economy);
        assert_eq!(seals, [2, 1, 0], "thunder, fire, wind");
        assert_eq!(scrolls, [1, 0, 0], "dragon_vein, demon_god, sunfire");
        assert_eq!(tickets, 1);
    }
    #[test]
    fn every_shipped_evolution_target_is_reachable() {
        let c = shipped_content();
        let mut checked = 0;
        for (target, candidate) in c.weapons.iter().enumerate() {
            let Some(recipe) = &candidate.evolution else {
                continue;
            };
            let from = recipe.from_weapons.first().expect("recipe names a base");
            let from_idx = weapon_index(&c, from).expect("base weapon exists");
            let mut economy = Economy::new();
            match &recipe.material {
                EvolutionMaterial::Seal(el) => {
                    economy.items.push(DropKind::ElementSeal(*el));
                }
                EvolutionMaterial::Scroll(kind) => {
                    economy.items.push(DropKind::MythicScroll(*kind));
                }
            }
            let slot = WeaponSlot {
                weapon: from_idx,
                level: recipe.from_level,
                affixes: Affixes::default(),
            };
            assert_eq!(
                next_step(&c, &economy, &slot),
                ForgeStep::Evolve {
                    weapon: target,
                    item: 0
                },
                "{} at level {} with its material must evolve into {}",
                from,
                recipe.from_level,
                candidate.id
            );
            checked += 1;
        }
        assert_eq!(checked, 6, "all six shipped evolution recipes checked");
    }

    #[test]
    fn full_chain_katana_levels_then_evolves_twice() {
        let c = shipped_content();
        let katana = weapon_index(&c, "katana_iron").expect("katana_iron");
        let super_thunder =
            weapon_index(&c, "super_thunder_naginata").expect("super_thunder_naginata");
        let golden = weapon_index(&c, "ult_golden_dragon").expect("ult_golden_dragon");

        let mut economy = Economy::new();
        economy.koban = 90; // 30 + 60 across two levels
        economy.soulfire = 24; // 8 + 16
        let mut arsenal = [
            WeaponSlot {
                weapon: katana,
                level: 1,
                affixes: Affixes::default(),
            },
            WeaponSlot::default(),
        ];
        for _ in 0..2 {
            let step = next_step(&c, &economy, &arsenal[0]);
            apply_forge_step(&c, &mut economy, &mut arsenal, 0, &step);
        }
        assert_eq!(arsenal[0].level, 3);
        assert_eq!((economy.koban, economy.soulfire), (0, 0));

        // Thunder seal evolves the level-3 katana into the super.
        economy.items.push(DropKind::ElementSeal(Element::Thunder));
        let step = next_step(&c, &economy, &arsenal[0]);
        apply_forge_step(&c, &mut economy, &mut arsenal, 0, &step);
        assert_eq!(arsenal[0].weapon, super_thunder);
        assert_eq!(arsenal[0].level, 3, "level carries through evolution");
        assert!(economy.items.is_empty(), "seal consumed");

        // Dragon-vein scroll evolves the super into the ultimate.
        economy
            .items
            .push(DropKind::MythicScroll(ScrollKind::DragonVein));
        let step = next_step(&c, &economy, &arsenal[0]);
        apply_forge_step(&c, &mut economy, &mut arsenal, 0, &step);
        assert_eq!(arsenal[0].weapon, golden);
        assert!(economy.items.is_empty(), "scroll consumed");
    }
    // -- Sim-level helpers (arsenal / swap / damage) -----------------------

    fn first_melee_enemy(content: &GameContent) -> usize {
        content
            .enemies
            .iter()
            .position(|e| !e.behavior.ranged)
            .unwrap_or(0)
    }

    /// Kill every living enemy in the map (deterministic test setups).
    fn kill_all_enemies(sim: &mut Sim) {
        for (_, ent) in sim.entities.iter_mut() {
            if let Entity::Combatant(c) = ent {
                if c.side == Side::Enemy && c.is_alive() {
                    c.hurt(c.hp);
                }
            }
        }
    }

    /// A sim past tick 1 (wave 0 spawned, then killed) with a passive
    /// 10 000-hp dummy melee enemy standing at (60, 0), in front of the
    /// player's facing.
    fn dummy_sim(seed: u64) -> (Sim, EntityKey) {
        let mut s = sim(seed);
        s.tick(&PlayerInput::none()); // wave 0 spawns
        kill_all_enemies(&mut s);
        let key = s.spawn_enemy(first_melee_enemy(&s.content), Vec2::new(60.0, 0.0));
        if let Some(Entity::Combatant(c)) = s.entities.get_mut(key) {
            c.hp = 10_000;
            c.max_hp = 10_000;
            c.brain = None; // passive: Hold, never attacks or advances
        }
        (s, key)
    }

    fn dummy_hp(s: &Sim, key: EntityKey) -> i32 {
        match s.entities.get(key) {
            Some(Entity::Combatant(c)) => c.hp,
            _ => panic!("dummy missing"),
        }
    }

    /// `dummy_sim` with the dummy's poise pinned at 10 000: a guard break
    /// resets poise to max, which would hide the deltas these tests measure.
    fn poised_dummy_sim(seed: u64) -> (Sim, EntityKey) {
        let (mut s, key) = dummy_sim(seed);
        if let Some(Entity::Combatant(c)) = s.entities.get_mut(key) {
            c.poise = 10_000.0;
            c.max_poise = 10_000.0;
        }
        (s, key)
    }

    fn dummy_poise(s: &Sim, key: EntityKey) -> f32 {
        match s.entities.get(key) {
            Some(Entity::Combatant(c)) => c.poise,
            _ => panic!("dummy missing"),
        }
    }

    #[test]
    fn run_starts_with_katana_and_odachi() {
        let s = sim(1);
        let katana = weapon_index(&s.content, "katana_iron").expect("katana");
        let odachi = weapon_index(&s.content, "odachi_heavy").expect("odachi");
        assert_eq!(s.arsenal[0].weapon, katana);
        assert_eq!(s.arsenal[1].weapon, odachi);
        assert_eq!(s.arsenal[0].level, 1);
        assert_eq!(s.active, 0);
        assert_eq!(s.weapon_light.damage, 18);
        assert_eq!(s.weapon_heavy.damage, 34);
    }

    #[test]
    fn equip_replaces_slot_zero_and_dedupes() {
        let mut s = sim(1);
        assert!(s.equip("odachi_heavy"));
        let odachi = weapon_index(&s.content, "odachi_heavy").expect("odachi");
        assert_eq!(s.arsenal[0].weapon, odachi);
        assert_ne!(
            s.arsenal[1].weapon, odachi,
            "slots never hold the same weapon"
        );
        assert_eq!(s.active, 0);
        assert_eq!(s.weapon_light.damage, 32, "odachi light damage");
        assert!(!s.equip("no_such_weapon"), "unknown id changes nothing");
        assert_eq!(s.arsenal[0].weapon, odachi);
    }

    #[test]
    fn swap_toggles_active_on_rising_edge_only() {
        let mut s = sim(1);
        assert_eq!(s.weapon_light.damage, 18);
        // One press → swap once, even though the button stays held.
        s.tick(&PlayerInput {
            swap: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.active, 1);
        assert_eq!(s.weapon_light.damage, 32, "odachi now active");
        s.tick(&PlayerInput {
            swap: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.active, 1, "held swap produces no second edge");
        // Release + press → swap back.
        s.tick(&PlayerInput::none());
        s.tick(&PlayerInput {
            swap: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.active, 0);
        assert_eq!(s.weapon_light.damage, 18);
    }

    #[test]
    fn light_hit_deals_active_weapon_damage_and_swap_changes_it() {
        let (mut s, dummy) = dummy_sim(1);
        // Katana light: 18 base damage on a clean hit.
        s.tick(&PlayerInput {
            light: true,
            ..PlayerInput::none()
        });
        for _ in 0..16 {
            s.tick(&PlayerInput::none());
        }
        assert_eq!(dummy_hp(&s, dummy), 10_000 - 18);

        // Swap to odachi → its light hit deals 32.
        s.tick(&PlayerInput {
            swap: true,
            ..PlayerInput::none()
        });
        s.tick(&PlayerInput {
            light: true,
            ..PlayerInput::none()
        });
        for _ in 0..16 {
            s.tick(&PlayerInput::none());
        }
        assert_eq!(dummy_hp(&s, dummy), 10_000 - 18 - 32);
    }

    #[test]
    fn heavy_hit_removes_30_percent_more_poise_with_one_break_stack() {
        // Katana heavy carries poise_damage 20 (weapons.ron); one 斬破 stack
        // scales it ×1.3 → 26. Both runs are identical but for the affix.
        let (mut plain, dummy) = poised_dummy_sim(1);
        plain.tick(&PlayerInput {
            heavy: true,
            ..PlayerInput::none()
        });
        for _ in 0..24 {
            plain.tick(&PlayerInput::none());
        }
        let plain_removed = 10_000.0 - dummy_poise(&plain, dummy);

        let (mut forged, other) = poised_dummy_sim(1);
        forged.arsenal[0].affixes.break_ = 1;
        forged.refresh_weapon();
        forged.tick(&PlayerInput {
            heavy: true,
            ..PlayerInput::none()
        });
        for _ in 0..24 {
            forged.tick(&PlayerInput::none());
        }
        let forged_removed = 10_000.0 - dummy_poise(&forged, other);

        assert!(
            plain_removed > 0.0,
            "katana heavy must carry poise damage, got {plain_removed}"
        );
        assert!(
            (forged_removed / plain_removed - 1.3).abs() < 1e-3,
            "one 斬破 stack removes 30% more poise: {plain_removed} → {forged_removed}"
        );
    }

    #[test]
    fn matchlock_heavy_ball_removes_poise() {
        let (mut s, dummy) = poised_dummy_sim(1);
        assert!(s.equip("tanegashima_std"));
        // Heavy: the ball leaves on startup frame 18 and crosses the dummy
        // (60 px ahead) within a couple of flight ticks.
        s.tick(&PlayerInput {
            heavy: true,
            ..PlayerInput::none()
        });
        for _ in 0..40 {
            s.tick(&PlayerInput::none());
        }
        let removed = 10_000.0 - dummy_poise(&s, dummy);
        // Tanegashima heavy poise_damage is 25 (weapons.ron).
        assert!(
            (removed - 25.0).abs() < 1e-3,
            "the heavy ball must carry its swing's poise damage, got {removed}"
        );
    }

    mod swap;

    #[test]
    fn swap_waits_for_the_first_idle_tick() {
        let mut s = sim(1);
        // Tick 1: light press starts the swing (and wave 0 spawns).
        s.tick(&PlayerInput {
            light: true,
            ..PlayerInput::none()
        });
        kill_all_enemies(&mut s);
        let duration = s.weapon_light.total_frames();
        for tick in 1..duration {
            s.tick(&PlayerInput {
                swap: tick == 1,
                ..PlayerInput::none()
            });
            assert!(s.swap_pending);
            assert_eq!(s.active, 0, "swap cut into the swing");
            assert_eq!(s.weapon_light.damage, 18);
        }
        s.tick(&PlayerInput::none());
        assert!(!s.swap_pending);
        assert_eq!(s.active, 1);
        assert_eq!(s.weapon_light.damage, 32);
    }
    // -- Shrine helpers ----------------------------------------------------

    /// Inject an unlocked shrine: the next tick is the first actionable one.
    fn shrine_open(s: &mut Sim, cards: [usize; 3]) {
        s.shrine = Some(Shrine {
            cards,
            cursor: 0,
            picked: None,
            frames: SHRINE_LOCKOUT_FRAMES,
        });
        s.shrine_move_prev_x = 0;
    }

    /// Clear room 1 and let the breather expire: the shrine opens on the
    /// 73rd tick (tick 1 spawns, ticks 2–73 are the 72-frame breather).
    fn cleared_room_with_shrine(seed: u64) -> Sim {
        let mut s = sim(seed);
        s.tick(&PlayerInput::none()); // wave 0 spawns
        assert!(s.wave.is_spawned());
        kill_all_enemies(&mut s);
        for _ in 0..WAVE_CLEAR_DELAY_FRAMES {
            s.tick(&PlayerInput::none());
        }
        assert!(s.shrine.is_some(), "the shrine opens after the breather");
        s
    }

    #[test]
    fn shrine_opens_after_cleared_room_with_three_distinct_cards() {
        let s = cleared_room_with_shrine(7);
        let shrine = s.shrine.expect("opened");
        assert_eq!(shrine.frames, 0, "opens with a full lockout ahead");
        assert_eq!(shrine.cursor, 0);
        assert_eq!(shrine.picked, None);
        assert_ne!(shrine.cards[0], shrine.cards[1]);
        assert_ne!(shrine.cards[0], shrine.cards[2]);
        assert_ne!(shrine.cards[1], shrine.cards[2]);
        for i in shrine.cards {
            assert!(i < s.content.upgrades.len(), "card index within upgrades");
        }
        // Same seed → same cards (the deterministic draw).
        let s2 = cleared_room_with_shrine(7);
        assert_eq!(s2.shrine.expect("opened").cards, shrine.cards);
    }

    #[test]
    fn world_freezes_while_shrine_open() {
        let mut s = cleared_room_with_shrine(1);
        let pos = s.player_pos();
        let enemies = s.living_enemies();
        let rooms = (s.wave.act_index, s.wave.wave_index);
        let frame0 = s.frame;
        for _ in 0..10 {
            s.tick(&PlayerInput {
                move_dir: Vec2::X,
                light: true,
                ..PlayerInput::none()
            });
        }
        assert_eq!(s.player_pos(), pos, "no movement while frozen");
        assert_eq!(s.living_enemies(), enemies);
        assert_eq!((s.wave.act_index, s.wave.wave_index), rooms);
        assert_eq!(s.frame - frame0, 10, "frames still advance");
        assert!(s.shrine.is_some());
    }

    #[test]
    fn shrine_lockout_swallows_mashing_then_acts() {
        let mut s = cleared_room_with_shrine(1);
        // 20 locked ticks: mashing light must not pick through the lockout.
        for i in 0..20 {
            s.tick(&PlayerInput {
                light: i % 2 == 0,
                ..PlayerInput::none()
            });
            assert!(
                s.shrine.expect("still open").picked.is_none(),
                "locked frame {i} picked nothing"
            );
        }
        // Last locked frame had light=false → the next press is a fresh edge.
        s.tick(&PlayerInput {
            light: true,
            ..PlayerInput::none()
        });
        let shrine = s.shrine.expect("shrine still open");
        assert_eq!(shrine.frames, 21);
        assert_eq!(shrine.picked, Some(0), "cursor starts at 0");
    }

    /// `picked` is the card's position, not its upgrade index: with cards
    /// whose indexes differ from their positions, picking the second card
    /// marks position 1.
    #[test]
    fn shrine_picked_is_the_position_not_the_upgrade_index() {
        let mut s = sim(1);
        shrine_open(&mut s, [5, 0, 7]);
        let right = PlayerInput {
            move_dir: Vec2::X,
            ..PlayerInput::none()
        };
        s.tick(&right); // nudge +1 → cursor 1
        assert_eq!(s.shrine.expect("open").cursor, 1);
        s.tick(&PlayerInput {
            light: true,
            ..PlayerInput::none()
        });
        assert_eq!(
            s.shrine.expect("open").picked,
            Some(1),
            "the second card is marked by position, not upgrade index 0"
        );
    }

    #[test]
    fn leaving_shrine_advances_to_next_room() {
        let mut s = sim(1);
        s.tick(&PlayerInput::none()); // wave 0 spawns
        assert_eq!(s.wave.wave_index, 0);
        kill_all_enemies(&mut s);
        shrine_open(&mut s, [6, 7, 8]);
        // Pick (light), then leave (interact).
        s.tick(&PlayerInput {
            light: true,
            ..PlayerInput::none()
        });
        assert!(s.shrine.is_some(), "pick keeps the shrine open");
        s.tick(&PlayerInput {
            interact: true,
            ..PlayerInput::none()
        });
        assert!(s.shrine.is_none(), "second press leaves");
        assert_eq!(s.wave.wave_index, 1, "room 2 is next");
        assert!(!s.wave.is_spawned());
        // The following tick spawns room 2: 2 spears + 2 gunners.
        s.tick(&PlayerInput::none());
        assert_eq!(s.living_enemies(), 4);
        assert!(s.wave.is_spawned());
    }

    #[test]
    fn shrine_cursor_taps_and_clamps() {
        let mut s = sim(1);
        shrine_open(&mut s, [6, 7, 8]);
        let right = PlayerInput {
            move_dir: Vec2::X,
            ..PlayerInput::none()
        };
        s.tick(&right); // nudge +1 → cursor 1
        assert_eq!(s.shrine.expect("open").cursor, 1);
        s.tick(&right); // held: edge-triggered per direction → no second move
        assert_eq!(s.shrine.expect("open").cursor, 1);
        s.tick(&PlayerInput::none()); // release
        s.tick(&right); // fresh press → cursor 2
        assert_eq!(s.shrine.expect("open").cursor, 2);
        s.tick(&PlayerInput::none());
        s.tick(&right);
        assert_eq!(
            s.shrine.expect("open").cursor,
            2,
            "clamped at the last card"
        );
        let left = PlayerInput {
            move_dir: Vec2::NEG_X,
            ..PlayerInput::none()
        };
        s.tick(&left);
        assert_eq!(s.shrine.expect("open").cursor, 1);
    }

    #[test]
    fn shrine_affix_card_stacks_on_active_slot() {
        let mut s = sim(1);
        s.tick(&PlayerInput::none());
        kill_all_enemies(&mut s);
        shrine_open(&mut s, [6, 7, 8]); // affix_keen, affix_break, affix_tempo
        s.tick(&PlayerInput {
            light: true,
            ..PlayerInput::none()
        });
        let shrine = s.shrine.expect("open");
        assert_eq!(shrine.picked, Some(0), "cursor 0 picks affix_keen");
        assert_eq!(s.arsenal[0].affixes.keen, 1);
        assert_eq!(s.arsenal[1].affixes.keen, 0, "inactive slot untouched");
        assert_eq!(s.weapon_light.damage, 21, "18 × 1.15 rounded");
        // A second light press would leave — but interact leaves too.
        s.tick(&PlayerInput {
            interact: true,
            ..PlayerInput::none()
        });
        assert!(s.shrine.is_none(), "second press leaves");
    }

    #[test]
    fn shrine_seal_card_banks_material() {
        let mut s = sim(1);
        s.tick(&PlayerInput::none());
        kill_all_enemies(&mut s);
        shrine_open(&mut s, [0, 1, 2]); // seal_thunder, seal_fire, seal_wind
        s.tick(&PlayerInput {
            interact: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.shrine.expect("open").picked, Some(0));
        assert_eq!(
            s.economy.items,
            vec![DropKind::ElementSeal(Element::Thunder)]
        );
    }

    #[test]
    fn shrine_swap_toggles_active_weapon() {
        let mut s = sim(1);
        shrine_open(&mut s, [6, 7, 8]);
        assert_eq!(s.weapon_light.damage, 18);
        s.tick(&PlayerInput {
            swap: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.active, 1);
        assert_eq!(s.weapon_light.damage, 32, "odachi active");
        s.tick(&PlayerInput::none());
        s.tick(&PlayerInput {
            swap: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.active, 0);
        assert_eq!(s.weapon_light.damage, 18);
    }
    #[test]
    fn shrine_heavy_forges_active_slot_once_per_press() {
        let mut s = sim(1);
        shrine_open(&mut s, [6, 7, 8]);
        s.economy.koban = 100;
        s.economy.soulfire = 50;
        // First heavy press: level 1 → 2 for 30 koban + 8 soul-fire.
        s.tick(&PlayerInput {
            heavy: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.arsenal[0].level, 2);
        assert_eq!((s.economy.koban, s.economy.soulfire), (70, 42));
        assert_eq!(s.weapon_light.damage, 20, "lv2 common +10%");
        // Held heavy produces no second edge.
        s.tick(&PlayerInput {
            heavy: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.arsenal[0].level, 2, "held heavy does not re-trigger");
        // Release + press: level 2 → 3 for 60 koban + 16 soul-fire.
        s.tick(&PlayerInput::none());
        s.tick(&PlayerInput {
            heavy: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.arsenal[0].level, 3);
        assert_eq!((s.economy.koban, s.economy.soulfire), (10, 26));
        // At max level the anvil is Done — nothing more is spent.
        s.tick(&PlayerInput::none());
        s.tick(&PlayerInput {
            heavy: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.arsenal[0].level, 3);
        assert_eq!((s.economy.koban, s.economy.soulfire), (10, 26));
        let snap = s.snapshot();
        assert_eq!(snap.shrine.expect("shrine").forge, ForgeStep::Done);
        assert!(s.shrine.is_some(), "forging keeps the shrine open");
    }

    #[test]
    fn shrine_heavy_evolves_level_three_weapon() {
        let mut s = sim(1);
        shrine_open(&mut s, [6, 7, 8]);
        s.arsenal[0].level = 3;
        s.economy
            .items
            .push(DropKind::ElementSeal(Element::Thunder));
        let super_thunder =
            weapon_index(&s.content, "super_thunder_naginata").expect("super_thunder");
        s.tick(&PlayerInput {
            heavy: true,
            ..PlayerInput::none()
        });
        assert_eq!(s.arsenal[0].weapon, super_thunder, "evolved into the super");
        assert_eq!(s.arsenal[0].level, 3, "level carries over");
        assert!(s.economy.items.is_empty(), "seal consumed");
        assert_eq!(s.weapon_light.damage, 30, "super base light damage");
    }

    #[test]
    fn shrine_skipped_when_fewer_than_three_cards_eligible() {
        let mut s = Sim::new(small_content(), RunSeed(1));
        assert!(!s.open_shrine(), "two eligible cards → no shrine");
        assert!(s.shrine.is_none());
    }

    #[test]
    fn final_room_ends_the_run_without_a_shrine() {
        let mut s = sim(1);
        s.wave.act_index = 2;
        s.wave.wave_index = 3; // act 3 has 4 waves: this is the last room
        assert!(s.wave.is_final_room(&s.content));
        s.tick(&PlayerInput::none()); // boss room spawns
        assert_eq!(s.living_enemies(), 3, "boss_warlord + 2 red_oni");
        kill_all_enemies(&mut s);
        for _ in 0..WAVE_CLEAR_DELAY_FRAMES {
            s.tick(&PlayerInput::none());
        }
        assert!(s.run_over, "the run ends");
        assert!(s.victory, "by clearing every act");
        assert!(s.shrine.is_none(), "no shrine after the final room");
    }
}
