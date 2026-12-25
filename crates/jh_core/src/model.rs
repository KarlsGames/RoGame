//! Pure data model: enums and RON-serializable definitions for weapons,
//! enemies, waves, and upgrades (spec §6, §7).
//!
//! These are *data*, not runtime state. The sim loads them from
//! `assets/data/*.ron` via [`crate::loader`] and resolves string ids to
//! indices at load time.

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Shared enums
// ---------------------------------------------------------------------------

/// Weapon power tier (spec §6.1–6.3): 普通 / 超級 / 究極.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeaponTier {
    /// Steel-forged baseline (5 weapons).
    Common,
    /// Elemental evolution (3 weapons).
    Super,
    /// Mythic awakening (3 weapons).
    Ultimate,
}

/// Elemental imprint / weapon element (spec §6.2, §5.3 shrine seals).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Element {
    Thunder,
    Fire,
    Wind,
}

/// Mythic scrolls required for ultimate evolution (spec §6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollKind {
    /// 【龍脈殘卷】Dragon-vein remnant scroll.
    DragonVein,
    /// 【鬼神殘卷】Demon-god remnant scroll.
    DemonGod,
    /// 【天照殘卷】Sunfire (Amaterasu) remnant scroll.
    Sunfire,
}

/// Body weight class → bounce restitution (spec §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BodyWeight {
    /// Light flyer / lantern: restitution 0.42.
    Light,
    /// Standard soldier: restitution 0.28.
    #[default]
    Medium,
    /// Heavy brute / boss: restitution 0.10.
    Heavy,
}

/// Enemy roster tier (spec §7.1 regular vs §7.2 elite/boss).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnemyCategory {
    /// Regular foot soldiers and minor yokai (6).
    Regular,
    /// Elite yokai and stage bosses (6).
    Elite,
}

/// Combo grade tier and its soul-fire / koban multiplier (spec §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComboGrade {
    /// 丙 — base.
    Bing,
    /// 乙 — 1.25×.
    Yi,
    /// 甲 — 1.5×.
    Jia,
    /// 極 — 1.9×.
    Ji,
    /// 修羅 — 2.5×.
    Xiuluo,
}

impl ComboGrade {
    /// Direct multiplier applied to soul-fire and koban drops (spec §5.3).
    #[must_use]
    pub const fn multiplier(self) -> f32 {
        match self {
            Self::Bing => 1.0,
            Self::Yi => 1.25,
            Self::Jia => 1.5,
            Self::Ji => 1.9,
            Self::Xiuluo => 2.5,
        }
    }

    /// Minimum hit-count thresholds for each grade. Tunable design values;
    /// the spec fixes the multipliers but not the hit breakpoints.
    pub const HIT_THRESHOLDS: [u32; 5] = [0, 5, 10, 20, 35];

    /// Resolve a live combo hit-count into a grade.
    #[must_use]
    pub const fn from_hits(hits: u32) -> Self {
        let t = Self::HIT_THRESHOLDS;
        if hits >= t[4] {
            Self::Xiuluo
        } else if hits >= t[3] {
            Self::Ji
        } else if hits >= t[2] {
            Self::Jia
        } else if hits >= t[1] {
            Self::Yi
        } else {
            Self::Bing
        }
    }
}

// ---------------------------------------------------------------------------
// Weapons (spec §6)
// ---------------------------------------------------------------------------

/// One swing's frame + physics envelope. Mirrors the per-attack columns of the
/// spec §6 tables; consumed by `jh_combat` to build a runtime `FrameData`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AttackProfile {
    /// 前搖 startup frames (60 FPS).
    pub startup_frames: u16,
    /// 有效 active (hitbox live) frames.
    pub active_frames: u16,
    /// 後搖 recovery frames.
    pub recovery_frames: u16,
    /// Base damage.
    pub damage: i32,
    /// Reach in px from the swing origin.
    pub range_px: f32,
    /// Base knockback impulse (scaled by mass in spec §4.3).
    pub knockback_impulse: f32,
    /// Hitstop顿幀 on a confirmed hit.
    pub hitstop_frames: u8,
    /// Poise (韌性) damage dealt; breaks enemy guard at threshold.
    #[serde(default)]
    pub poise_damage: f32,
    /// Upward Z velocity applied on hit (launch / 挑飛), px/s.
    #[serde(default)]
    pub launch_z: f32,
}

/// How a super/ultimate weapon is forged at the anvil (spec §6.2–6.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvolutionRecipe {
    /// Base weapon ids that may evolve into this weapon (any one matches).
    pub from_weapons: Vec<String>,
    /// Required level on the base weapon.
    pub from_level: u8,
    /// Required material: an elemental seal or a mythic scroll.
    pub material: EvolutionMaterial,
}

/// The material half of an [`EvolutionRecipe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionMaterial {
    /// An elemental imprint seal, e.g. 【雷印】.
    Seal(Element),
    /// A mythic remnant scroll, e.g. 【龍脈殘卷】.
    Scroll(ScrollKind),
}

/// A weapon definition loaded from `weapons.ron`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponDef {
    /// Stable snake_case id, e.g. `katana_iron`.
    pub id: String,
    /// Display name (CJK), e.g. 打刀・黑鐵.
    pub name: String,
    pub tier: WeaponTier,
    /// Elemental affinity; [`Element`] is informational for non-elemental.
    #[serde(default)]
    pub element: Option<Element>,
    /// Light-attack (J / LMB) envelope.
    pub light: AttackProfile,
    /// Heavy-attack / special (K / RMB) envelope.
    pub heavy: AttackProfile,
    /// Free-form trait notes from the spec (balanced, parry+2f, etc.).
    #[serde(default)]
    pub traits: Vec<String>,
    /// Anvil evolution recipe; `None` for baseline common weapons.
    #[serde(default)]
    pub evolution: Option<EvolutionRecipe>,
}

// ---------------------------------------------------------------------------
// Enemies (spec §7)
// ---------------------------------------------------------------------------

/// The 12 special-mechanic tags used by `assets/data/enemies.ron` (spec §7),
/// in file order. The loader rejects any `EnemyBehavior.special` outside this
/// list; `jh_sim::specials::EnemySpecial` mirrors it one variant per string.
pub const ENEMY_SPECIAL_TAGS: [&str; 12] = [
    "thrust",
    "aimed_shot",
    "teleport_backstab",
    "block_first",
    "windmill_sweep",
    "self_destruct",
    "dive_kick",
    "rolling_charge_wall_bounce_x2",
    "ice_zone_and_spikes",
    "shockwave",
    "fox_fire_bullet_hell",
    "iai_summon_and_sword_rain",
];

/// Default `EnemyBehavior.attack_damage` for a data file that omits the
/// field: the generic enemy hit damage. Spec §7 gives no per-enemy damage
/// numbers; ours.
pub const DEFAULT_ENEMY_ATTACK_DAMAGE: i32 = 8;

fn default_attack_damage() -> i32 {
    DEFAULT_ENEMY_ATTACK_DAMAGE
}

/// AI behaviour hints + telegraph, loaded from `enemies.ron`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnemyBehavior {
    /// Telegraph length (white-light pull / red flash), frames.
    pub telegraph_frames: u16,
    /// Preferred engagement range in px.
    pub attack_range_px: f32,
    /// Ranged units consume the ranged attack-token quota (spec §5.1).
    pub ranged: bool,
    /// Per-enemy attack damage carried by the melee swing and the ranged
    /// ball. A file that omits the field loads
    /// [`DEFAULT_ENEMY_ATTACK_DAMAGE`].
    #[serde(default = "default_attack_damage")]
    pub attack_damage: i32,
    /// Optional special-mechanic tag, e.g. `wall_bounce_x2`, `self_destruct`,
    /// `dive_kick`, `block_first`, `summon`, `bullet_hell`.
    #[serde(default)]
    pub special: Option<String>,
    /// Hover altitude in px for floating units (提燈小僧 90, 鴉天狗 110);
    /// `0.0` for ground units.
    #[serde(default)]
    pub hover_z_px: f32,
}

/// A special drop beyond koban/soul-fire (spec §7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropKind {
    /// 飯糰 — heals a small amount.
    Onigiri,
    /// 鍛造鐵砧券 — anvil ticket (red oni guaranteed drop).
    AnvilTicket,
    /// An elemental imprint seal.
    ElementSeal(Element),
    /// A mythic remnant scroll.
    MythicScroll(ScrollKind),
    /// 緋紅魂玉 — crimson soul orb (perfect-parry reward, +6% HP).
    SoulOrb,
}

/// Drop table rolled on enemy death (spec §7 tables).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct DropTable {
    /// 小判 koban coins.
    #[serde(default)]
    pub koban: u16,
    /// 魂火 soul-fire.
    #[serde(default)]
    pub soulfire: u16,
    /// Guaranteed special drops.
    #[serde(default)]
    pub special: Vec<DropKind>,
}

/// An enemy / yokai definition loaded from `enemies.ron`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnemyDef {
    /// Stable snake_case id, e.g. `red_oni`.
    pub id: String,
    /// Display name (CJK), e.g. 赤鬼.
    pub name: String,
    pub category: EnemyCategory,
    pub hp: i32,
    /// Ground move speed, px/s.
    pub move_speed_px_s: f32,
    /// Rigid-body mass (drives knockback scaling, spec §4.3).
    pub mass: f32,
    /// Poise / 韌性; depletes before a guard break / stagger.
    pub poise: f32,
    /// Weight class → bounce restitution.
    #[serde(default)]
    pub weight: BodyWeight,
    pub behavior: EnemyBehavior,
    #[serde(default)]
    pub drops: DropTable,
}

// ---------------------------------------------------------------------------
// Waves / acts (spec §1 three acts)
// ---------------------------------------------------------------------------

/// One enemy group within a wave.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveSpawn {
    /// Must resolve to an [`EnemyDef`] id.
    pub enemy_id: String,
    pub count: u16,
}

/// A single combat wave (room) within an act.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WaveDef {
    #[serde(default)]
    pub spawns: Vec<WaveSpawn>,
}

/// An act: 外郭木橋 → 城下町焰巷 → 天守修羅壇 (spec §1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActDef {
    pub id: String,
    /// Display name (CJK).
    pub name: String,
    #[serde(default)]
    pub waves: Vec<WaveDef>,
}

// ---------------------------------------------------------------------------
// Upgrades / shrine cards (spec §5.3)
// ---------------------------------------------------------------------------

/// What a shrine card grants.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpgradeKind {
    /// A 質變詞綴 (quality mutator affix) applied to a weapon.
    Affix,
    /// An elemental imprint seal (雷/焰/風印) used in super evolution.
    Seal(Element),
    /// A mythic remnant scroll (龍脈/鬼神/天照殘卷) used in ultimate evolution.
    Scroll(ScrollKind),
}

/// A three-choice forging shrine card (spec §5.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpgradeDef {
    pub id: String,
    /// Display name (CJK).
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub kind: UpgradeKind,
}

// ---------------------------------------------------------------------------
// Content bundle
// ---------------------------------------------------------------------------

/// All loaded content, with id→index resolution. Small N (11 weapons / 12
/// enemies) so linear lookup is fine and avoids a `HashMap` dependency.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct GameContent {
    #[serde(default)]
    pub weapons: Vec<WeaponDef>,
    #[serde(default)]
    pub enemies: Vec<EnemyDef>,
    #[serde(default)]
    pub acts: Vec<ActDef>,
    #[serde(default)]
    pub upgrades: Vec<UpgradeDef>,
}

impl GameContent {
    /// Look up a weapon by id.
    #[must_use]
    pub fn weapon(&self, id: &str) -> Option<&WeaponDef> {
        self.weapons.iter().find(|w| w.id == id)
    }

    /// Look up an enemy by id.
    #[must_use]
    pub fn enemy(&self, id: &str) -> Option<&EnemyDef> {
        self.enemies.iter().find(|e| e.id == id)
    }

    /// Look up an act by id.
    #[must_use]
    pub fn act(&self, id: &str) -> Option<&ActDef> {
        self.acts.iter().find(|a| a.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combo_grade_multipliers_match_spec() {
        assert_eq!(ComboGrade::Bing.multiplier(), 1.0);
        assert_eq!(ComboGrade::Yi.multiplier(), 1.25);
        assert_eq!(ComboGrade::Jia.multiplier(), 1.5);
        assert_eq!(ComboGrade::Ji.multiplier(), 1.9);
        assert_eq!(ComboGrade::Xiuluo.multiplier(), 2.5);
    }

    #[test]
    fn combo_grade_from_hits_monotonic() {
        assert_eq!(ComboGrade::from_hits(0), ComboGrade::Bing);
        assert_eq!(ComboGrade::from_hits(5), ComboGrade::Yi);
        assert_eq!(ComboGrade::from_hits(10), ComboGrade::Jia);
        assert_eq!(ComboGrade::from_hits(20), ComboGrade::Ji);
        assert_eq!(ComboGrade::from_hits(35), ComboGrade::Xiuluo);
        assert_eq!(ComboGrade::from_hits(999), ComboGrade::Xiuluo);
    }
}
