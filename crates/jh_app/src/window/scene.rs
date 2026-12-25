//! Stage painting: parallax layers, fighters on the oblique deck, slash arcs,
//! hit bursts and weather. All artwork comes from [`Art`]; this file only
//! decides what goes where on a given frame.

use std::collections::{HashMap, HashSet};
use std::f32::consts::{PI, TAU};
use std::rc::Rc;

use glam::{Vec2, vec2};
use gpui::{
    Background, Bounds, ContentMask, Corners, Hsla, PathBuilder, Pixels, Window, fill, hsla, point,
    px, rgb, size,
};
use jh_core::constants::{HITSTOP_LIGHT_FRAMES, VIEW_HEIGHT_PX, VIEW_WIDTH_PX, Z_PROJECTION};
use jh_core::palette::sengoku::{
    JADE_STORM, LANTERN_AMBER, PAPER_WHITE, SUN_GOLD, THUNDER_BLUE, VERMILION, VOID_PURPLE,
};
use jh_sim::{
    ActionLabel, BARREL_BLAST_RADIUS_PX, CombatantSnapshot, DropLabel, EventKind,
    PILLAR_HALF_WIDTH_PX, PILLAR_LENGTH_PX, PropKind, PropSnapshot, PropState, RenderSnapshot,
    Rift, RiftSnapshot, SwingSnapshot,
};

use crate::art::{Art, PILLAR_FALL_DEG, Pose, Prop, Rig, SHADOW_STEPS, Sprite};
use jh_sim::{ProjectileKind, ZoneLabel, specials::ICICLE_DELAY_FRAMES};

fn icicle_height(remaining: u16) -> f32 {
    let elapsed = 1.0 - f32::from(remaining) / f32::from(ICICLE_DELAY_FRAMES);
    420.0 * (1.0 - elapsed * elapsed)
}

fn projectile_icon(kind: ProjectileKind) -> Option<&'static str> {
    match kind {
        ProjectileKind::Ball => None,
        ProjectileKind::FoxFire => Some("fx/shot_foxfire"),
        ProjectileKind::Dragon => Some("fx/shot_dragon"),
        ProjectileKind::Knife => Some("fx/shot_knife"),
        ProjectileKind::Feather => Some("fx/shot_feather"),
    }
}

/// Sumi ink.
const INK: u32 = 0x14100c;
/// Deck strip (stage y) the arena's 1080 px of depth is folded onto.
const DECK_BACK_Y: f32 = 728.0;
const DECK_FRONT_Y: f32 = 984.0;
/// Fighters shrink slightly toward the back railing.
const FAR_SCALE: f32 = 0.88;
const NEAR_SCALE: f32 = 1.08;
/// The stage pans less than the fighter walks, so both arena ends stay framed.
const PAN: Vec2 = vec2(0.2, 0.04);
/// Act index (0-based) of the indoor act 3: no rain or petals fall there.
const INDOOR_ACT: usize = 2;
// Effect timing, geometry, opacity and particle budgets are ours unless cited.
const MAX_BURSTS: usize = 24;
const MAX_SPLASHES: usize = 4;
const MAX_WRECKS: usize = 12;
const WRECK_FRAMES: u32 = 40;
const SPLINTERS: u32 = 16;
const DUST_PUFFS: u32 = 18;
const FAULT_STREAKS: u32 = 44;
const STAIN_FRAMES: u32 = 78;
const SPLASH_FRAMES: u32 = 17;
const ARC_STEPS: usize = 26;
const BRISTLES: u32 = 15;
const WISPS: u32 = 4;
const LIGHT_SPARKS: u32 = 6;
const STAIN_DROPS: u32 = 9;
const FLECKS: u32 = 24;
const INK_DROPS: u32 = 22;
const GOLD_SPARKS: u32 = 24;
const SHOCK_RAYS: u32 = 6;
const PETALS: u32 = 19;
const FAR_RAIN: u32 = 84;
const NEAR_RAIN: u32 = 35;
const EMBERS: u32 = 26;
const SPRAY: u32 = 16;
const MAX_GLOWS: usize = 20;
const CHARGE_STREAKS: u32 = 18;
const BURST_FRAMES: u32 = 22;
/// Frames a muzzle flash lives where a ball first appeared (spec §6.1).
const FLASH_FRAMES: u32 = 5;
/// After-images lag this many frames apart (spec §1 殘影): the dodge figure
/// is echoed at 4 and 8 frames back, fainter the further back.
const AFTERIMAGE_LAG: u32 = 4;
/// Trail ring-buffer slots; must outlive the furthest after-image lag.
const TRAIL_SLOTS: usize = 9;

// ------------------------------------------------------------------- stage ---

/// 1920×1080 stage fitted into the window (16:9 kept, spec §2.6).
#[derive(Clone, Copy)]
pub struct Stage {
    origin: Vec2,
    pub scale: f32,
}

impl Stage {
    pub fn fit(bounds: Bounds<Pixels>) -> Self {
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let scale = (w / VIEW_WIDTH_PX).min(h / VIEW_HEIGHT_PX);
        let view = vec2(VIEW_WIDTH_PX, VIEW_HEIGHT_PX) * scale;
        Self {
            origin: vec2(f32::from(bounds.origin.x), f32::from(bounds.origin.y))
                + (vec2(w, h) - view) * 0.5,
            scale,
        }
    }

    /// Same stage pushed in around its centre (parry zoom, spec §5.2).
    fn zoomed(self, zoom: f32) -> Self {
        let half = vec2(VIEW_WIDTH_PX, VIEW_HEIGHT_PX) * 0.5;
        Self {
            origin: self.origin + half * self.scale * (1.0 - zoom),
            scale: self.scale * zoom,
        }
    }

    fn at(&self, p: Vec2) -> gpui::Point<Pixels> {
        let p = self.origin + p * self.scale;
        point(px(p.x), px(p.y))
    }

    pub fn rect(&self, pos: Vec2, dim: Vec2) -> Bounds<Pixels> {
        Bounds::new(
            self.at(pos),
            size(px(dim.x * self.scale), px(dim.y * self.scale)),
        )
    }

    pub fn full(&self) -> Bounds<Pixels> {
        self.rect(Vec2::ZERO, vec2(VIEW_WIDTH_PX, VIEW_HEIGHT_PX))
    }

    /// Blit a sprite whose SVG origin sits at `pos`, enlarged by `k`.
    pub fn blit(&self, window: &mut Window, s: &Sprite, pos: Vec2, k: f32) {
        self.blit_sized(
            window,
            s,
            pos + Vec2::from(s.off) * k,
            Vec2::from(s.size) * k,
        );
    }

    fn blit_sized(&self, window: &mut Window, s: &Sprite, pos: Vec2, dim: Vec2) {
        let end = pos + dim;
        if end.x < 0.0 || end.y < 0.0 || pos.x > VIEW_WIDTH_PX || pos.y > VIEW_HEIGHT_PX {
            return;
        }
        let b = self.rect(pos, dim);
        // Fails only when the GPU atlas is lost; the next frame retries.
        let _ = window.paint_image(b, b, Corners::default(), s.img.clone(), 0, false);
    }

    fn polygon(&self, window: &mut Window, pts: &[Vec2], color: impl Into<Background>) {
        let mut pb = PathBuilder::fill();
        self.add_polygon(&mut pb, pts);
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    }

    fn add_polygon(&self, pb: &mut PathBuilder, pts: &[Vec2]) {
        for (i, p) in pts.iter().enumerate() {
            if i == 0 {
                pb.move_to(self.at(*p));
            } else {
                pb.line_to(self.at(*p));
            }
        }
        pb.close();
    }
}

/// Stage position and size factor of a point on (or above) the deck.
fn on_deck(world: Vec2, z: f32, cam: Vec2) -> (Vec2, f32) {
    let depth = (world.y / VIEW_HEIGHT_PX + 0.5).clamp(0.0, 1.0);
    let k = FAR_SCALE + (NEAR_SCALE - FAR_SCALE) * depth;
    let ground = vec2(
        VIEW_WIDTH_PX * 0.5 + world.x,
        DECK_BACK_Y + (DECK_FRONT_Y - DECK_BACK_Y) * depth,
    );
    (ground - cam - vec2(0.0, z * Z_PROJECTION * k), k)
}

fn color(hex: u32, alpha: f32) -> Hsla {
    Hsla::from(rgb(hex)).opacity(alpha)
}

/// Cheap stable noise in `0..1`.
fn hash(n: u32) -> f32 {
    let mut x = n.wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
    x = (x ^ (x >> 15)).wrapping_mul(0x85eb_ca6b);
    x = (x ^ (x >> 13)).wrapping_mul(0xc2b2_ae35);
    ((x ^ (x >> 16)) & 0xFFFF) as f32 / 65535.0
}

// ----------------------------------------------------------------- history ---

/// What the snapshot does not carry: when each fighter's current action began.
struct Track {
    action: ActionLabel,
    since: u32,
    hp: i32,
    pos: Vec2,
    z: f32,
    moved: u32,
    stride: Vec2,
    left: bool,
    is_player: bool,
    /// Hitstop seen when this action's hit landed (spec §5.2): at most
    /// [`HITSTOP_LIGHT_FRAMES`] is a light hit, the rest heavy.
    hitstop: u8,
    /// Recent spots for dodge after-images, oldest overwritten first.
    trail: [Trail; TRAIL_SLOTS],
}

/// One recorded spot on the dodge trail; `frame: u32::MAX` marks a slot no
/// fighter has written yet.
#[derive(Clone, Copy)]
struct Trail {
    frame: u32,
    pos: Vec2,
    z: f32,
}

const TRAIL_EMPTY: Trail = Trail {
    frame: u32::MAX,
    pos: Vec2::ZERO,
    z: 0.0,
};

struct Burst {
    world: Vec2,
    z: f32,
    frame: u32,
    kill: bool,
    seed: u32,
    dir: f32,
    heavy: bool,
    finisher: bool,
}

/// Debris thrown by a scenery event: a break, a blast or a pillar landing.
struct Wreck {
    kind: EventKind,
    world: Vec2,
    to: Vec2,
    frame: u32,
}

struct Splash {
    world: Vec2,
    frame: u32,
    dir: f32,
    dash: bool,
    seed: u32,
}

/// A muzzle flash where a ball first appeared; lives [`FLASH_FRAMES`] frames.
struct Flash {
    world: Vec2,
    z: f32,
    left: bool,
    /// True when the ball is the player's — its flash anchors on the
    /// shooter's pose, not on an enemy gunner's.
    player: bool,
    finisher: bool,
    frame: u32,
}

/// Per-fighter animation clocks plus the live hit bursts.
#[derive(Default)]
pub struct History {
    frame: u32,
    tracks: HashMap<u64, Track>,
    bursts: Vec<Burst>,
    splashes: Vec<Splash>,
    wrecks: Vec<Wreck>,
    /// Projectile ids already flashed: a ball first seen in a snapshot fires
    /// one muzzle flash at its sighting position. A reflected ball keeps its
    /// id, so it never re-flashes.
    seen_projectiles: HashSet<u64>,
    /// Muzzle flashes awaiting paint, oldest first.
    flashes: Vec<Flash>,
}

impl History {
    /// Fold in a new snapshot. Call once per snapshot, before painting it.
    pub fn observe(&mut self, snap: &RenderSnapshot) {
        let now = snap.frame;
        if self.frame == now && !self.tracks.is_empty() {
            return;
        }
        self.frame = now;
        self.bursts
            .retain(|b| now.saturating_sub(b.frame) < STAIN_FRAMES);
        self.splashes
            .retain(|b| now.saturating_sub(b.frame) < SPLASH_FRAMES);
        self.wrecks
            .retain(|w| now.saturating_sub(w.frame) < WRECK_FRAMES);
        for e in &snap.events {
            if matches!(
                e.kind,
                EventKind::PropBreak
                    | EventKind::Collapse
                    | EventKind::RubbleStrike
                    | EventKind::Explosion
                    | EventKind::FaultTime
            ) && self.wrecks.len() < MAX_WRECKS
            {
                self.wrecks.push(Wreck {
                    kind: e.kind,
                    world: e.pos,
                    to: e.to,
                    frame: now,
                });
            }
        }
        let player = snap.combatants.iter().find(|c| c.is_player);
        let swing = player.and_then(|p| p.swing);
        // A ball can land after recovery. Match the impact to the victim, not the launch beat.
        let finisher_at = |pos: Vec2| {
            snap.events.iter().any(|e| {
                e.kind == EventKind::Finisher
                    && e.pos.distance_squared(pos) < 32.0_f32.powi(2)
                    && !snap
                        .events
                        .iter()
                        .any(|start| start.kind == EventKind::Swing && start.pos == e.pos)
            })
        };
        let direction = |pos: Vec2| {
            if player.is_some_and(|p| p.world_pos.x > pos.x) {
                -1.0
            } else {
                1.0
            }
        };
        let seed = |id: u64| now.wrapping_mul(31) ^ id as u32 ^ (id >> 32) as u32;
        for c in &snap.combatants {
            let t = self.tracks.entry(c.id).or_insert(Track {
                action: c.action,
                since: now,
                hp: c.hp,
                pos: c.world_pos,
                z: c.z,
                moved: 0,
                stride: Vec2::ZERO,
                left: c.facing.x < 0.0,
                is_player: c.is_player,
                hitstop: 0,
                trail: [TRAIL_EMPTY; TRAIL_SLOTS],
            });
            if c.is_player {
                let step = c.world_pos - t.pos;
                let dash = c.action == ActionLabel::Dodge;
                let moving = step.length_squared() > 0.25;
                let stopping = !moving && t.stride != Vec2::ZERO;
                let kick = if stopping { t.stride } else { step };
                let start = moving && (t.stride == Vec2::ZERO || kick.dot(t.stride) < 0.0);
                if c.z <= 0.0
                    && self.splashes.len() < MAX_SPLASHES
                    && ((dash && t.action != c.action)
                        || (c.action == ActionLabel::Idle && (start || stopping)))
                {
                    let sign = if kick.x.abs() > 0.1 {
                        kick.x.signum()
                    } else if t.left {
                        -1.0
                    } else {
                        1.0
                    };
                    self.splashes.push(Splash {
                        world: t.pos,
                        frame: now,
                        dir: if stopping { sign } else { -sign },
                        dash,
                        seed: seed(c.id),
                    });
                }
                t.stride = if moving { step } else { Vec2::ZERO };
            }
            // Lost hp restarts the flinch even when already in hitstun.
            if t.action != c.action || c.hp < t.hp {
                t.action = c.action;
                t.since = now;
            }
            if c.hp < t.hp {
                // The snapshot shows the full hitstop on the first tick of
                // the stun, so this tells light hits from heavy (spec §5.2).
                t.hitstop = c.hitstop;
                if self.bursts.len() == MAX_BURSTS {
                    self.bursts.remove(0);
                }
                self.bursts.push(Burst {
                    dir: if c.is_player {
                        if t.left { 1.0 } else { -1.0 }
                    } else {
                        direction(c.world_pos)
                    },
                    seed: seed(c.id),
                    heavy: !c.is_player
                        && swing.map_or(c.hitstop > HITSTOP_LIGHT_FRAMES, |s| s.heavy),
                    finisher: !c.is_player && (finisher_at(c.world_pos) || finisher_at(t.pos)),
                    world: c.world_pos,
                    z: c.z,
                    frame: now,
                    kill: c.hp == 0,
                });
            }
            if t.pos.distance_squared(c.world_pos) > 0.25 {
                t.moved = now;
            }
            if c.facing.x.abs() > 0.15 {
                t.left = c.facing.x < 0.0;
            }
            t.hp = c.hp;
            t.pos = c.world_pos;
            t.z = c.z;
            t.trail[now as usize % TRAIL_SLOTS] = Trail {
                frame: now,
                pos: c.world_pos,
                z: c.z,
            };
        }
        let bursts = &mut self.bursts;
        self.tracks.retain(|id, t| {
            let alive = snap.combatants.iter().any(|c| c.id == *id);
            // Killed and removed within one tick: no zero-hp snapshot was seen.
            if !alive && !t.is_player && t.hp > 0 {
                if bursts.len() == MAX_BURSTS {
                    bursts.remove(0);
                }
                bursts.push(Burst {
                    dir: direction(t.pos),
                    seed: seed(*id),
                    heavy: swing.is_some_and(|s| s.heavy),
                    finisher: finisher_at(t.pos),
                    world: t.pos,
                    z: t.z,
                    frame: now,
                    kill: true,
                });
            }
            alive
        });

        // Muzzle flashes (spec §6.1): driven by newly-seen projectile ids —
        // a ball's first snapshot fires one flash at its position. Ids that
        // leave the snapshot are forgotten, so a recycled slot can flash again.
        for p in &snap.projectiles {
            if p.kind == ProjectileKind::Ball && self.seen_projectiles.insert(p.id) {
                self.flashes.push(Flash {
                    world: p.world_pos,
                    z: p.z,
                    left: p.vel.x < 0.0,
                    player: p.from_player,
                    finisher: p.from_player && swing.is_some_and(|s| s.finisher),
                    frame: now,
                });
            }
        }
        self.seen_projectiles
            .retain(|id| snap.projectiles.iter().any(|p| p.id == *id));
        self.flashes
            .retain(|f| now.saturating_sub(f.frame) < FLASH_FRAMES);
    }
}

// ------------------------------------------------------------------- frame ---

/// Paint one simulation frame (everything but the HUD). `player_rig` is the
/// weapon id of the rig the ronin draws — the active arsenal slot's, or the
/// last-drawn one while an evolved weapon's rig is still baking.
pub fn draw(
    window: &mut Window,
    stage: Stage,
    art: &Art,
    enemy_ids: &[String],
    player_rig: Option<&str>,
    snap: &RenderSnapshot,
    history: &History,
) {
    let clip = ContentMask {
        bounds: stage.full(),
    };
    window.with_content_mask(Some(clip), |window| {
        let stage = stage.zoomed(snap.camera.zoom);
        let cam = snap.camera.pos * PAN + snap.camera.shake;
        let secs = snap.frame as f32 / 60.0;

        paint_layers(window, stage, art, cam, secs, false);
        let storm = storm_of(snap.hud.wave);
        if snap.hud.act != INDOOR_ACT {
            paint_lightning(window, stage, snap.frame, storm);
        }
        for b in &history.bursts {
            paint_stain(window, stage, b, history.frame.saturating_sub(b.frame), cam);
        }
        for zone in &snap.zones {
            let (at, depth) = on_deck(zone.world_pos, 0.0, cam);
            let width = zone.radius_px * 2.0;
            let ground = vec2(width, width * (DECK_FRONT_Y - DECK_BACK_Y) / VIEW_HEIGHT_PX);
            if (!zone.active || zone.kind == ZoneLabel::Icicle)
                && let Some(ring) = art.icon("fx/target_ring")
            {
                stage.blit_sized(window, ring, at - ground * 0.5, ground);
            }
            if !zone.active && zone.kind != ZoneLabel::Icicle {
                continue;
            }
            let key = match zone.kind {
                ZoneLabel::Fire => "fx/explosion",
                ZoneLabel::Tornado => "fx/tornado",
                ZoneLabel::Iai => "fx/rain_sword",
                ZoneLabel::VoidHole => "fx/void_hole",
                ZoneLabel::IceField => "fx/ice_field",
                ZoneLabel::Shockwave => "fx/target_ring",
                ZoneLabel::Icicle => "fx/icicle",
            };
            let Some(sprite) = art.icon(key) else {
                continue;
            };
            let size = Vec2::from(sprite.size);
            let dim = match zone.kind {
                ZoneLabel::IceField | ZoneLabel::VoidHole | ZoneLabel::Shockwave => ground,
                ZoneLabel::Icicle | ZoneLabel::Iai => size * depth,
                _ => size * (width / size.x),
            };
            let pos = match zone.kind {
                ZoneLabel::IceField | ZoneLabel::VoidHole | ZoneLabel::Shockwave => at - dim * 0.5,
                ZoneLabel::Icicle => {
                    at - vec2(
                        dim.x * 0.5,
                        dim.y + icicle_height(zone.delay_frames) * depth,
                    )
                }
                _ => at - vec2(dim.x * 0.5, dim.y),
            };
            stage.blit_sized(window, sprite, pos, dim);
        }
        paint_fighters(
            window, stage, art, enemy_ids, player_rig, snap, history, cam,
        );
        paint_muzzle_flashes(window, stage, art, history, cam);
        for b in &history.bursts {
            let age = history.frame.saturating_sub(b.frame);
            if age < BURST_FRAMES {
                paint_burst(window, stage, b, age, cam);
            }
        }
        for w in &history.wrecks {
            paint_wreck(window, stage, art, w, history.frame - w.frame, cam);
        }
        paint_embers(window, stage, cam, secs);
        paint_layers(window, stage, art, cam, secs, true);
        if snap.hud.act != INDOOR_ACT {
            paint_rain(window, stage, secs, cam, storm);
            paint_petals(window, stage, art, cam, secs);
        }

        if snap.hud.precision_frames > 0 {
            paint_fault(window, stage, snap);
            if let Some(p) = snap.combatants.iter().find(|c| c.is_player) {
                paint_fighter(window, stage, art, enemy_ids, player_rig, history, p, cam);
            }
        }

        // The wind-up silhouette must read through the slash and foreground.
        for c in snap
            .combatants
            .iter()
            .filter(|c| c.telegraphing && !c.is_player)
        {
            paint_fighter(window, stage, art, enemy_ids, player_rig, history, c, cam);
        }
        // Bosses can cover the ronin completely; this marker never hides.
        if let Some(p) = snap.combatants.iter().find(|c| c.is_player)
            && p.action != ActionLabel::Dead
        {
            let (feet, depth) = on_deck(p.world_pos, p.z, cam);
            let bob = (history.frame as f32 * 0.12).sin() * 3.0;
            let tip = feet - vec2(0.0, 232.0 * depth + bob);
            for (r, hex) in [(11.0, INK), (7.5, LANTERN_AMBER.to_hex())] {
                let mid = tip - vec2(0.0, 11.0);
                let arrow = [
                    mid + vec2(-r, -r * 0.8),
                    mid + vec2(r, -r * 0.8),
                    mid + vec2(0.0, r),
                ];
                stage.polygon(window, &arrow, rgb(hex));
            }
        }

        if let Some(grain) = art.icon("fore/paper_grain") {
            let dim = vec2(VIEW_WIDTH_PX, VIEW_HEIGHT_PX);
            stage.blit_sized(window, grain, Vec2::ZERO, dim);
        }
        if snap.slowmo {
            window.paint_quad(fill(stage.full(), hsla(0.65, 0.5, 0.06, 0.35)));
        }
    });
}

fn paint_layers(window: &mut Window, stage: Stage, art: &Art, cam: Vec2, secs: f32, front: bool) {
    let layers = art.layers.borrow();
    for layer in layers.iter().filter(|l| l.in_front == front) {
        let shift = cam * Vec2::from(layer.parallax);
        for (i, prop) in layer.props.iter().enumerate() {
            paint_prop(window, stage, prop, shift, secs, i);
        }
    }
}

fn paint_prop(window: &mut Window, stage: Stage, prop: &Prop, shift: Vec2, secs: f32, i: usize) {
    // 9 fps, offset per prop so neighbours do not pulse in step.
    let Some(sprite) = prop
        .frames
        .get(((secs * 9.0) as usize + i * 2) % prop.frames.len().max(1))
    else {
        return;
    };
    let mut pos = Vec2::from(prop.at) - shift;
    if prop.drift != 0.0 {
        let span = VIEW_WIDTH_PX + sprite.size.0 * prop.scale + 200.0;
        let left = -sprite.size.0 * prop.scale - 100.0;
        pos.x = (pos.x + prop.drift * secs - left).rem_euclid(span) + left;
    }
    stage.blit(window, sprite, pos, prop.scale);
}

// ---------------------------------------------------------------- fighters ---

/// Something standing on the deck, painted back to front.
enum Actor<'a> {
    Fighter(&'a CombatantSnapshot),
    Drop(&'a jh_sim::DropSnapshot),
    Prop(&'a PropSnapshot),
    Rift(&'a RiftSnapshot),
}

#[allow(clippy::too_many_arguments)] // draw helpers take the whole frame context
fn paint_fighters(
    window: &mut Window,
    stage: Stage,
    art: &Art,
    enemy_ids: &[String],
    player_rig: Option<&str>,
    snap: &RenderSnapshot,
    history: &History,
    cam: Vec2,
) {
    let shadows = &art.shadows;
    let mut actors: Vec<(f32, Actor)> = Vec::new();
    actors.extend(snap.drops.iter().map(|d| (d.world_pos.y, Actor::Drop(d))));
    actors.extend(snap.props.iter().map(|p| {
        // Wreckage lies flat: everyone walks over it.
        let depth = if matches!(p.state, PropState::Rubble { .. }) {
            f32::NEG_INFINITY
        } else {
            p.world_pos.y
        };
        (depth, Actor::Prop(p))
    }));
    let rift = snap.rift.as_ref();
    actors.extend(
        rift.filter(|r| !matches!(r.state, Rift::Closed { .. }))
            .map(|r| (f32::NEG_INFINITY, Actor::Rift(r))),
    );
    for c in &snap.combatants {
        // Keep the ronin readable inside a pile-up. Telegraphs still draw
        // above the player and retain their full warning silhouette.
        let surrounded = c.is_player
            && c.hp > 0
            && snap
                .combatants
                .iter()
                .filter(|other| {
                    !other.is_player
                        && other.hp > 0
                        && other.world_pos.distance_squared(c.world_pos) < 110.0 * 110.0
                })
                .nth(1)
                .is_some();
        let depth = if surrounded {
            f32::INFINITY
        } else {
            c.world_pos.y
        };
        actors.push((depth, Actor::Fighter(c)));
    }
    actors.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Reflections and shadows lie flat, so they all go under every body.
    for (_, actor) in &actors {
        let (world, z, reach) = match actor {
            Actor::Fighter(c) => {
                let Some((rig, pose, i, left)) = figure_of(art, enemy_ids, player_rig, history, c)
                else {
                    continue;
                };
                let (ground, depth) = on_deck(c.world_pos, 0.0, cam);
                let sway = (history.frame as f32 * 0.05 + (c.id & 0xFF) as f32).sin() * 1.5;
                let lift = c.z * Z_PROJECTION * depth * 0.45;
                let at = ground + vec2(sway, lift);
                stage.blit(
                    window,
                    rig.frame(pose, i).reflection.get(left),
                    at,
                    rig.scale * depth,
                );
                // Draw illusions behind all fighters so they never mask the player.
                if pose == Pose::Telegraph
                    && c.hp > c.max_hp / 2
                    && !c.is_player
                    && let Some(ghost) = rig.ghosts.get(i)
                {
                    let offset = phantom_offset(c.telegraph_progress) * depth;
                    for side in [-1.0, 1.0] {
                        stage.blit(
                            window,
                            ghost.body.get(left),
                            ground + offset * vec2(side, 1.0),
                            rig.scale * depth * 0.92,
                        );
                    }
                }
                (c.world_pos, c.z, rig.scale)
            }
            Actor::Drop(d) => (d.world_pos, d.z, 0.35),
            Actor::Rift(_) => continue,
            Actor::Prop(p) => {
                paint_prop_warning(window, stage, art, p, cam);
                if matches!(p.state, PropState::Rubble { .. }) {
                    continue;
                }
                (p.world_pos, 0.0, 0.62)
            }
        };
        // A blit cannot fade, so the height fade rides on the nearest baked
        // opacity step (spec §2.5).
        let alpha = (1.0 - z / 260.0).clamp(0.15, 0.72);
        if let Some(s) = shadows
            .iter()
            .zip(SHADOW_STEPS)
            .min_by(|(_, a), (_, b)| (a - alpha).abs().total_cmp(&(b - alpha).abs()))
            .map(|(s, _)| s)
        {
            let (ground, depth) = on_deck(world, 0.0, cam);
            // Shrinks with height on top of the alpha fade.
            let k = reach * depth * (1.0 - z / 260.0).clamp(0.45, 1.0) * 0.85;
            stage.blit(window, s, ground - vec2(80.0, 25.0) * k, k);
        }
    }

    let mut glows = 0;
    for (_, actor) in &actors {
        match actor {
            Actor::Fighter(c) if c.telegraphing && !c.is_player => continue,
            Actor::Fighter(c) => {
                paint_fighter(window, stage, art, enemy_ids, player_rig, history, c, cam)
            }
            Actor::Rift(r) => paint_rift(window, stage, art, r, history.frame, cam),
            Actor::Prop(p) => paint_breakable(window, stage, art, p, history.frame, cam),
            Actor::Drop(d) => {
                if let Some(icon) = art.icon(drop_icon(d.kind)) {
                    let (at, depth) = on_deck(d.world_pos, d.z, cam);
                    let bob = (history.frame as f32 * 0.09 + (d.id & 0xFF) as f32).sin() * 3.0;
                    let k = depth * if d.magnetized { 0.95 } else { 0.8 };
                    if glows < MAX_GLOWS {
                        paint_glow(
                            window,
                            stage,
                            at - vec2(0.0, 20.0 * k + bob),
                            k,
                            d.kind,
                            bob,
                        );
                        glows += 1;
                    }
                    stage.blit(window, icon, at - vec2(24.0 * k, 44.0 * k + bob), k);
                }
            }
        }
    }

    for splash in &history.splashes {
        paint_splash(
            window,
            stage,
            splash,
            history.frame.saturating_sub(splash.frame),
            cam,
            snap.hud.act != INDOOR_ACT,
        );
    }

    if let Some(sprite) = art.icon("fx/talisman") {
        for t in snap.talismans.iter().flatten() {
            let (at, depth) = on_deck(t.world_pos, 96.0, cam);
            let size = Vec2::from(sprite.size) * depth;
            stage.blit_sized(window, sprite, at - size * 0.5, size);
        }
    }

    for p in &snap.projectiles {
        let (at, depth) = on_deck(p.world_pos, p.z + 96.0, cam);
        if let Some(sprite) =
            projectile_icon(p.kind).and_then(|key| art.facing_icon(key, p.vel.x < 0.0))
        {
            let size = Vec2::from(sprite.size) * depth;
            stage.blit_sized(window, sprite, at - size * 0.5, size);
            continue;
        }
        let dir = vec2(p.vel.x, p.vel.y * 0.25).normalize_or_zero();
        let side = dir.perp();
        let tail = at - dir * 90.0;
        stage.polygon(
            window,
            &[at + side * 3.5, at - side * 3.5, tail],
            color(LANTERN_AMBER.to_hex(), 0.7),
        );
        stage.polygon(
            window,
            &[
                at + dir * 6.0,
                at + side * 3.0,
                at - dir * 16.0,
                at - side * 3.0,
            ],
            rgb(PAPER_WHITE.to_hex()),
        );
    }
}

/// Ground area a lit barrel or a toppling pillar is about to hit.
fn paint_prop_warning(window: &mut Window, stage: Stage, art: &Art, p: &PropSnapshot, cam: Vec2) {
    match p.state {
        PropState::Fused { .. } => {
            if let Some(ring) = art.icon("fx/target_ring") {
                let (at, _) = on_deck(p.world_pos, 0.0, cam);
                let width = BARREL_BLAST_RADIUS_PX * 2.0;
                let dim = vec2(width, width * (DECK_FRONT_Y - DECK_BACK_Y) / VIEW_HEIGHT_PX);
                stage.blit_sized(window, ring, at - dim * 0.5, dim);
            }
        }
        PropState::Falling { progress, left } => {
            let reach = if left {
                -PILLAR_LENGTH_PX
            } else {
                PILLAR_LENGTH_PX
            };
            let corner = |x: f32, y: f32| on_deck(p.world_pos + vec2(x, y), 0.0, cam).0;
            let half = PILLAR_HALF_WIDTH_PX;
            stage.polygon(
                window,
                &[
                    corner(0.0, -half),
                    corner(reach, -half),
                    corner(reach, half),
                    corner(0.0, half),
                ],
                color(VERMILION.to_hex(), 0.16 + 0.3 * progress),
            );
        }
        _ => {}
    }
}

/// The tear breathes while open and flares while its trial runs.
fn paint_rift(
    window: &mut Window,
    stage: Stage,
    art: &Art,
    r: &RiftSnapshot,
    frame: u32,
    cam: Vec2,
) {
    let (at, depth) = on_deck(r.world_pos, 0.0, cam);
    let trial = matches!(r.state, Rift::Trial { .. });
    let pulse = (frame as f32 * if trial { 0.2 } else { 0.07 }).sin();
    if let Some(s) = art.icon("props/rift") {
        stage.blit(window, s, at, depth * (1.0 + 0.04 * pulse));
    }
    let mut motes = PathBuilder::fill();
    for i in 0..12 {
        let rise = (frame as f32 / 90.0 + hash(i * 3)).fract();
        let x = (hash(i * 3 + 1) - 0.5) * 130.0 * (1.0 - 0.6 * rise);
        let p = at + vec2(x, -210.0 * rise) * depth;
        streak(stage, &mut motes, p, p - vec2(0.0, 16.0 * depth), 3.0);
    }
    wash(window, motes, color(THUNDER_BLUE.to_hex(), 0.7));
}

fn paint_breakable(
    window: &mut Window,
    stage: Stage,
    art: &Art,
    p: &PropSnapshot,
    frame: u32,
    cam: Vec2,
) {
    let (mut at, depth) = on_deck(p.world_pos, 0.0, cam);
    if p.since_hit < 8 {
        at.x += (p.since_hit as f32 * 2.4).sin() * (8 - p.since_hit) as f32 * 0.8;
    }
    let kind = match p.kind {
        PropKind::Lantern => "lantern",
        PropKind::Barrel => "barrel",
        PropKind::Pillar => "pillar",
    };
    let (name, left) = match p.state {
        PropState::Rubble { left } => (format!("props/{kind}_rubble"), left),
        PropState::Falling { progress, left } => {
            (format!("props/pillar_fall_{}", fall_frame(progress)), left)
        }
        PropState::Fused { .. } => {
            at.x += (frame as f32 * 1.9).sin() * 2.0;
            (format!("props/{kind}"), false)
        }
        PropState::Intact => (format!("props/{kind}"), false),
        PropState::Spent => return,
    };
    if let Some(s) = art.facing_icon(&name, left) {
        stage.blit(window, s, at, depth);
    }
    if let PropState::Fused { progress } = p.state {
        // The fuse spits faster and brighter as it burns down.
        let tip = at - vec2(-12.0, 92.0) * depth;
        let mut sparks = PathBuilder::fill();
        for i in 0..10u32 {
            let h = |n| hash((frame / 2).wrapping_mul(17).wrapping_add(i * 5 + n));
            let v = Vec2::from_angle(-PI * h(0)) * (12.0 + 34.0 * h(1)) * (0.6 + progress);
            streak(stage, &mut sparks, tip + v * 0.3, tip + v, 2.4);
        }
        wash(window, sparks, color(SUN_GOLD.to_hex(), 0.95));
        paint_star(window, stage, tip, 12.0 + 16.0 * progress, 0.9);
    }
}

/// Gravity curve of the topple: slow to start, fast to land.
fn fall_frame(progress: f32) -> usize {
    let last = PILLAR_FALL_DEG.len() - 1;
    ((progress.clamp(0.0, 1.0).powi(2) * PILLAR_FALL_DEG.len() as f32) as usize).min(last)
}

fn paint_wreck(window: &mut Window, stage: Stage, art: &Art, w: &Wreck, age: u32, cam: Vec2) {
    let t = age as f32 / WRECK_FRAMES as f32;
    let (feet, k) = on_deck(w.world, 0.0, cam);
    let seed = w.frame.wrapping_mul(97) ^ (w.world.x as i32 as u32).wrapping_mul(31);
    let fly = 1.0 - (1.0 - t).powi(3);
    if w.kind == EventKind::FaultTime {
        // One pale ring races outward and leaves the world cold behind it.
        let ring = (age as f32 / 16.0).min(1.0);
        if ring < 1.0 {
            let at = feet - vec2(0.0, 100.0 * k);
            let r = 60.0 + 900.0 * (1.0 - (1.0 - ring).powi(2));
            let mut pts = [Vec2::ZERO; 2 * (ARC_STEPS + 1)];
            for i in 0..=ARC_STEPS {
                let v = Vec2::from_angle(TAU * i as f32 / ARC_STEPS as f32) * vec2(1.0, 0.62);
                pts[i] = at + v * r;
                pts[2 * ARC_STEPS + 1 - i] = at + v * (r - 26.0 * (1.0 - ring));
            }
            stage.polygon(
                window,
                &pts,
                color(THUNDER_BLUE.to_hex(), 0.75 * (1.0 - ring)),
            );
        }
        return;
    }
    if w.kind == EventKind::RubbleStrike {
        paint_rubble_strike(window, stage, w, age, cam, seed);
        return;
    }
    if w.kind == EventKind::Explosion && age < 22 {
        let b = age as f32 / 22.0;
        if let Some(s) = art.icon("fx/explosion") {
            let size = Vec2::from(s.size) * (260.0 / s.size.0) * k * (0.45 + 0.75 * b.sqrt());
            stage.blit_sized(window, s, feet - vec2(size.x * 0.5, size.y * 0.94), size);
        }
        let mut rays = PathBuilder::fill();
        let at = feet - vec2(0.0, 50.0 * k);
        for i in 0..GOLD_SPARKS {
            let h = |n| hash(seed.wrapping_add(400 + i * 4 + n));
            let v = Vec2::from_angle(-PI * h(0)) * (50.0 + 220.0 * h(1)) * k;
            streak(
                stage,
                &mut rays,
                at + v * b,
                at + v * (b + 0.25),
                1.2 + 2.6 * h(2),
            );
        }
        wash(window, rays, color(SUN_GOLD.to_hex(), 1.0 - b));
    }
    // Dust rolls out along the fallen pillar, or around the break.
    let (end, _) = on_deck(w.to, 0.0, cam);
    let collapse = w.kind == EventKind::Collapse;
    if collapse {
        let mut dust = PathBuilder::fill();
        for i in 0..DUST_PUFFS {
            let h = |n| hash(seed.wrapping_add(700 + i * 5 + n));
            let side = if h(0) < 0.5 { -1.0 } else { 1.0 };
            let p = feet.lerp(end, h(1)) + vec2((h(2) - 0.5) * 70.0, side * 26.0) * fly
                - vec2(0.0, 34.0 * fly * h(3));
            let r = (12.0 + 26.0 * h(4)) * (0.4 + fly) * k;
            let mut puff = [Vec2::ZERO; 9];
            for (j, q) in puff.iter_mut().enumerate() {
                let a = TAU * j as f32 / 9.0;
                *q = p + Vec2::from_angle(a) * vec2(1.0, 0.55) * r * (0.8 + 0.3 * h(5 + j as u32));
            }
            stage.add_polygon(&mut dust, &puff);
        }
        wash(window, dust, color(0xb9a48c, 0.42 * (1.0 - t)));
    }
    let mut dark = PathBuilder::fill();
    let mut light = PathBuilder::fill();
    for i in 0..SPLINTERS {
        let h = |n| hash(seed.wrapping_add(i * 6 + n));
        let from = if collapse {
            feet.lerp(end, h(4))
        } else {
            feet - vec2(0.0, 60.0 * k)
        };
        let v = vec2(h(0) * 2.0 - 1.0, -0.5 - h(1)) * vec2(190.0, 150.0) * k;
        let p = from + v * fly + vec2(0.0, 210.0 * t * t);
        if p.y > feet.y + 24.0 {
            continue;
        }
        let axis = Vec2::from_angle(h(2) * TAU + t * 9.0) * (7.0 + 13.0 * h(3)) * k;
        let side = axis.perp() * 0.22;
        let chip = [p - axis, p + side, p + axis, p - side];
        stage.add_polygon(if i % 3 == 0 { &mut light } else { &mut dark }, &chip);
    }
    wash(window, dark, color(0x4d3029, 1.0 - t * t));
    wash(window, light, color(0xd99a5c, 1.0 - t * t));
}

/// 結構處決: the wreck's chunks are dragged up into the struck enemy and burst.
fn paint_rubble_strike(
    window: &mut Window,
    stage: Stage,
    w: &Wreck,
    age: u32,
    cam: Vec2,
    seed: u32,
) {
    const FLIGHT: f32 = 12.0;
    let (from, k) = on_deck(w.world, 24.0, cam);
    let (to, _) = on_deck(w.to, 90.0, cam);
    let mut trail = PathBuilder::fill();
    let mut dark = PathBuilder::fill();
    let mut light = PathBuilder::fill();
    let mut sparks = PathBuilder::fill();
    for i in 0..SPLINTERS {
        let h = |n| hash(seed.wrapping_add(900 + i * 6 + n));
        let start = from + vec2((h(0) - 0.5) * 110.0, (h(1) - 0.5) * 30.0) * k;
        let path = |t: f32| {
            let lift = (60.0 + 120.0 * h(2)) * (t * PI).sin();
            start.lerp(to, t * t) - vec2(0.0, lift * k)
        };
        let t = age as f32 / FLIGHT;
        if t < 1.0 {
            let p = path(t);
            streak(stage, &mut trail, path((t - 0.22).max(0.0)), p, 6.0 * k);
            let axis = Vec2::from_angle(h(3) * TAU + t * 11.0) * (10.0 + 14.0 * h(4)) * k;
            let side = axis.perp() * (0.35 + 0.3 * h(5));
            let chunk = [p - axis, p + side, p + axis * 0.8, p - side];
            let pb = if i % 3 == 0 { &mut light } else { &mut dark };
            stage.add_polygon(pb, &chunk);
        } else {
            let b = ((age as f32 - FLIGHT) / 14.0).min(1.0);
            let v = Vec2::from_angle(TAU * h(3)) * (60.0 + 170.0 * h(4)) * k;
            let ease = 1.0 - (1.0 - b).powi(2);
            streak(
                stage,
                &mut sparks,
                to + v * b * b,
                to + v * ease,
                5.0 * (1.0 - b),
            );
        }
    }
    wash(window, trail, color(LANTERN_AMBER.to_hex(), 0.55));
    wash(window, dark, color(0x4d3029, 1.0));
    wash(window, light, color(0xd99a5c, 1.0));
    wash(window, sparks, color(SUN_GOLD.to_hex(), 0.95));
}

/// 斷層時間: a cold wash plus ink streaks closing in from the frame edge.
fn paint_fault(window: &mut Window, stage: Stage, snap: &RenderSnapshot) {
    // Ease out over the last frames instead of snapping back to full colour.
    let k = (f32::from(snap.hud.precision_frames) / 12.0).min(1.0);
    window.paint_quad(fill(stage.full(), color(0x16365f, 0.4 * k)));
    let mid = vec2(VIEW_WIDTH_PX, VIEW_HEIGHT_PX) * 0.5;
    let mut dark = PathBuilder::fill();
    let mut pale = PathBuilder::fill();
    for i in 0..FAULT_STREAKS {
        let h = |n| hash((snap.frame / 5).wrapping_mul(53).wrapping_add(i * 4 + n));
        let v = Vec2::from_angle(TAU * (i as f32 + h(0)) / FAULT_STREAKS as f32);
        let from = mid + v * 1180.0;
        let to = mid + v * vec2(1.0, 0.62) * (690.0 + 210.0 * h(1));
        let pb = if i % 4 == 0 { &mut pale } else { &mut dark };
        streak(stage, pb, from, to, 5.0 + 17.0 * h(2));
    }
    wash(window, dark, color(0x0a1830, 0.55 * k));
    wash(window, pale, color(THUNDER_BLUE.to_hex(), 0.35 * k));
}

/// Pick the pose frame for this instant: `(rig, pose, frame index, facing
/// left)`. The rig is an `Rc` pointer copy and the caller indexes its
/// frames — nothing is cloned per frame.
fn figure_of(
    art: &Art,
    enemy_ids: &[String],
    player_rig: Option<&str>,
    history: &History,
    c: &CombatantSnapshot,
) -> Option<(Rc<Rig>, Pose, usize, bool)> {
    let id = match c.def_index {
        Some(i) => enemy_ids.get(i)?.as_str(),
        None => player_rig?,
    };
    let rig = art.rig(id)?;
    let t = history.tracks.get(&c.id)?;
    let age = history.frame.saturating_sub(t.since) as usize;
    let clock = history.frame as usize + (c.id & 0xFF) as usize * 7;
    let (pose, frame) = match c.action {
        ActionLabel::Dead => (Pose::Dead, 0),
        ActionLabel::Hitstun => {
            // Light hits flash for 2 frames, heavy for 3 (spec §5.2); the
            // flash frame is the tinted one, held until the flash is over.
            let flash = if t.hitstop <= HITSTOP_LIGHT_FRAMES {
                2
            } else {
                3
            };
            (Pose::Hit, usize::from(age >= flash))
        }
        ActionLabel::Attack => (
            Pose::Attack,
            c.swing.map_or(0, |s| {
                attack_frame(c.is_player, s, rig.frame_count(Pose::Attack))
            }),
        ),
        ActionLabel::Dodge => (Pose::Dodge, dodge_frame(age)),
        ActionLabel::Parry => (Pose::Parry, 0),
        _ if c.telegraphing && id == "boss_kitsune" => {
            (Pose::Telegraph, usize::from(c.telegraph_progress >= 0.55))
        }
        _ if c.telegraphing => (Pose::Telegraph, age / 4),
        _ if t.moved != 0 && history.frame.saturating_sub(t.moved) < 5 => (
            Pose::Walk,
            cycle_frame(clock, 28, rig.frame_count(Pose::Walk)),
        ),
        _ => (
            Pose::Idle,
            cycle_frame(clock, 56, rig.frame_count(Pose::Idle)),
        ),
    };
    Some((rig, pose, frame, t.left))
}

fn cycle_frame(clock: usize, period: usize, frames: usize) -> usize {
    (clock % period) * frames / period
}

// Index zero is also the sliding silhouette used by the after-images.
fn dodge_frame(age: usize) -> usize {
    let duration = usize::from(jh_core::constants::DODGE_IFRAME_FRAMES);
    if age < duration / 4 {
        1
    } else if age < duration * 3 / 4 {
        0
    } else {
        2
    }
}

/// The first three keys are wind-up, contact and follow-through. Extended
/// sets append anticipation, overshoot and return. Hitstop holds elapsed.
fn attack_frame(is_player: bool, s: SwingSnapshot, frames: usize) -> usize {
    let extended = frames == 6;
    let end = s.startup.saturating_add(s.active);
    if is_player && s.elapsed < s.startup {
        if extended && s.elapsed >= s.startup - s.startup / 3 {
            3
        } else {
            0
        }
    } else if s.elapsed < end {
        1
    } else if extended && s.elapsed - end < s.recovery.div_ceil(4) {
        4
    } else if extended && s.elapsed - end >= s.recovery - s.recovery / 3 {
        5
    } else {
        2
    }
}

#[allow(clippy::too_many_arguments)] // draw helpers take the whole frame context
fn paint_fighter(
    window: &mut Window,
    stage: Stage,
    art: &Art,
    enemy_ids: &[String],
    player_rig: Option<&str>,
    history: &History,
    c: &CombatantSnapshot,
    cam: Vec2,
) {
    let Some((rig, pose, i, left)) = figure_of(art, enemy_ids, player_rig, history, c) else {
        return;
    };
    let (feet, depth) = on_deck(c.world_pos, c.z, cam);
    let k = rig.scale * depth;
    if c.is_player
        && c.action != ActionLabel::Dead
        && let Some(ring) = art.icon("fx/target_ring")
    {
        stage.blit(
            window,
            ring,
            feet - vec2(100.0, 32.0) * 0.62 * depth,
            0.62 * depth,
        );
    }
    // Dodge after-images (spec §1 殘影): faint dodge poses from the trail,
    // under the body.
    if c.is_player
        && c.action == ActionLabel::Dodge
        && let Some(rig) = player_rig.and_then(|id| art.rig(id))
        && let Some(t) = history.tracks.get(&c.id)
    {
        for (i, ghost) in rig.ghosts.iter().enumerate() {
            let Some(want) = history.frame.checked_sub(AFTERIMAGE_LAG * (i as u32 + 1)) else {
                continue;
            };
            let Some(slot) = t.trail.iter().find(|s| s.frame == want) else {
                continue;
            };
            let (at, depth) = on_deck(slot.pos, slot.z, cam);
            stage.blit(window, ghost.body.get(left), at, rig.scale * depth);
        }
    }
    let body = rig.frame(pose, i).body.get(left);
    stage.blit(window, body, feet, k);

    let age = history
        .tracks
        .get(&c.id)
        .map_or(0, |t| history.frame.saturating_sub(t.since));
    let dir = if left { -1.0 } else { 1.0 };
    let chest = feet - vec2(0.0, 105.0 * k);
    // Ranged fighters (a gun-equipped player, ranged enemies) show no melee
    // slash; their muzzle flashes come from History's projectile sightings
    // (spec §6.1), painted once per ball in `paint_muzzle_flashes`.
    if !c.ranged
        && let Some(s) = c.swing
    {
        let seed = c.id as u32 ^ (c.id >> 32) as u32;
        if s.elapsed < s.startup {
            if s.finisher {
                paint_charge(
                    window,
                    stage,
                    chest,
                    s.elapsed as f32 / s.startup as f32,
                    seed,
                );
            }
        } else {
            let tint = c.is_player.then(|| weapon_tint(player_rig));
            paint_slash(window, stage, chest, dir, s, tint, seed);
        }
    }
    if c.action == ActionLabel::Parry {
        paint_parry(
            window,
            stage,
            chest + vec2(dir * 34.0, -8.0),
            age as f32 / 10.0,
        );
    }

    if !c.is_player && c.hp < c.max_hp && c.action != ActionLabel::Dead {
        let frac = (c.hp as f32 / c.max_hp.max(1) as f32).clamp(0.0, 1.0);
        let w = 74.0 * k;
        let at = feet + vec2(-w * 0.5, body.off.1.max(-215.0) * k - 12.0);
        window.paint_quad(fill(
            stage.rect(at - Vec2::splat(2.0), vec2(w + 4.0, 9.0)),
            rgb(INK),
        ));
        window.paint_quad(fill(
            stage.rect(at, vec2(w * frac, 5.0)),
            rgb(VERMILION.to_hex()),
        ));
    }
}

fn drop_icon(kind: DropLabel) -> &'static str {
    match kind {
        DropLabel::Koban => "drops/koban",
        DropLabel::Soulfire => "drops/soulfire",
        DropLabel::Onigiri => "drops/onigiri",
        DropLabel::Seal => "drops/seal",
        DropLabel::Scroll => "drops/scroll",
        DropLabel::SoulOrb => "drops/soul_orb",
        DropLabel::AnvilTicket => "drops/anvil_ticket",
        // 金色魂火 golden fire rides the soulfire art (spec §6).
        DropLabel::GoldenFire => "drops/soulfire",
    }
}

// ----------------------------------------------------------------- effects ---

fn weapon_tint(rig: Option<&str>) -> u32 {
    match rig.unwrap_or_default() {
        "super_thunder_naginata" => THUNDER_BLUE.to_hex(),
        "super_fire_fan_blade" => 0xff5821,
        "super_jade_wakizashi" => JADE_STORM.to_hex(),
        "ult_void_kanabo" => VOID_PURPLE.to_hex(),
        "ult_sunfire_halberd" | "ult_golden_dragon" => SUN_GOLD.to_hex(),
        _ => VERMILION.to_hex(),
    }
}

fn paint_charge(window: &mut Window, stage: Stage, chest: Vec2, t: f32, seed: u32) {
    let mut ink = PathBuilder::fill();
    let mut gold = PathBuilder::fill();
    for i in 0..CHARGE_STREAKS {
        let h = |n| hash(seed.wrapping_add(3 * i + n));
        let angle = TAU * (i as f32 + h(0)) / CHARGE_STREAKS as f32 + t * 0.85;
        let axis = Vec2::from_angle(angle);
        let r = 22.0 + (1.0 - t) * (80.0 + 74.0 * h(1));
        let tip = chest + axis * r;
        let root = tip + (axis - axis.perp() * 0.46) * (16.0 + h(2) * 64.0);
        streak(stage, &mut ink, tip, root, 3.0 + h(0) * 6.0);
        streak(stage, &mut gold, tip - axis * 9.0, root, 1.0 + h(1) * 2.0);
    }
    wash(window, ink, color(INK, 0.55 + t * 0.42));
    wash(window, gold, color(SUN_GOLD.to_hex(), 0.58 + t * 0.42));
}

fn wash(window: &mut Window, pb: PathBuilder, paint: Hsla) {
    if let Ok(path) = pb.build() {
        window.paint_path(path, paint);
    }
}

fn streak(stage: Stage, pb: &mut PathBuilder, a: Vec2, b: Vec2, width: f32) {
    let side = (b - a).normalize_or_zero().perp() * width;
    let mid = a.lerp(b, 0.27);
    stage.add_polygon(pb, &[a, mid + side, b, mid - side]);
}

/// Heavy strokes are fully open on the first active frame, even on a miss.
fn slash_progress(s: SwingSnapshot) -> Option<(f32, f32, f32)> {
    let age = s.elapsed.checked_sub(s.startup)?;
    let t = age as f32 / s.active.max(1) as f32;
    let tail = age.saturating_sub(s.active) as f32 / s.recovery.clamp(1, 9) as f32;
    if tail >= 1.0 {
        return None;
    }
    let head = if s.heavy {
        1.0
    } else {
        (0.52 + t * 0.96).min(1.0)
    };
    Some((head, tail, t.min(1.0)))
}

/// Sweep a tapered ribbon over the shoulder. The return stroke ends by the
/// wrist, leaving the face and the feet clear (spec §2.3).
fn paint_slash(
    window: &mut Window,
    stage: Stage,
    chest: Vec2,
    dir: f32,
    s: SwingSnapshot,
    player_tint: Option<u32>,
    seed: u32,
) {
    let tint = player_tint.unwrap_or(0x9d5034);
    let Some((head, tail, t)) = slash_progress(s) else {
        return;
    };
    let fade = 1.0 - tail;
    let (start, height, width) = if s.finisher {
        (-3.38, 128.0, 73.0)
    } else if s.heavy {
        (-2.82, 102.0, 54.0)
    } else if player_tint.is_some() {
        (-1.96, 76.0, 24.0)
    } else {
        (-1.92, 56.0, 16.0)
    };
    let center = chest - vec2(0.0, if s.heavy { 48.0 } else { 19.0 });
    let at = |u: f32, offset: f32| {
        let a = start + (1.52 - start) * (tail + (head - tail) * u);
        let (sin, cos) = a.sin_cos();
        center
            + vec2(
                dir * cos * (s.reach_px + offset),
                sin * (height + offset * 0.64),
            )
    };
    let mut stroke =
        |from: f32, to: f32, offset: f32, thick: f32, hex: u32, opacity: f32, salt: u32| {
            let mut pts = [Vec2::ZERO; 2 * (ARC_STEPS + 1)];
            for i in 0..=ARC_STEPS {
                let f = i as f32 / ARC_STEPS as f32;
                let u = from + (to - from) * f;
                let belly = (PI * f.powf(1.65)).sin().max(0.0);
                let rough = (hash(seed.wrapping_add(salt + i as u32)) - 0.5) * belly;
                let dry = salt >= 400;
                let r = offset + rough * if dry { 5.5 } else { 2.2 };
                pts[i] = at(u, r);
                pts[2 * ARC_STEPS + 1 - i] = at(
                    u,
                    r - thick * belly * (1.0 + rough * if dry { 1.9 } else { 0.09 }),
                );
            }
            stage.polygon(window, &pts, color(hex, opacity * fade));
        };
    if s.finisher {
        stroke(0.0, 1.0, 25.0, 60.0, tint, 0.2, 140);
        stroke(0.0, 1.0, 14.0, 38.0, tint, 0.52, 180);
        stroke(0.1, 1.0, 9.0, 11.0, SUN_GOLD.to_hex(), 0.97, 220);
    }
    stroke(0.0, 1.0, 3.0, width + 7.0, INK, 0.91, 0);
    stroke(0.02, 1.0, 0.0, width, tint, 0.98, 40);
    if player_tint.is_none() {
        stroke(0.2, 1.0, -5.0, 5.0, LANTERN_AMBER.to_hex(), 0.72, 80);
        return;
    }
    stroke(0.08, 0.98, -width * 0.28, width * 0.73, INK, 0.33, 60);
    stroke(0.14, 1.0, -width * 0.19, width * 0.66, tint, 0.93, 70);
    stroke(0.18, 0.99, -width * 0.13, width * 0.63, 0xffdfae, 0.18, 90);
    stroke(
        0.11,
        0.77,
        -width * 0.12,
        3.5,
        PAPER_WHITE.to_hex(),
        0.8,
        110,
    );
    stroke(
        0.28,
        1.0,
        -width * 0.38,
        width * 0.43,
        PAPER_WHITE.to_hex(),
        1.0,
        130,
    );
    for i in 0..BRISTLES {
        let h = |n| hash(seed.wrapping_add(200 + i * 6 + n));
        let (offset, hex) = match i % 4 {
            0 => (2.0 + h(0) * 7.0, INK),
            1 => (-width * (0.89 + h(0) * 0.21), INK),
            2 => (-width * h(0), tint),
            _ => (-width * (0.12 + h(0) * 0.6), PAPER_WHITE.to_hex()),
        };
        let from = 0.1 + h(1) * 0.69;
        stroke(
            from,
            (from + 0.08 + h(2) * 0.36).min(1.0),
            offset,
            1.4 + h(3) * 5.6,
            hex,
            0.88,
            400 + i * 32,
        );
    }
    for (salt, hex) in [(900, INK), (1200, SUN_GOLD.to_hex())] {
        let mut pb = PathBuilder::fill();
        for i in 0..FLECKS / 2 {
            let h = |n| hash(seed.wrapping_add(salt + i * 5 + n));
            let u = 0.32 + h(0) * 0.65;
            let a = at(
                u,
                6.0 + h(1) * (12.0 + (0.18 + t * 0.45 + tail * 0.37) * 86.0),
            );
            let delta = vec2(dir * (h(2) - 0.47), h(3) - 0.5) * (6.0 + 36.0 * h(4));
            streak(stage, &mut pb, a, a + delta, 0.7 + h(4) * 2.2);
        }
        wash(window, pb, color(hex, fade));
    }
}

fn paint_glow(window: &mut Window, stage: Stage, at: Vec2, k: f32, kind: DropLabel, bob: f32) {
    let hex = match kind {
        DropLabel::Soulfire | DropLabel::Seal => JADE_STORM.to_hex(),
        DropLabel::SoulOrb => VERMILION.to_hex(),
        DropLabel::Scroll => VOID_PURPLE.to_hex(),
        _ => LANTERN_AMBER.to_hex(),
    };
    for (r, opacity) in [(38.0, 0.13), (23.0, 0.32), (5.0, 0.7)] {
        let w = vec2(r * k, 0.0);
        let h = vec2(0.0, (73.0 + bob * 4.0) * k);
        stage.polygon(
            window,
            &[at - h, at + w, at + h * 0.35, at - w],
            color(hex, opacity),
        );
    }
    let mut motes = PathBuilder::fill();
    for i in 0..WISPS {
        let p = at + vec2((i as f32 - 1.5) * 15.0, -12.0 - 40.0 * hash(i) - bob * 3.0) * k;
        streak(stage, &mut motes, p, p - vec2(1.0, 10.0 * k), 1.9 * k);
    }
    wash(window, motes, color(hex, 0.89));
}

fn paint_parry(window: &mut Window, stage: Stage, at: Vec2, t: f32) {
    if t >= 1.0 {
        return;
    }
    let r = 26.0 + 46.0 * t;
    const RING_STEPS: usize = 28; // ours
    let mut pts = [Vec2::ZERO; 2 * (RING_STEPS + 1)];
    for i in 0..=RING_STEPS {
        let axis = Vec2::from_angle(i as f32 / RING_STEPS as f32 * TAU) * vec2(0.6, 1.0);
        pts[i] = at + axis * r;
        pts[2 * RING_STEPS + 1 - i] = at + axis * (r - 6.0 * (1.0 - t));
    }
    stage.polygon(window, &pts, color(SUN_GOLD.to_hex(), 0.9 * (1.0 - t)));
    paint_star(window, stage, at, 46.0 * (1.0 - t * 0.5), 1.0 - t);
}

/// Guard cross for parries only (spec §5.2).
fn paint_star(window: &mut Window, stage: Stage, at: Vec2, r: f32, alpha: f32) {
    const POINTS: usize = 8; // ours
    let pts: [Vec2; POINTS] = std::array::from_fn(|i| {
        let len = if i % 2 == 0 { r } else { r * 0.13 };
        at + Vec2::from_angle(i as f32 * TAU / POINTS as f32 + 0.3) * len
    });
    stage.polygon(window, &pts, color(PAPER_WHITE.to_hex(), alpha));
}

/// Muzzle flashes where balls first appeared (spec §6.1): the flash lives
/// [`FLASH_FRAMES`] frames at the sighting position, offset along the flight
/// direction — mirrored when the ball flies left, as the old gunner flash was.
fn paint_muzzle_flashes(
    window: &mut Window,
    stage: Stage,
    art: &Art,
    history: &History,
    cam: Vec2,
) {
    let Some(flash) = art.icon("fx/muzzle_flash") else {
        return;
    };
    for f in &history.flashes {
        let age = history.frame.saturating_sub(f.frame);
        if age >= FLASH_FRAMES {
            continue;
        }
        let (at, k) = on_deck(f.world, f.z, cam);
        // The player's barrel dips as the recoil pose takes over.
        let (x, y) = if f.player {
            (
                if f.left { -274.0 } else { 154.0 },
                -119.0 + 4.0 * age as f32,
            )
        } else {
            (if f.left { -232.0 } else { 100.0 }, -144.0)
        };
        let extra = if f.finisher {
            0.95 * (1.0 - age as f32 / FLASH_FRAMES as f32)
        } else {
            0.0
        };
        let pivot = vec2(if f.left { 120.0 } else { 0.0 }, 40.0);
        stage.blit(
            window,
            flash,
            at + (vec2(x, y) - pivot * extra) * k,
            k * (1.0 + extra),
        );
    }
}

fn paint_stain(window: &mut Window, stage: Stage, b: &Burst, age: u32, cam: Vec2) {
    if age < BURST_FRAMES / 2 {
        return;
    }
    let (feet, k) = on_deck(b.world, 0.0, cam);
    let mut pb = PathBuilder::fill();
    for i in 0..STAIN_DROPS {
        let h = |n| hash(b.seed.wrapping_add(i * 6 + n));
        let p = feet + vec2(b.dir * (10.0 + 100.0 * h(0)), (h(1) - 0.5) * 24.0) * k;
        let r = (3.0 + 17.0 * h(2)) * k;
        streak(
            stage,
            &mut pb,
            p - vec2(r, 0.0),
            p + vec2(r * 1.6, 1.5),
            r * 0.29,
        );
    }
    wash(
        window,
        pb,
        color(INK, 0.95 * (1.0 - age as f32 / STAIN_FRAMES as f32)),
    );
}

/// Splinters fly along the cut. Heavy hits leave a tilted pressure wave.
fn paint_burst(window: &mut Window, stage: Stage, b: &Burst, age: u32, cam: Vec2) {
    let t = age as f32 / BURST_FRAMES as f32;
    let (feet, k) = on_deck(b.world, b.z, cam);
    let at = feet - vec2(0.0, 104.0 * k);
    let heavy = b.heavy || b.finisher;
    let power = k * if b.finisher {
        1.84
    } else if b.heavy || b.kill {
        1.18
    } else {
        0.76
    };
    let fly = 1.0 - (1.0 - t).powi(3);
    let mut ink = PathBuilder::fill();
    for i in 0..INK_DROPS {
        let h = |n| hash(b.seed.wrapping_add(i * 6 + n));
        let v = vec2(b.dir * (h(0) * 1.65 - 0.35), h(1) * 1.84 - 1.38);
        let p = at + v * (14.0 + fly * 120.0) * power + vec2(0.0, 130.0 * t * t);
        let r = (1.3 + 5.0 * h(2).powi(2)) * power * (1.0 - 0.48 * t);
        let axis = (v + vec2(0.0, t * t * 1.7)).normalize_or_zero();
        let side = axis.perp() * r;
        let tip = axis * r;
        stage.add_polygon(
            &mut ink,
            &[
                p - tip * (2.0 + h(3) * 6.0),
                p + side * 0.84,
                p + side * 0.68 + tip,
                p + tip * 1.55,
                p + tip * 1.3 - side * 0.8,
                p - side,
            ],
        );
    }
    wash(window, ink, color(0x110b0b, 0.98 * (1.0 - t * t)));
    let mut sparks = PathBuilder::fill();
    let mut white = PathBuilder::fill();
    let mut red = PathBuilder::fill();
    for i in 0..GOLD_SPARKS {
        let h = |n| hash(b.seed.wrapping_add(900 + i * 6 + n));
        let a = TAU * (i as f32 + h(0)) / GOLD_SPARKS as f32;
        let v = vec2((a.cos() + 0.32) * b.dir, a.sin() - 0.16).normalize_or_zero();
        let p = at + v * (5.0 + fly * (45.0 + h(1) * 119.0)) * power;
        let length = (9.0 + 109.0 * h(2).powi(2)) * power * (1.0 - t);
        streak(stage, &mut sparks, p, p + v * length, 0.8 + h(3) * 2.0);
        if i < LIGHT_SPARKS && !heavy {
            streak(stage, &mut red, p - v * 6.0, p + v * length * 0.8, 2.4);
        }
        if i < SHOCK_RAYS && t < 0.4 {
            let axis = Vec2::from_angle((i as f32 + h(4)) * TAU / SHOCK_RAYS as f32);
            streak(
                stage,
                &mut white,
                at - axis * 6.0,
                at + axis * (18.0 + 95.0 * h(5)) * power,
                0.8 + h(0) * 2.6,
            );
        }
    }
    if !heavy {
        wash(window, red, color(VERMILION.to_hex(), 1.0 - t));
    }
    wash(window, sparks, color(SUN_GOLD.to_hex(), 1.0 - t * t));
    if t < 0.4 {
        wash(window, white, color(PAPER_WHITE.to_hex(), 1.0 - t * 2.5));
        // A separate hot core keeps overlapping rays from cutting a hole.
        let axis = vec2(b.dir, -0.48) * power;
        let side = axis.perp();
        stage.polygon(
            window,
            &[
                at - axis * 40.0,
                at - side * 5.0,
                at + axis * 26.0,
                at + side * 6.0,
            ],
            color(PAPER_WHITE.to_hex(), 1.0 - t * 2.5),
        );
        if heavy {
            let (scale, width, hex) = if b.finisher {
                (1.55, 21.0, SUN_GOLD)
            } else {
                (1.0, 11.0, PAPER_WHITE)
            };
            let r = (90.0 + fly * 57.0) * scale;
            let mut pts = [Vec2::ZERO; 2 * (ARC_STEPS + 1)];
            for i in 0..=ARC_STEPS {
                let f = i as f32 / ARC_STEPS as f32;
                let a = 1.0 + f * 4.8;
                let v = vec2((0.28 * a.cos() + 0.16 * a.sin()) * b.dir, a.sin());
                let p = at - vec2(b.dir * 35.0, 0.0);
                pts[i] = p + v * r;
                pts[2 * ARC_STEPS + 1 - i] = p + v * (r - width * (PI * f).sin());
            }
            stage.polygon(window, &pts, color(hex.to_hex(), 0.8 * (1.0 - t * 2.5)));
        }
    }
    if b.kill {
        let mut wisps = PathBuilder::fill();
        for i in 0..WISPS {
            let p = at + vec2((i as f32 - 1.5) * 20.0, 15.0 - fly * 125.0);
            streak(
                stage,
                &mut wisps,
                p,
                p + vec2((t * 7.0 + i as f32).sin() * 12.0, -33.0),
                3.5 * (1.0 - t),
            );
        }
        wash(window, wisps, color(JADE_STORM.to_hex(), 0.8 * (1.0 - t)));
    }
}

fn paint_splash(window: &mut Window, stage: Stage, s: &Splash, age: u32, cam: Vec2, wet: bool) {
    let (feet, k) = on_deck(s.world, 0.0, cam);
    let t = age as f32 / SPLASH_FRAMES as f32;
    let size = k * if s.dash { 1.68 } else { 1.18 };
    let mut dust = PathBuilder::fill();
    let base = feet + vec2(s.dir * 18.0, 3.0);
    let extent = vec2(s.dir, -0.42) * size * (18.0 + 89.0 * t);
    stage.polygon(
        window,
        &[
            base,
            base + extent * 0.42 - vec2(0.0, 11.0),
            base + extent,
            base + extent * 0.56 + vec2(0.0, 8.0),
            base + vec2(extent.x * 0.8, -2.0),
        ],
        color(PAPER_WHITE.to_hex(), 0.55 * (1.0 - t)),
    );
    let mut drops = PathBuilder::fill();
    for i in 0..SPRAY {
        let h = |n| hash(s.seed.wrapping_add(i * 5 + n));
        let v = vec2(s.dir * (0.25 + h(0)), -h(1) * 0.64);
        let foot = feet + vec2(s.dir * (12.0 + h(2) * 16.0), h(3) * 7.0);
        let p = foot + v * (16.0 + 105.0 * t) * size + vec2(0.0, 44.0 * t * t * size);
        if i % 2 == 0 {
            streak(
                stage,
                &mut dust,
                foot,
                p,
                (1.0 + 7.0 * h(4)) * size * (1.0 - t),
            );
        }
        if wet {
            let tip = p - vec2(0.0, h(4) * 82.0 * t * (1.0 - t));
            streak(
                stage,
                &mut drops,
                tip,
                tip + v * (4.0 + 12.0 * h(3)),
                (0.7 + 1.9 * h(4)) * size,
            );
        }
    }
    wash(window, dust, color(PAPER_WHITE.to_hex(), 0.64 * (1.0 - t)));
    if wet {
        wash(window, drops, color(0xd6e5e9, 0.92 * (1.0 - t * t)));
    }
}

// ----------------------------------------------------------------- weather ---

/// The back sheet ends on the boards. The near sheet crosses the camera.
/// Weather builds over an act: 0 on its first wave, 1 from its fourth.
fn storm_of(wave: usize) -> f32 {
    (wave as f32 / 3.0).min(1.0)
}

/// Distant lightning behind the fighters: one soft swell about every nine
/// seconds, never a strobe.
fn paint_lightning(window: &mut Window, stage: Stage, frame: u32, storm: f32) {
    const PERIOD: u32 = 540;
    const GLOW: u32 = 40;
    let at = (hash(frame / PERIOD * 13) * (PERIOD - GLOW) as f32) as u32;
    let age = (frame % PERIOD).wrapping_sub(at);
    if storm >= 1.0 && age < GLOW {
        let k = (age as f32 / 6.0).min(1.0) * (1.0 - age as f32 / GLOW as f32);
        window.paint_quad(fill(stage.full(), color(0xb9d4ff, 0.2 * k)));
    }
}

fn paint_rain(window: &mut Window, stage: Stage, secs: f32, cam: Vec2, storm: f32) {
    let density = 0.55 + 1.05 * storm;
    let mut mist = PathBuilder::fill();
    for (count, len, speed, width, alpha, salt) in [
        (FAR_RAIN, 51.0, 1150.0, 1.5, 0.3, 0),
        (NEAR_RAIN, 105.0, 1750.0, 2.35, 0.37, 700),
    ] {
        let mut pb = PathBuilder::fill();
        for i in 0..(count as f32 * density) as u32 {
            let h = |n| hash(salt + i * 7 + n);
            let ground = DECK_BACK_Y + (DECK_FRONT_Y - DECK_BACK_Y) * h(0);
            let end = if salt == 0 {
                ground
            } else {
                VIEW_HEIGHT_PX + 160.0
            };
            let phase =
                (h(1) * (end + 280.0) + secs * speed * (0.8 + 0.4 * h(2))) % (end + 280.0) - 110.0;
            let slant = vec2(-0.28 - h(3) * 0.1, 1.0);
            let at =
                vec2(h(4) * (VIEW_WIDTH_PX + 360.0) - 30.0, 0.0) + slant * phase.min(end) - cam;
            if phase < end {
                let top = at - slant * len * (0.44 + h(5) * 0.98);
                let w = vec2(width * (0.5 + h(6) * 0.8), 0.0);
                stage.add_polygon(&mut pb, &[top, at + w, at]);
            } else if salt == 0 {
                let t = (phase - end) / 170.0;
                let r = 4.0 + 10.0 * t;
                for side in [-1.0, 1.0] {
                    streak(
                        stage,
                        &mut mist,
                        at,
                        at + vec2(side * r, -r * (1.0 - t)),
                        1.6 * (1.0 - t),
                    );
                }
                streak(
                    stage,
                    &mut mist,
                    at - vec2(r, 0.0),
                    at + vec2(r, 0.0),
                    1.0 - t,
                );
            }
        }
        wash(window, pb, hsla(0.62, 0.45, 0.88, alpha));
    }
    wash(window, mist, color(0xdde5ec, 0.68));
}

/// Embers lifting off the burning town, thickest at the lower left.
fn paint_embers(window: &mut Window, stage: Stage, cam: Vec2, secs: f32) {
    for (hex, salt) in [(0xff7a2a, 0u32), (0xffc85a, 300)] {
        let mut pb = PathBuilder::fill();
        for i in 0..EMBERS {
            let h = |n: u32| hash(salt + i * 4 + n);
            let life = (secs * (0.10 + 0.12 * h(0)) + h(1)).fract();
            let x = h(2).powf(1.5) * VIEW_WIDTH_PX
                + (secs * 1.3 + h(3) * TAU).sin() * 26.0
                + life * 160.0
                - cam.x;
            let p = vec2(x, 1090.0 - life * 760.0);
            let r = (1.6 + 2.6 * h(3)) * (1.0 - life * 0.7);
            stage.add_polygon(
                &mut pb,
                &[
                    p + vec2(r, -r * 2.2),
                    p + vec2(r, 0.0),
                    p + vec2(-r * 0.6, r * 1.8),
                    p - vec2(r, 0.0),
                ],
            );
        }
        if let Ok(path) = pb.build() {
            window.paint_path(path, color(hex, 0.85));
        }
    }
}

fn paint_petals(window: &mut Window, stage: Stage, art: &Art, cam: Vec2, secs: f32) {
    const SPRITES: [&str; 4] = [
        "fore/petal_0",
        "fore/petal_1",
        "fore/petal_2",
        "fore/petal_3",
    ];
    for i in 0..PETALS {
        let h = |n: u32| hash(7000 + i * 5 + n);
        let k = if i < 4 {
            1.2 + 0.75 * h(0)
        } else {
            0.28 + 0.49 * h(0)
        };
        let y = (h(1) * 1200.0 + secs * (38.0 + 40.0 * k)) % 1200.0 - 60.0;
        let x = (h(2) * 2100.0 - secs * (46.0 + 50.0 * k) - cam.x * k
            + (secs * 1.4 + h(3) * TAU).sin() * 34.0)
            .rem_euclid(2100.0)
            - 90.0;
        let turn = (secs * (1.5 + 2.0 * h(4))) as usize + i as usize;
        if let Some(s) = art.icon(SPRITES[turn % SPRITES.len()]) {
            let roll = (secs * (2.6 + h(4) * 2.0) + TAU * h(0)).cos().abs();
            let dim = Vec2::from(s.size) * k * vec2(0.24 + roll * 0.76, 1.0 - 0.28 * roll);
            stage.blit_sized(window, s, vec2(x, y) - dim * 0.5, dim);
        }
    }
}

fn phantom_offset(t: f32) -> Vec2 {
    let remaining = 1.0 - t;
    vec2(
        189.0 * (1.0 - remaining.powi(5)),
        -24.0 * (1.0 - remaining.powi(2)) + 6.0 * (PI * t).sin(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fox_phantoms_spread_without_jumping_back() {
        let mut last = Vec2::ZERO;
        for frame in 0..=36 {
            let offset = phantom_offset(frame as f32 / 36.0);
            assert!(offset.is_finite() && offset.x >= last.x && offset.x <= 189.0);
            assert!(offset.y <= last.y && offset.y >= -24.01);
            last = offset;
        }
    }

    #[test]
    fn pillar_starts_upright_and_lands_on_the_last_tilt() {
        assert_eq!(fall_frame(0.0), 0);
        assert_eq!(fall_frame(1.0), PILLAR_FALL_DEG.len() - 1);
    }

    #[test]
    fn icicle_reaches_the_ring_at_activation() {
        assert!(icicle_height(ICICLE_DELAY_FRAMES) > icicle_height(1));
        assert!(icicle_height(1) > 0.0);
        assert_eq!(icicle_height(0), 0.0);
    }

    #[test]
    fn extra_poses_preserve_cycle_length_and_contact() {
        assert_eq!([0, 2, 3, 8, 9, 11].map(dodge_frame), [1, 1, 0, 0, 2, 2]);
        for period in [28, 56] {
            for tick in 0..period {
                assert_eq!(
                    cycle_frame(tick, period, 8) / 2,
                    cycle_frame(tick, period, 4)
                );
            }
            assert_eq!(cycle_frame(period, period, 8), 0);
        }
        let frames = [0, 8, 11, 14, 15, 19, 25].map(|elapsed| {
            attack_frame(
                true,
                SwingSnapshot {
                    elapsed,
                    startup: 11,
                    active: 4,
                    recovery: 15,
                    heavy: true,
                    finisher: false,
                    reach_px: 210.0,
                },
                6,
            )
        });
        assert_eq!(frames, [0, 3, 1, 1, 4, 2, 5]);
    }

    #[test]
    fn heavy_opens_at_startup_and_held_elapsed_keeps_the_arc() {
        let mut s = SwingSnapshot {
            heavy: true,
            finisher: false,
            reach_px: 210.0,
            elapsed: 10,
            startup: 11,
            active: 4,
            recovery: 15,
        };
        assert_eq!(slash_progress(s), None);
        s.elapsed = s.startup;
        assert_eq!(slash_progress(s), Some((1.0, 0.0, 0.0)));
        assert_eq!(attack_frame(true, s, 3), 1);
        assert_eq!(attack_frame(true, s, 6), 1);
        s.finisher = true;
        assert_eq!(slash_progress(s), Some((1.0, 0.0, 0.0)));
        s.heavy = false;
        s.finisher = false;
        assert!(slash_progress(s).unwrap().0 < 1.0);
        s.elapsed += s.active + 1;
        assert!(slash_progress(s).unwrap().1 > 0.0);
        s.elapsed += 9;
        assert_eq!(slash_progress(s), None);
    }
}
