//! Render snapshot (spec §2.6, §4.1): the per-frame, renderer-agnostic view of
//! the simulation. `jh_app`'s headless runner emits these over the snapshot
//! channel; the GPUI renderer (a follow-up) consumes the same struct to draw.
//!
//! World → screen projection follows spec §4.1:
//! `screen_y = world_y - pos_z * Z_PROJECTION - cam_y`.

use glam::Vec2;

use jh_core::constants::Z_PROJECTION;
use jh_core::model::{ComboGrade, DropKind};

use crate::entity::{ProjectileKind, Side};
use crate::forge::{Affixes, ForgeStep};

/// One simulation event of the frame (spec §2.6): the renderer and the tests
/// consume the same feed. `to` is the event's target point; it equals `pos`
/// except for [`EventKind::Chain`] (a pull from `pos` toward `to`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimEvent {
    /// What happened.
    pub kind: EventKind,
    /// Where it happened (world X-Y, px).
    pub pos: Vec2,
    /// The event's target point (world X-Y, px); `== pos` except for Chain.
    pub to: Vec2,
}

/// The 24 kinds of simulation event (spec §2.6 event feed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    /// A light attack landed on an enemy.
    LightHit,
    /// A heavy attack landed on an enemy.
    HeavyHit,
    /// A parry succeeded.
    Parry,
    /// A dodge roll began (i-frames).
    Dodge,
    /// The player took damage (melee, projectile, burn tick, or a
    /// 提燈小僧 burst).
    PlayerHurt,
    /// An enemy died (before its drops are reaped).
    EnemyDeath,
    /// A knocked-back fighter bounced off the arena wall.
    WallBounce,
    /// A gun fired (muzzle position).
    GunShot,
    /// A chain pull dragged a combatant from `pos` toward `to`.
    Chain,
    /// A burning enemy exploded / detonated.
    Detonate,
    /// A drop was collected by the player.
    Pickup,
    /// The player swapped arsenal slots (input or shrine edge).
    Swap,
    /// The forging shrine opened.
    ShrineOpen,
    /// A shrine upgrade card was picked.
    CardPicked,
    /// The anvil was used to forge (level up).
    Forged,
    /// A weapon evolved.
    Evolved,
    /// A swing began (light or heavy, player or enemy).
    Swing,
    /// An 奧義 finisher beat: the gauge-spending heavy swing began, or one
    /// of its hits landed on a target.
    Finisher,
    /// A fire weapon ignited a burning board / area at `pos`.
    FireIgnite,
    /// A chain-lightning bolt jumped from `pos` to `to`.
    ChainJump,
    /// A 天照日輪戟 talisman stopped an enemy shot at `pos`
    /// (`six_talismans_block_barrage`, spec §6).
    TalismanBlock,
    /// A 影眾忍者 vanished from `pos` and reappeared behind the player
    /// (`teleport_backstab`, spec §7): one event per place — the spot he
    /// left and the spot he arrived at. The renderer ignores the feed for
    /// this kind (the vanish is the tell).
    Teleport,
    /// A light attack was stopped by a raised guard (`block_first`, spec §7,
    /// 骸骨武士) at `pos`: the hit dealt nothing — no damage, no hitstun,
    /// no weapon effects. The guard then drops for
    /// [`crate::specials::BLOCK_GUARD_DOWN_FRAMES`] frames.
    Block,
    /// A 提燈小僧's fuse burned out and burst at `pos` (`self_destruct`,
    /// spec §7): every combatant whose circle touches the burst radius was
    /// hit — the player at the spirit's full attack damage (dodged by
    /// i-frames, never parried), every other enemy at half. The spirit dies
    /// by its own burst.
    Explosion,
    /// 場景物件被打破（燈籠碎裂、油桶點燃、木柱折斷）。
    PropBreak,
    /// 木柱落地：`pos` 是柱腳，`to` 是柱頂落點。
    Collapse,
    /// 精準閃避成功，斷層時間開始。
    FaultTime,
    /// A spent prop flies from pos to the struck enemy at to.
    RubbleStrike,
    RiftOpen,
    RiftStart,
    RiftWon,
    RiftLost,
}

/// Coarse action label for rendering / verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionLabel {
    /// Idle / moving.
    Idle,
    /// Mid-swing.
    Attack,
    /// Dodging (i-frames).
    Dodge,
    /// Parrying.
    Parry,
    /// Staggered.
    Hitstun,
    /// Dead.
    Dead,
    /// Winding up (telegraph tell).
    Telegraph,
}

/// The swing in flight (spec §2.6): `Some` only while the combatant is in
/// `Action::Attack`, so the renderer can draw the right slash — heavy or
/// light — from the FIRST frame of the swing instead of guessing from later
/// hit events. Plain copies of the running attack; no new simulation state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SwingSnapshot {
    /// True for the player's heavy swing only; every enemy swing is false.
    pub heavy: bool,
    /// 奧義 latch (spec §1): true while this swing is the gauge-spending
    /// finisher; player only.
    pub finisher: bool,
    /// Distance (px) from the attacker's centre to the farthest point the
    /// swing's hit test can reach, traits that widen the swing included;
    /// for the matchlock, the ball's max travel.
    pub reach_px: f32,
    /// Frames since the swing started; +1 per unfrozen frame, held put
    /// while the attacker is frozen in hitstop.
    pub elapsed: u16,
    /// 前搖 startup frames of the swing's frame data.
    pub startup: u16,
    /// 有效 active frames.
    pub active: u16,
    /// 後搖 recovery frames.
    pub recovery: u16,
}

/// Screen-space snapshot of one fighter.
#[derive(Debug, Clone, PartialEq)]
pub struct CombatantSnapshot {
    /// Stable entity id (`slotmap::Key::data(&key).as_ffi()`), for the
    /// renderer to key sprite caches per entity.
    pub id: u64,
    /// Projected screen position (px).
    pub screen_pos: Vec2,
    /// World X-Y position (px).
    pub world_pos: Vec2,
    /// Height above ground (px).
    pub z: f32,
    /// Normalized facing.
    pub facing: Vec2,
    /// Current hp.
    pub hp: i32,
    /// Max hp.
    pub max_hp: i32,
    /// Coarse action state.
    pub action: ActionLabel,
    /// True while the telegraph tell should be drawn.
    pub telegraphing: bool,
    /// Fraction of the current wind-up, independent of idle time.
    pub telegraph_progress: f32,
    /// 火繩槍足輕 aimed shot (spec §7, `aimed_shot`): the gunner's aim
    /// direction — `Some` (unit vector) while he winds up, `None` after the
    /// shot, on hitstun, on death, and for every other fighter.
    pub aim: Option<Vec2>,
    /// The swing in flight, `Some` only while attacking; `None` in every
    /// other state (idle / dodge / parry / hitstun / dead).
    pub swing: Option<SwingSnapshot>,
    /// Hitstop freeze frames remaining on this fighter (spec §5.2); 0 when
    /// not frozen.
    pub hitstop: u8,
    /// True for the player.
    pub is_player: bool,
    /// True when this fighter attacks from range (enemy: a ranged unit;
    /// player: a gun equipped) — the renderer shows muzzle flashes / tracers
    /// instead of the melee slash (spec §6.1).
    pub ranged: bool,
    /// Index into `GameContent::enemies` for enemy sprite selection; `None`
    /// for the player.
    pub def_index: Option<usize>,
    /// True while the burn status is active (spec §6).
    pub burning: bool,
    /// True while the shock status is active (spec §6).
    pub shocked: bool,
    /// True while the 骸骨武士's guard is raised (`block_first`, spec §7) —
    /// the renderer shows the block stance; a light hit is stopped by it.
    pub guarding: bool,
}

/// Which kind of drop, for sprite selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropLabel {
    /// 小判.
    Koban,
    /// 魂火.
    Soulfire,
    /// 飯糰.
    Onigiri,
    /// An elemental seal.
    Seal,
    /// A mythic scroll.
    Scroll,
    /// 緋紅魂玉.
    SoulOrb,
    /// Anvil ticket.
    AnvilTicket,
    /// 金色魂火 golden fire — the 天照日輪戟 heavy-kill heal pickup (spec §6).
    GoldenFire,
}

/// Screen-space snapshot of one drop.
#[derive(Debug, Clone, PartialEq)]
pub struct DropSnapshot {
    /// Stable entity id (`slotmap::Key::data(&key).as_ffi()`).
    pub id: u64,
    /// Projected screen position (px).
    pub screen_pos: Vec2,
    /// World X-Y position on the 2.5D ground plane (px).
    pub world_pos: Vec2,
    /// Height above ground (px).
    pub z: f32,
    /// Sprite kind.
    pub kind: DropLabel,
    /// True while magnet-flying toward the player.
    pub magnetized: bool,
}

/// Screen-space snapshot of one projectile.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectileSnapshot {
    /// Stable entity id (`slotmap::Key::data(&key).as_ffi()`), like the other
    /// snapshots: the renderer keys muzzle flashes on it, so a reflected ball
    /// (same id) never re-flashes.
    pub id: u64,
    /// Projected screen position (px).
    pub screen_pos: Vec2,
    /// World X-Y position on the 2.5D ground plane (px).
    pub world_pos: Vec2,
    /// Height above ground (px).
    pub z: f32,
    /// Velocity direction (for the tracer).
    pub vel: Vec2,
    /// True when the ball belongs to the player (`Side::Player`) — the
    /// renderer anchors its muzzle flash on the shooter's pose, not at the
    /// sighting point on the ground.
    pub from_player: bool,
    /// Ball or dragon bolt — the renderer picks the projectile sprite
    /// (spec §6 `third_hit_golden_dragon_pierce`).
    pub kind: ProjectileKind,
}

/// Which kind of lingering zone, for sprite selection (spec §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoneLabel {
    /// 炎地 burning ground.
    Fire,
    /// 微型龍捲風 micro tornado.
    Tornado,
    /// 居合 burst — the delayed iai zone of `ultimate_yellow_dragon_5hit_iai`
    /// (spec §6).
    Iai,
    /// 虛空黑洞 void hole — the lingering pull zone of
    /// `void_gravity_black_hole` (spec §6).
    VoidHole,
    /// 冰霧減速帶 ice field — the slowing cast of the 雪女
    /// (`ice_zone_and_spikes`, spec §7).
    IceField,
    /// 延遲冰錐 delayed icicle — the falling spike of the 雪女's icicle
    /// rain (`ice_zone_and_spikes`, spec §7).
    Icicle,
    Shockwave,
}

/// Screen-space snapshot of one lingering zone (spec §6).
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneSnapshot {
    /// Stable entity id (`slotmap::Key::data(&key).as_ffi()`).
    pub id: u64,
    /// Projected screen position of the centre (px).
    pub screen_pos: Vec2,
    /// World X-Y position on the 2.5D ground plane (px).
    pub world_pos: Vec2,
    /// Radius (px); the renderer scales the effect to it.
    pub radius_px: f32,
    /// Sprite kind.
    pub kind: ZoneLabel,
    /// True once the zone is active (past its warm-up delay).
    pub active: bool,
    /// Owner side — a zone never hurts its own side.
    pub side: Side,
    /// Remaining harmless warm-up frames before the zone becomes active
    /// (counts down while inactive; 0 once active).
    pub delay_frames: u16,
    /// Remaining life frames once active (full `life_frames` while warming up).
    pub life_frames: u16,
}

/// Screen-space snapshot of one orbiting 天照日輪戟 talisman
/// (`six_talismans_block_barrage`, spec §6).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TalismanSnapshot {
    /// Projected screen position of the centre (px).
    pub screen_pos: Vec2,
    /// World X-Y position on the 2.5D ground plane (px).
    pub world_pos: Vec2,
}

/// Head-up-display numbers (spec §5.3 economy + §1 run state).
#[derive(Debug, Clone, PartialEq)]
pub struct HudSnapshot {
    pub review: crate::WaveReview,
    pub rift_left: Option<u16>,
    pub rift_choice: bool,
    pub shards: u32,
    pub medal: Option<crate::Medal>,
    pub run_medals: [Option<crate::Medal>; crate::RUN_WAVE_COUNT],
    pub act_medal: Option<crate::Medal>,
    pub precision_frames: u16,
    pub swap_pending: bool,
    /// Player hp.
    pub hp: i32,
    /// Player max hp.
    pub max_hp: i32,
    /// 奧義 special gauge, `0.0..=1.0`.
    pub special_gauge: f32,
    /// Current combo grade.
    pub combo_grade: ComboGrade,
    /// Current combo hit count.
    pub combo_hits: u32,
    /// 魂火 soul-fire banked.
    pub soulfire: u32,
    /// 小判 koban banked.
    pub koban: u32,
    /// Current act index (0-based).
    pub act: usize,
    /// Current wave index within the act (0-based).
    pub wave: usize,
    /// Enemies still alive.
    pub enemies_alive: usize,
    /// The two arsenal slots (spec §1), slot 0 first.
    pub weapons: [WeaponSnapshot; 2],
    /// Which arsenal slot is active (`0..=1`).
    pub active: usize,
}

/// One arsenal slot, for the weapon HUD (spec §1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeaponSnapshot {
    /// Index into `GameContent::weapons`.
    pub weapon: usize,
    /// Forge level, `1..=3` (spec §6).
    pub level: u8,
}

/// The open forging shrine (spec §5.3) — data only, no strings; the renderer
/// looks up card art / labels from `GameContent` by index.
#[derive(Debug, Clone, PartialEq)]
pub struct ShrineSnapshot {
    /// The three offered card indices (`GameContent::upgrades`).
    pub cards: [usize; 3],
    /// Highlighted card, `0..=2`.
    pub cursor: usize,
    /// The position (`0..=2`) of the card already picked, if any.
    pub picked: Option<usize>,
    /// What one heavy press would do right now (live anvil preview).
    pub forge: ForgeStep,
    /// Affix stacks on the active slot.
    pub affixes: Affixes,
    /// Banked seals `[thunder, fire, wind]`.
    pub seals: [u8; 3],
    /// Banked scrolls `[dragon_vein, demon_god, sunfire]`.
    pub scrolls: [u8; 3],
    /// Banked anvil tickets.
    pub tickets: usize,
}

/// Camera state (spec §5.2 screen shake / slow-mo zoom).
#[derive(Debug, Clone, PartialEq)]
pub struct CameraSnapshot {
    /// Camera world position (center of view).
    pub pos: Vec2,
    /// Decaying shake offset (px).
    pub shake: Vec2,
    /// Zoom factor (1.0 = neutral; parry slow-mo may push to 1.04).
    pub zoom: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapSnapshot {
    pub selected: usize,
    pub unlocked: [bool; 3],
    pub best: [Option<crate::Medal>; crate::RUN_WAVE_COUNT],
    pub shards: u32,
}

impl Default for MapSnapshot {
    fn default() -> Self {
        Self {
            selected: 0,
            unlocked: [true, false, false],
            best: [None; crate::RUN_WAVE_COUNT],
            shards: 0,
        }
    }
}

impl MapSnapshot {
    pub fn cycle(&mut self) -> bool {
        for step in 1..self.unlocked.len() {
            let act = (self.selected + step) % self.unlocked.len();
            if self.unlocked[act] {
                self.selected = act;
                return true;
            }
        }
        false
    }
}

/// One frame of renderer-agnostic simulation output.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderSnapshot {
    pub map: Option<MapSnapshot>,
    pub rift: Option<crate::RiftSnapshot>,
    pub cursed: bool,
    pub fox_reward: bool,
    pub crest_level: u8,
    pub asura: bool,
    pub asura_unlocked: bool,
    /// Simulation frame (monotonic, 60 Hz).
    pub frame: u32,
    /// All combatants (player + enemies), draw-ordered by the renderer.
    pub combatants: Vec<CombatantSnapshot>,
    /// All drops.
    pub drops: Vec<DropSnapshot>,
    /// All projectiles.
    pub projectiles: Vec<ProjectileSnapshot>,
    /// All lingering zones (fire / micro tornado), spec §6.
    pub zones: Vec<ZoneSnapshot>,
    /// The six 天照日輪戟 talismans (`six_talismans_block_barrage`, spec §6):
    /// visible ring positions while the halberd is active; `None` for a
    /// talisman that rests or while another weapon is equipped.
    pub talismans: [Option<TalismanSnapshot>; 6],
    /// 本幕的可破壞物件，含殘骸。
    pub props: Vec<crate::props::PropSnapshot>,
    /// The events fired this frame (spec §2.6), cleared at the start of each
    /// tick and cloned from the sim's private buffer.
    pub events: Vec<SimEvent>,
    /// HUD numbers.
    pub hud: HudSnapshot,
    /// Camera.
    pub camera: CameraSnapshot,
    /// True during parry slow-motion (spec §5.3).
    pub slowmo: bool,
    /// Highest hitstop freeze across entities this frame (for the renderer).
    pub hitstop_frames: u8,
    /// True once the run has ended (death or victory) — tells the renderer
    /// how the run ended.
    pub run_over: bool,
    /// True when the run ended with all acts cleared (not on player death).
    pub victory: bool,
    /// The open forging shrine, if any (spec §5.3).
    pub shrine: Option<ShrineSnapshot>,
}

impl RenderSnapshot {
    /// Project a world X-Y position + height to screen space given a camera.
    #[must_use]
    pub fn project(world_xy: Vec2, z: f32, cam: Vec2) -> Vec2 {
        Vec2::new(world_xy.x - cam.x, world_xy.y - z * Z_PROJECTION - cam.y)
    }

    /// Map a [`DropKind`] + payload to its sprite label.
    #[must_use]
    pub fn drop_label(kind: &DropKind) -> DropLabel {
        match kind {
            DropKind::Onigiri => DropLabel::Onigiri,
            DropKind::AnvilTicket => DropLabel::AnvilTicket,
            DropKind::ElementSeal(_) => DropLabel::Seal,
            DropKind::MythicScroll(_) => DropLabel::Scroll,
            DropKind::SoulOrb => DropLabel::SoulOrb,
        }
    }
}
