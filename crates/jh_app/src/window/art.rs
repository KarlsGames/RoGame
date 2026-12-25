//! Loads `assets/art`: every prop, character, weapon and HUD piece is its own
//! SVG; `scene.ron` — plus `scene_act2.ron` / `scene_act3.ron` for later acts —
//! stacks props into parallax layers, `characters.ron` pairs a body with a
//! weapon (the player gets one rig per held weapon, keyed by weapon id, its
//! blade and pose set from `player_weapons.ron`), `poses.ron` moves the named
//! limb groups. Everything is rasterised up front, so a frame only blits
//! textures.
//!
//! See `assets/art/README.md` for how to edit the art.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context as _, Result, anyhow};
use gpui::{RenderImage, SvgRenderer};
use image::{Frame, RgbaImage};
use serde::Deserialize;
use serde::de::DeserializeOwned;

/// Texture pixels per stage pixel for characters and HUD (kept crisp when the
/// window is larger than the 1920×1080 stage).
const DETAIL: f32 = 1.2;
// Keep the player's blade supersampled. Enemy frames also occupy the
// mirrored atlas and reflection cache when a crowd surrounds the player.
const ENEMY_DETAIL: f32 = 0.9;
/// Wet-deck reflection: vertical squash (spec §2.5) and peak opacity.
const REFLECT_SQUASH: f32 = 0.45;
const REFLECT_ALPHA: f32 = 0.24;
/// Character ink-line wobble, texture pixels either way, and how strongly the
/// paper grain darkens / lightens the paint. Both read `fx/brush_noise.svg`.
const BRUSH_WOBBLE: f32 = 0.68; // ours
const BRUSH_GRAIN: f32 = 0.16; // ours
/// Opacity steps cycled by [`Anim::Flicker`]; gpui cannot fade a blit.
const FLICKER: [f32; 6] = [1.0, 0.9, 0.96, 0.8, 0.93, 0.86];
/// Contact-shadow opacity steps, opaque to faint (spec §2.5): the shadow's
/// alpha is `(1 - z / 260).clamp(0.15, 0.72)`, baked into the textures
/// because gpui cannot fade a blit.
pub(crate) const SHADOW_STEPS: [f32; 4] = [0.72, 0.53, 0.34, 0.15];
/// Opacity steps of the player's dodge after-images (spec §1 殘影); baked
/// into the textures for the same reason.
const GHOST_STEPS: [f32; 2] = [0.5, 0.25];
/// Slack around the weapon's swing when the body canvas is enlarged, SVG
/// units: brush wobble (~2.6 texture px) plus the Danger tint's dilate (3)
/// and blur (~8) halo (~11 units).
const CANVAS_MARGIN: f32 = 14.0;

// ------------------------------------------------------------- RON schema ---

/// One parallax layer, listed back to front.
#[derive(Debug, Deserialize)]
struct LayerDef {
    #[allow(dead_code)] // names the layer for whoever edits scene.ron
    name: String,
    parallax: (f32, f32),
    /// Drawn after the fighters instead of before them.
    #[serde(default)]
    in_front: bool,
    /// Depth-of-field blur: Gaussian standard deviation in stage pixels,
    /// applied to every prop of the layer at load time (0 keeps the ink
    /// sharp). See [`blur_prepare`].
    #[serde(default)]
    blur: f32,
    props: Vec<PropDef>,
}

/// One SVG placed on a layer. `at` is its top-left corner in stage pixels.
#[derive(Debug, Deserialize)]
struct PropDef {
    svg: String,
    at: (f32, f32),
    #[serde(default = "one")]
    scale: f32,
    #[serde(default)]
    anim: Anim,
    /// Constant horizontal scroll, px/s.
    #[serde(default)]
    drift: f32,
}

fn one() -> f32 {
    1.0
}

/// How a prop's animation frames are derived from its single SVG.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
enum Anim {
    #[default]
    Still,
    /// Re-roll the `seed="1"` noise per frame: flames and smoke boil.
    Boil(u8),
    /// Cycle opacity: lantern light breathes.
    Flicker,
}

#[derive(Debug, Deserialize)]
struct RigDef {
    svg: String,
    #[serde(default)]
    weapon: Option<String>,
    scale: f32,
    /// Pose set in `poses.ron`.
    poses: String,
}

/// What a fighter is doing, as far as the artwork is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
pub enum Pose {
    Idle,
    Walk,
    Telegraph,
    Attack,
    Hit,
    Dodge,
    Parry,
    Dead,
}

/// Whole-figure treatment of one pose frame.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
enum Tint {
    #[default]
    None,
    /// Paper-white silhouette (spec §2.5 `flash`).
    Flash,
    /// Vermilion halo warning of an attack.
    Danger,
    /// Translucent blue after-image (dodge i-frames).
    Ghost,
    /// Drained of colour.
    Ash,
}

#[derive(Debug, Deserialize)]
struct FrameDef {
    #[serde(default)]
    tint: Tint,
    /// Limb group id → (degrees clockwise, dx, dy).
    parts: HashMap<String, (f32, f32, f32)>,
}

// ----------------------------------------------------------- loaded assets ---

/// A texture trimmed to its inked pixels. `off` / `size` are in SVG units.
#[derive(Clone)]
pub struct Sprite {
    pub img: Arc<RenderImage>,
    pub off: (f32, f32),
    pub size: (f32, f32),
}

pub struct Prop {
    pub frames: Vec<Sprite>,
    pub at: (f32, f32),
    pub scale: f32,
    pub drift: f32,
}

pub struct Layer {
    pub parallax: (f32, f32),
    pub in_front: bool,
    pub props: Vec<Prop>,
}

/// The atlas needs a separate image for each facing. Only mirror poses we draw.
pub struct Facings {
    right: Sprite,
    left: OnceCell<Sprite>,
}

impl Facings {
    fn new(right: Sprite) -> Self {
        Self {
            right,
            left: OnceCell::new(),
        }
    }

    pub fn get(&self, left: bool) -> &Sprite {
        let right = &self.right;
        if !left {
            return right;
        }
        self.left.get_or_init(|| {
            let src = pixel_view(&right.img).expect("baked sprite has a frame");
            Sprite {
                img: texture(image::imageops::flip_horizontal(&src)),
                off: (-right.off.0 - right.size.0, right.off.1),
                size: right.size,
            }
        })
    }

    // Eviction must not create a mirror just to discard it.
    fn iter(&self) -> impl Iterator<Item = &Sprite> {
        std::iter::once(&self.right).chain(self.left.get())
    }
}

pub struct Figure {
    pub body: Facings,
    pub reflection: Facings,
}

pub struct Rig {
    pub scale: f32,
    /// Faint copies of the dodge pose for after-images (spec §1 殘影), one
    /// per entry of [`GHOST_STEPS`], or the fox's translucent telegraph frames.
    pub ghosts: Vec<Figure>,
    figures: Vec<Figure>,
    poses: HashMap<Pose, Vec<usize>>,
}

impl Rig {
    pub fn frame_count(&self, pose: Pose) -> usize {
        self.poses.get(&pose).map_or(0, Vec::len)
    }

    /// Repeated frames share one figure without changing the animation timing.
    pub fn frame(&self, pose: Pose, index: usize) -> &Figure {
        let frames = self.poses.get(&pose).unwrap_or(&self.poses[&Pose::Idle]);
        &self.figures[frames[index % frames.len()]]
    }

    /// Every texture of this rig — every pose frame's bodies and
    /// reflections plus the ghosts — for evicting when the rig is dropped.
    pub fn sprites(&self) -> impl Iterator<Item = Sprite> {
        self.figures
            .iter()
            .chain(&self.ghosts)
            .flat_map(|f| f.body.iter().chain(f.reflection.iter()).cloned())
    }
}

pub struct Art {
    /// Scenery layers of the displayed act; an act switch replaces them.
    pub layers: RefCell<Vec<Layer>>,
    /// Character rigs: enemy characters by their id, and the player's one
    /// rig per held weapon keyed by weapon id (spec §1 arsenal — the scene
    /// draws the active slot's rig). Behind a `RefCell` because a freshly
    /// baked player rig is adopted while the view runs. `Rc` so a frame's
    /// `rig()` lookups are pointer copies, never deep clones.
    rigs: RefCell<HashMap<String, Rc<Rig>>>,
    /// Which rigs are the player's, so the eviction pass tells them from
    /// enemy rigs, which are never dropped.
    player_keys: RefCell<HashSet<String>>,
    icons: HashMap<String, Facings>,
    /// Contact shadows, one per opacity step of [`SHADOW_STEPS`].
    pub shadows: Vec<Sprite>,
}

impl Art {
    /// The rig of `id` — an `Rc` pointer copy into the map (textures are
    /// `Arc`s); `None` when `id` has no artwork.
    pub fn rig(&self, id: &str) -> Option<Rc<Rig>> {
        self.rigs.borrow().get(id).cloned()
    }

    /// Stand-alone sprite from `hud/`, `drops/`, `fx/`, `fore/`, `cards/` or `props/`.
    pub fn icon(&self, name: &str) -> Option<&Sprite> {
        self.facing_icon(name, false)
    }

    pub fn facing_icon(&self, name: &str, left: bool) -> Option<&Sprite> {
        self.icons.get(name).map(|icon| icon.get(left))
    }

    /// File a freshly baked player rig under `id` — a background load landed
    /// while the view runs. The `Rc` wrap happens here: `Rig`s cross threads
    /// un-wrapped (`Rc` is not `Send`), so the UI thread owns the wrapping.
    pub fn set_player_rig(&self, id: String, rig: Rig) {
        self.rigs.borrow_mut().insert(id.clone(), Rc::new(rig));
        self.player_keys.borrow_mut().insert(id);
    }

    /// Drop the player rigs whose ids are not in `held` — the weapons the
    /// run holds — except `keep`, the rig the scene is still drawing until
    /// its replacement lands; their textures come back for evicting. Enemy
    /// rigs are never dropped.
    pub fn retain_player_rigs(&self, held: &HashSet<&str>, keep: Option<&str>) -> Vec<Sprite> {
        let stale: Vec<String> = self
            .player_keys
            .borrow()
            .iter()
            .filter(|key| !held.contains(key.as_str()) && !keep.is_some_and(|k| k == key.as_str()))
            .cloned()
            .collect();
        let mut out = Vec::new();
        for id in &stale {
            if let Some(rig) = self.rigs.borrow_mut().remove(id) {
                out.extend(rig.sprites());
            }
            self.player_keys.borrow_mut().remove(id);
        }
        out
    }

    /// Every sprite of this artwork — scenery layers, all rig poses' bodies
    /// and reflections, ghosts, icons and shadows — for evicting its
    /// textures when the artwork is replaced (F5). Collected up front: the
    /// layers and rigs live behind a `RefCell`, so no borrowing iterator can
    /// outlive the call.
    pub fn sprites(&self) -> impl Iterator<Item = Sprite> {
        let mut sprites = Vec::new();
        for layer in self.layers.borrow().iter() {
            for prop in &layer.props {
                sprites.extend(prop.frames.iter().cloned());
            }
        }
        for rig in self.rigs.borrow().values() {
            sprites.extend(rig.sprites());
        }
        sprites.extend(self.icons.values().flat_map(Facings::iter).cloned());
        sprites.extend(self.shadows.iter().cloned());
        sprites.into_iter()
    }

    /// Load the whole art library. `act` picks the scenery file (an act
    /// switch reloads one act's layers through [`load_scenery`](Self::load_scenery));
    /// `player_weapons` are the ids of the weapons the run holds — the
    /// player's rig is baked once per id, keyed by it (the starting pair is
    /// `--weapon` plus the sim's second slot).
    pub fn load(dir: &Path, act: usize, player_weapons: &[String]) -> Result<Self> {
        let renderer = SvgRenderer::new(Arc::new(()));
        // Scenery has a few slow drawings, characters many quick ones:
        // overlapping the two keeps every core busy.
        let (layers, rigs) = std::thread::scope(|s| {
            let layers = s.spawn(|| load_layers(&renderer, dir, act));
            let rigs = load_rigs(&renderer, dir, player_weapons);
            (layers.join().expect("scenery loader panicked"), rigs)
        });
        Ok(Self {
            layers: RefCell::new(layers?),
            // `load_rigs` ran inside the scope; wrap its rigs after the
            // join, on this thread.
            rigs: RefCell::new(
                rigs?
                    .into_iter()
                    .map(|(id, rig)| (id, Rc::new(rig)))
                    .collect(),
            ),
            player_keys: RefCell::new(player_weapons.iter().cloned().collect()),
            icons: load_icons(&renderer, dir)?,
            shadows: load_shadows(&renderer, dir)?,
        })
    }

    /// Rasterise one act's scenery with its own renderer: act switches run
    /// this off the UI thread and swap the result in when it lands.
    pub fn load_scenery(dir: &Path, act: usize) -> Result<Vec<Layer>> {
        load_layers(&SvgRenderer::new(Arc::new(())), dir, act)
    }

    /// Write one contact sheet per character: every pose frame, facing right.
    pub fn write_sheets(&self, out: &Path) -> Result<()> {
        const CELL: (u32, u32) = (440, 380);
        const ORDER: [Pose; 8] = [
            Pose::Idle,
            Pose::Walk,
            Pose::Telegraph,
            Pose::Attack,
            Pose::Hit,
            Pose::Dodge,
            Pose::Parry,
            Pose::Dead,
        ];
        fs::create_dir_all(out)?;
        for (id, rig) in self.rigs.borrow().iter() {
            let figures: Vec<&Figure> = ORDER
                .iter()
                .filter_map(|p| rig.poses.get(p))
                .flatten()
                .map(|&i| &rig.figures[i])
                .collect();
            let cols = 6;
            let rows = (figures.len() as u32).div_ceil(cols);
            let mut sheet = RgbaImage::from_pixel(
                cols * CELL.0,
                rows * CELL.1,
                image::Rgba([0x4a, 0x45, 0x58, 255]),
            );
            // Keep one foot anchor and one scale across poses, even for oversized bosses.
            let (mut min, mut max) = (glam::Vec2::ZERO, glam::Vec2::ZERO);
            for fig in &figures {
                let s = fig.body.get(false);
                let start = glam::Vec2::from(s.off);
                min = min.min(start);
                max = max.max(start + glam::Vec2::from(s.size));
            }
            let cell = glam::vec2(CELL.0 as f32, CELL.1 as f32);
            let px = (DETAIL * rig.scale).min(((cell - 12.0) / (max - min)).min_element());
            let anchor = (cell - (min + max) * px) * 0.5;
            for (i, fig) in figures.iter().enumerate() {
                let i = i as u32;
                let s = fig.body.get(false);
                let x = ((i % cols) * CELL.0) as f32 + anchor.x + s.off.0 * px;
                let y = ((i / cols) * CELL.1) as f32 + anchor.y + s.off.1 * px;
                let mut img = pixels(&s.img)?;
                let width = (s.size.0 * px).round().max(1.0) as u32;
                let height = (s.size.1 * px).round().max(1.0) as u32;
                if img.dimensions() != (width, height) {
                    img = image::imageops::resize(
                        &img,
                        width,
                        height,
                        image::imageops::FilterType::Triangle,
                    );
                }
                swap_red_blue(&mut img);
                image::imageops::overlay(&mut sheet, &img, x as i64, y as i64);
            }
            sheet.save(out.join(format!("{id}.png")))?;
        }
        Ok(())
    }
}

// ----------------------------------------------------------------- loading ---

fn read_ron<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    ron::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

fn read_svg(dir: &Path, name: &str) -> Result<String> {
    let path = dir.join(format!("{name}.svg"));
    fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
}

/// Map over `items` on every core, keeping order; the first error wins.
fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> Result<R> + Sync) -> Result<Vec<R>> {
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(4, usize::from);
    let mut done: Vec<(usize, Result<R>)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers.min(items.len()))
            .map(|_| {
                s.spawn(|| {
                    let mut out = Vec::new();
                    while let Some((i, item)) = {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        items.get(i).map(|item| (i, item))
                    } {
                        out.push((i, f(item)));
                    }
                    out
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("art worker panicked"))
            .collect()
    });
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

/// Scenery file per act index: act 1 is `scene.ron`; later acts add
/// `scene_act<N>.ron` (1-based, like the act names). A missing file is the
/// caller's cue to keep the previous act's scenery, not the loader's error.
pub(crate) fn scene_file(act: usize) -> String {
    if act == 0 {
        "scene.ron".to_owned()
    } else {
        format!("scene_act{}.ron", act + 1)
    }
}

/// Rasterise every distinct (svg, scale, anim, blur) once, all in one
/// parallel batch. `blur` is the layer's depth-of-field (see
/// [`blur_prepare`]); two props sharing an SVG but not the blur bake
/// separately, since the blurred drawing is a different texture.
fn load_layers(renderer: &SvgRenderer, dir: &Path, act: usize) -> Result<Vec<Layer>> {
    let defs: Vec<LayerDef> = read_ron(&dir.join(scene_file(act)))?;
    let key = |p: &PropDef, blur: f32| (p.svg.clone(), p.scale.to_bits(), p.anim, blur.to_bits());
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();
    let mut grows = HashMap::new();
    for l in &defs {
        for p in &l.props {
            if seen.insert(key(p, l.blur)) {
                let (svg, grow) = blur_prepare(&read_svg(dir, &p.svg)?, p.scale, l.blur)?;
                grows.insert(key(p, l.blur), grow);
                for svg in prop_variants(&svg, p.anim)? {
                    jobs.push((key(p, l.blur), p.scale, svg));
                }
            }
        }
    }
    let sprites = par_map(&jobs, |((name, ..), scale, svg)| {
        sprite(renderer, svg, *scale).with_context(|| format!("drawing prop {name}"))
    })?;
    let mut frames: HashMap<_, Vec<Sprite>> = HashMap::new();
    for ((key, ..), sprite) in jobs.into_iter().zip(sprites) {
        frames.entry(key).or_default().push(sprite);
    }
    Ok(defs
        .into_iter()
        .map(|l| Layer {
            parallax: l.parallax,
            in_front: l.in_front,
            props: l
                .props
                .iter()
                .map(|p| {
                    let key = key(p, l.blur);
                    // A blurred prop's canvas grew by `grow` user units at
                    // the top-left; move `at` back by the same amount so the
                    // ink lands where `scene.ron` puts it.
                    let (gx, gy) = grows[&key];
                    Prop {
                        frames: frames[&key].clone(),
                        at: (p.at.0 - gx * p.scale, p.at.1 - gy * p.scale),
                        scale: p.scale,
                        drift: p.drift,
                    }
                })
                .collect(),
        })
        .collect())
}

/// Depth-of-field blur for one prop's SVG: the content wrapped in a
/// Gaussian filter and the canvas enlarged so the blur is not clipped by
/// the `viewBox`. Returns the SVG to rasterise plus how far the canvas grew
/// at the top-left, in user units — the caller moves `at` back by the same
/// amount so the ink lands where `scene.ron` puts it. `blur <= 0` returns
/// the SVG untouched and no growth.
fn blur_prepare(svg: &str, scale: f32, blur: f32) -> Result<(String, (f32, f32))> {
    if blur <= 0.0 {
        return Ok((svg.to_owned(), (0.0, 0.0)));
    }
    let (vx, vy, vw, vh) = view_box(svg);
    anyhow::ensure!(vw > 0.0 && vh > 0.0, "the prop SVG has no usable viewBox");
    // The filter runs in user units: `blur` stage pixels are `blur / scale`
    // user units. The canvas grows by three sigma plus a margin on every
    // side, so a prop whose ink touches its `viewBox` border shows no hard
    // cut; the sprite is trimmed to the ink, so the growth costs nothing
    // but the filter region.
    let sigma = blur / scale;
    let grow = (3.0 * sigma).ceil() + 2.0;
    let (w, h) = (vw + 2.0 * grow, vh + 2.0 * grow);
    let svg = set_attr(
        svg,
        "viewBox",
        &format!("{} {} {} {}", vx - grow, vy - grow, w, h),
    )?;
    let svg = set_attr(&svg, "width", &w.to_string())?;
    let svg = set_attr(&svg, "height", &h.to_string())?;
    // The filter region is in the original user space (the wrapper group
    // carries no transform of its own): big enough for the whole blurred
    // tail, and inside the enlarged viewBox because `grow >= spread`.
    let spread = 3.0 * sigma + 2.0;
    let defs = format!(
        r#"<filter id="pblur" filterUnits="userSpaceOnUse" x="{}" y="{}" width="{}" height="{}" color-interpolation-filters="sRGB"><feGaussianBlur stdDeviation="{}"/></filter>"#,
        vx - spread,
        vy - spread,
        vw + 2.0 * spread,
        vh + 2.0 * spread,
        sigma
    );
    let svg = wrap(
        &svg,
        &format!("<defs>{defs}</defs>"),
        r#"filter="url(#pblur)""#,
    )?;
    Ok((svg, (grow, grow)))
}

/// The SVG text of each animation frame of a prop.
fn prop_variants(svg: &str, anim: Anim) -> Result<Vec<String>> {
    match anim {
        Anim::Still => Ok(vec![svg.to_owned()]),
        Anim::Boil(n) => Ok((1..=n.max(1))
            .map(|i| svg.replace(r#"seed="1""#, &format!(r#"seed="{i}""#)))
            .collect()),
        Anim::Flicker => FLICKER
            .iter()
            .map(|a| wrap(svg, "", &format!(r#"opacity="{a}""#)))
            .collect(),
    }
}

/// Bake one character's rig: grow the body canvas for the weapon's swing,
/// compose every pose frame — plus the dodge after-images when
/// `is_player` — into jobs and rasterise them in one parallel batch.
/// `key` names the rig in error messages: the weapon id for the player,
/// the character id for enemies. Shared by [`load_rigs`] and
/// [`load_player_rig`]; `noise` is the shared brush-noise tile, baked once
/// per caller.
#[allow(clippy::too_many_arguments)] // bake helpers take every input in one go
fn bake_rig(
    renderer: &SvgRenderer,
    key: &str,
    body: &str,
    weapon_svg: &str,
    set: &HashMap<Pose, Vec<FrameDef>>,
    scale: f32,
    is_player: bool,
    noise: &RgbaImage,
) -> Result<Rig> {
    // Long weapons swing past the body canvas; grow it before posing.
    let body = enlarge_canvas(renderer, body, weapon_svg, set)?;
    let weapon = if weapon_svg.is_empty() {
        String::new()
    } else {
        svg_inner(weapon_svg)?.to_owned()
    };
    let mut jobs: Vec<(Pose, String)> = Vec::new();
    let mut poses = HashMap::<Pose, Vec<usize>>::new();
    let mut ghost_jobs: Vec<(f32, String)> = Vec::new();
    for (pose, frames) in set {
        for (i, frame) in frames.iter().enumerate() {
            let svg = pose_svg(&body, &weapon, frame)
                .with_context(|| format!("posing {key} {pose:?} frame {i}"))?;
            let index = jobs
                .iter()
                .position(|(_, other)| *other == svg)
                .unwrap_or_else(|| {
                    jobs.push((*pose, svg));
                    jobs.len() - 1
                });
            poses.entry(*pose).or_default().push(index);
        }
    }
    // Dodge after-images (spec §1 殘影): fainter copies of the dodge pose,
    // baked for the player only to keep the texture memory down.
    if is_player && let Some(dodge) = set.get(&Pose::Dodge).filter(|f| !f.is_empty()) {
        for step in GHOST_STEPS {
            let svg = pose_svg(&body, &weapon, &dodge[0])?;
            let svg = wrap(&svg, "", &format!(r#"opacity="{step}""#))?;
            ghost_jobs.push((scale, svg));
        }
    }
    if key == "boss_kitsune"
        && let Some(frames) = set.get(&Pose::Telegraph)
    {
        for frame in frames {
            let svg = pose_svg(&body, &weapon, frame)?;
            ghost_jobs.push((scale, wrap(&svg, "", r#"opacity="0.36""#)?));
        }
    }
    let detail = if is_player { DETAIL } else { ENEMY_DETAIL };
    let figures = par_map(&jobs, |(pose, svg)| {
        bake_figure(renderer, svg, detail * scale, noise)
            .with_context(|| format!("drawing character {key} {pose:?}"))
    })?;
    let ghosts = par_map(&ghost_jobs, |(scale, svg)| {
        bake_figure(renderer, svg, detail * *scale, noise)
            .with_context(|| format!("drawing dodge ghost of {key}"))
    })?;
    Ok(Rig {
        scale,
        ghosts,
        figures,
        poses,
    })
}

/// Bake every pose frame of every character. The player entry of
/// `characters.ron` bakes one rig per held weapon of `player_weapons` —
/// keyed by weapon id, like the enemy ids (spec §1 arsenal: the scene draws
/// the active slot's rig).
fn load_rigs(
    renderer: &SvgRenderer,
    dir: &Path,
    player_weapons: &[String],
) -> Result<HashMap<String, Rig>> {
    let rig_defs: HashMap<String, RigDef> = read_ron(&dir.join("characters.ron"))?;
    let pose_sets: HashMap<String, HashMap<Pose, Vec<FrameDef>>> =
        read_ron(&dir.join("poses.ron"))?;
    let mapping: HashMap<String, String> = read_ron(&dir.join("player_weapons.ron"))?;
    let noise = sprite(renderer, &read_svg(dir, "fx/brush_noise")?, 1.0)?;
    let noise = pixels(&noise.img)?;
    let mut rigs = HashMap::new();
    for (id, def) in &rig_defs {
        // The player's rig is keyed by weapon: one per held weapon. Enemy
        // rigs keep their character id.
        let keys: Vec<&str> = if id == "player" {
            player_weapons.iter().map(String::as_str).collect()
        } else {
            vec![id.as_str()]
        };
        for key in keys {
            let weapon_ref = if id == "player" {
                Some(format!("weapons/{key}"))
            } else {
                def.weapon.clone()
            };
            let pose_set = if id == "player" {
                mapping.get(key).ok_or_else(|| {
                    anyhow!("player weapon {key:?}: no entry in player_weapons.ron")
                })?
            } else {
                &def.poses
            };
            let set = pose_sets
                .get(pose_set)
                .ok_or_else(|| anyhow!("character {id}: no pose set {pose_set:?}"))?;
            anyhow::ensure!(
                set.get(&Pose::Idle).is_some_and(|f| !f.is_empty()),
                "pose set {pose_set:?} needs at least one Idle frame"
            );
            let body = read_svg(dir, &def.svg)?;
            let weapon_svg = match &weapon_ref {
                Some(w) => read_svg(dir, w)?,
                None => String::new(),
            };
            let rig = bake_rig(
                renderer,
                key,
                &body,
                &weapon_svg,
                set,
                def.scale,
                id == "player",
                &noise,
            )?;
            rigs.insert(key.to_owned(), rig);
        }
    }
    Ok(rigs)
}

/// Bake the player rig of one weapon on its own — the background thread's
/// job when a snapshot reveals a weapon whose rig is not baked yet (an
/// evolution). Same body, weapon and pose set as the ones [`Art::load`]
/// bakes at start.
pub fn load_player_rig(dir: &Path, weapon: &str) -> Result<Rig> {
    let renderer = SvgRenderer::new(Arc::new(()));
    let rig_defs: HashMap<String, RigDef> = read_ron(&dir.join("characters.ron"))?;
    let pose_sets: HashMap<String, HashMap<Pose, Vec<FrameDef>>> =
        read_ron(&dir.join("poses.ron"))?;
    let mapping: HashMap<String, String> = read_ron(&dir.join("player_weapons.ron"))?;
    let def = rig_defs
        .get("player")
        .context("characters.ron has no player entry")?;
    let pose_set = mapping
        .get(weapon)
        .ok_or_else(|| anyhow!("player weapon {weapon:?}: no entry in player_weapons.ron"))?;
    let set = pose_sets
        .get(pose_set)
        .ok_or_else(|| anyhow!("character player: no pose set {pose_set:?}"))?;
    anyhow::ensure!(
        set.get(&Pose::Idle).is_some_and(|f| !f.is_empty()),
        "pose set {pose_set:?} needs at least one Idle frame"
    );
    let body = read_svg(dir, &def.svg)?;
    let weapon_svg = read_svg(dir, &format!("weapons/{weapon}"))?;
    let noise = sprite(&renderer, &read_svg(dir, "fx/brush_noise")?, 1.0)?;
    let noise = pixels(&noise.img)?;
    bake_rig(
        &renderer,
        weapon,
        &body,
        &weapon_svg,
        set,
        def.scale,
        true,
        &noise,
    )
}

/// Tilt of each baked frame of a pillar toppling to the right.
pub const PILLAR_FALL_DEG: [f32; 6] = [4.0, 13.0, 27.0, 46.0, 68.0, 86.0];

/// Stand-alone sprites only, keyed `"group/file_stem"`.
fn load_icons(renderer: &SvgRenderer, dir: &Path) -> Result<HashMap<String, Facings>> {
    let mut names = Vec::new();
    for group in ["hud", "drops", "fx", "fore", "cards", "props"] {
        let folder = dir.join(group);
        for entry in
            fs::read_dir(&folder).with_context(|| format!("listing {}", folder.display()))?
        {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "svg")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                // Scenery, brush noise and shadow steps have their own load paths.
                if (group == "fore" && stem != "paper_grain" && !stem.starts_with("petal_"))
                    || (group == "fx" && matches!(stem, "brush_noise" | "contact_shadow"))
                {
                    continue;
                }
                names.push(format!("{group}/{stem}"));
            }
        }
    }
    let sprites = par_map(&names, |n| {
        let svg = read_svg(dir, n)?;
        let mut s = sprite(renderer, &svg, DETAIL).with_context(|| format!("drawing {n}"))?;
        if n.starts_with("props/") {
            // Props are drawn around their foot at (0, 0).
            let (x, y) = view_origin(&svg);
            s.off = (s.off.0 + x, s.off.1 + y);
        }
        Ok(s)
    })?;
    let falls = par_map(&PILLAR_FALL_DEG, |deg| {
        // GPUI cannot rotate a blit, so every tilt is its own texture.
        let svg = set_attr(
            &read_svg(dir, "props/pillar")?,
            "viewBox",
            "-60 -350 420 400",
        )?;
        let svg = set_attr(&set_attr(&svg, "width", "420")?, "height", "400")?;
        let (at, x, y) = find_part(&svg, "column")?.context("props/pillar needs a column")?;
        let svg = format!(
            r#"{} transform="rotate({deg} {x} {y})"{}"#,
            &svg[..at],
            &svg[at..]
        );
        let mut s = sprite(renderer, &svg, DETAIL)?;
        s.off = (s.off.0 - 60.0, s.off.1 - 350.0);
        Ok(s)
    })?;
    let falls = (0..)
        .zip(falls)
        .map(|(i, s)| (format!("props/pillar_fall_{i}"), Facings::new(s)));
    Ok(names
        .into_iter()
        .zip(sprites.into_iter().map(Facings::new))
        .chain(falls)
        .collect())
}

/// Contact-shadow textures at each opacity step of [`SHADOW_STEPS`]; the
/// renderer picks the step nearest the shadow's height fade (spec §2.5).
fn load_shadows(renderer: &SvgRenderer, dir: &Path) -> Result<Vec<Sprite>> {
    let svg = read_svg(dir, "fx/contact_shadow")?;
    par_map(&SHADOW_STEPS, |alpha| {
        let svg = wrap(&svg, "", &format!(r#"opacity="{alpha}""#))?;
        sprite(renderer, &svg, DETAIL)
            .with_context(|| format!("drawing contact shadow at opacity {alpha}"))
    })
}

// ----------------------------------------------------------------- posing ---

/// Body of an SVG document, without its outer `<svg>` element.
fn svg_inner(svg: &str) -> Result<&str> {
    let open = svg.find("<svg").context("no <svg> element")?;
    let start = open + svg[open..].find('>').context("unterminated <svg> tag")? + 1;
    let end = svg.rfind("</svg>").context("no </svg>")?;
    Ok(&svg[start..end])
}

/// The document's `viewBox` as `(x, y, w, h)`; `(0, 0, 0, 0)` when it has none.
fn view_box(svg: &str) -> (f32, f32, f32, f32) {
    let mut nums = svg
        .split_once(r#"viewBox=""#)
        .map_or("", |(_, rest)| rest)
        .split([' ', '"'])
        .map_while(|n| n.parse().ok());
    (
        nums.next().unwrap_or(0.0),
        nums.next().unwrap_or(0.0),
        nums.next().unwrap_or(0.0),
        nums.next().unwrap_or(0.0),
    )
}

/// Top-left of the document's `viewBox`; `(0, 0)` when it has none.
fn view_origin(svg: &str) -> (f32, f32) {
    let (x, y, ..) = view_box(svg);
    (x, y)
}

/// Replace one attribute inside the root `<svg>` tag.
fn set_attr(svg: &str, name: &str, value: &str) -> Result<String> {
    let head_end = svg.find('>').context("unterminated <svg> tag")?;
    let (head, rest) = (&svg[..head_end], &svg[head_end..]);
    let open = format!(r#"{name}=""#);
    let Some(start) = head.find(&open) else {
        anyhow::bail!("the <svg> tag has no {} attribute", name);
    };
    let from = start + open.len();
    let Some(end) = head[from..].find('"') else {
        anyhow::bail!("the {} attribute is unterminated", name);
    };
    Ok(format!(
        "{}{value}{}{rest}",
        &head[..from],
        &head[from + end..]
    ))
}

/// The weapon's ink box in weapon coordinates (grip at (0, 0)): rasterise
/// the weapon 1:1 and scan the alpha. Every shipped weapon is drawn inside
/// its own `viewBox` at 1:1 with the grip at (0, 0), so the box is the
/// whole story.
fn weapon_ink_box(renderer: &SvgRenderer, weapon: &str) -> Result<(f32, f32, f32, f32)> {
    let raw =
        renderer.render_single_frame(weapon.as_bytes(), 1.0 / gpui::SMOOTH_SVG_SCALE_FACTOR)?;
    let img = pixels(&raw)?;
    let (w, h) = (img.width(), img.height());
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for (x, y, p) in img.enumerate_pixels() {
        if p.0[3] > 0 {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    anyhow::ensure!(x1 > x0 && y1 > y0, "the weapon drawing is empty");
    // Pixel (0, 0) is the viewBox top-left; the grip sits at `(-ox, -oy)`.
    let (ox, oy) = view_origin(weapon);
    Ok((
        x0 as f32 + ox,
        y0 as f32 + oy,
        x1 as f32 + 1.0 + ox,
        y1 as f32 + 1.0 + oy,
    ))
}

/// A posed joint or a fixed rotation around an SVG pivot.
enum ChainLink {
    Joint(String, Option<(f32, f32)>),
    Rotate(f32, f32, f32),
}

/// The ronin leans forward in a fixed wrapper outside the animated torso.
fn fixed_rotation(value: &str) -> Option<ChainLink> {
    let args = value.trim().strip_prefix("rotate(")?.strip_suffix(')')?;
    let mut nums = args
        .split([' ', ','])
        .filter(|v| !v.is_empty())
        .map(str::parse::<f32>);
    let angle = nums.next()?.ok()?;
    let Some(x) = nums.next() else {
        return Some(ChainLink::Rotate(angle, 0.0, 0.0));
    };
    let rotation = ChainLink::Rotate(angle, x.ok()?, nums.next()?.ok()?);
    nums.next().is_none().then_some(rotation)
}

/// Open groups from root to weapon. Ignore comments when tracking nesting.
fn weapon_chain(body: &str) -> Result<Vec<ChainLink>> {
    let mut stack: Vec<ChainLink> = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find('<') {
        let tag = &rest[at..];
        if tag.starts_with("<!--") {
            let end = tag.find("-->").context("unterminated comment")?;
            rest = &rest[at + end + 3..];
            continue;
        }
        let Some(end) = tag.find('>') else {
            anyhow::bail!("unterminated tag at byte {at}");
        };
        let head = &tag[..end];
        if head.starts_with("</g") {
            stack.pop();
        } else if head.starts_with("<g ") || head == "<g>" {
            let attr = |name: &str| {
                head.split_once(&format!(r#"{name}=""#))
                    .and_then(|(_, rest)| rest.split_once('"').map(|(value, _)| value.to_owned()))
            };
            let pivot = attr("data-pivot").and_then(|v| {
                let mut nums = v.split(' ').filter_map(|n| n.parse().ok());
                Some((nums.next()?, nums.next()?))
            });
            let id = attr("id").unwrap_or_default();
            let is_weapon = id == "weapon";
            let link = attr("transform")
                .as_deref()
                .and_then(fixed_rotation)
                .unwrap_or(ChainLink::Joint(id, pivot));
            stack.push(link);
            if is_weapon {
                return Ok(stack);
            }
        }
        rest = &rest[at + end + 1..];
    }
    anyhow::bail!(r#"the body has no <g id="weapon"> group"#)
}

/// Grow the body canvas so the weapon's whole swing fits. Poses carry the
/// weapon slot along with its posed ancestors (the ronin's arm holds the
/// hand), so the ink box is dragged through the chain from the weapon group
/// outwards for every frame, and the canvas covers the union of all of them
/// plus `CANVAS_MARGIN` for the tint glow and brush wobble. `viewBox` and
/// `width`/`height` are rewritten together (they map 1:1 in every shipped
/// body). Bodies without a weapon slot, or without a weapon, are returned
/// untouched.
fn enlarge_canvas(
    renderer: &SvgRenderer,
    body: &str,
    weapon: &str,
    set: &HashMap<Pose, Vec<FrameDef>>,
) -> Result<String> {
    if weapon.is_empty() {
        return Ok(body.to_owned());
    }
    let Some((_, hx, hy)) = find_part(body, "weapon")? else {
        return Ok(body.to_owned());
    };
    let (vx, vy, vw, vh) = view_box(body);
    anyhow::ensure!(vw > 0.0 && vh > 0.0, "the body SVG has no usable viewBox");
    let (wx0, wy0, wx1, wy1) = weapon_ink_box(renderer, weapon)?;
    let chain = weapon_chain(body)?;
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    for frame in set.values().flatten() {
        // The weapon content sits at the slot's pivot; each posed ancestor
        // then rotates around its own pivot and translates, innermost first
        // exactly as `pose_svg` nests the transforms.
        let mut corners = [
            (hx + wx0, hy + wy0),
            (hx + wx1, hy + wy0),
            (hx + wx0, hy + wy1),
            (hx + wx1, hy + wy1),
        ];
        for link in chain.iter().rev() {
            let (deg, dx, dy, px, py) = match link {
                ChainLink::Rotate(deg, px, py) => (*deg, 0.0, 0.0, *px, *py),
                ChainLink::Joint(id, pivot) => {
                    let Some(&(deg, dx, dy)) = frame.parts.get(id) else {
                        continue;
                    };
                    let Some((px, py)) = *pivot else {
                        anyhow::bail!(r#"group {id:?} needs data-pivot="x y""#);
                    };
                    (deg, dx, dy, px, py)
                }
            };
            if deg != 0.0 {
                let (sin, cos) = deg.to_radians().sin_cos();
                for (x, y) in &mut corners {
                    let (ox, oy) = (*x - px, *y - py);
                    *x = px + ox * cos - oy * sin;
                    *y = py + ox * sin + oy * cos;
                }
            }
            for (x, y) in &mut corners {
                *x += dx;
                *y += dy;
            }
        }
        for (x, y) in corners {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    let (min_x, min_y) = (
        (min_x - CANVAS_MARGIN).min(vx),
        (min_y - CANVAS_MARGIN).min(vy),
    );
    let (w, h) = (
        (max_x + CANVAS_MARGIN).max(vx + vw) - min_x,
        (max_y + CANVAS_MARGIN).max(vy + vh) - min_y,
    );
    let svg = set_attr(body, "viewBox", &format!("{min_x} {min_y} {w} {h}"))?;
    let svg = set_attr(&svg, "width", &w.to_string())?;
    let svg = set_attr(&svg, "height", &h.to_string())?;
    Ok(svg)
}

/// Wrap a document's content in `<g {attrs}>`, after optional `defs`.
fn wrap(svg: &str, defs: &str, attrs: &str) -> Result<String> {
    let inner = svg_inner(svg)?;
    let start = inner.as_ptr() as usize - svg.as_ptr() as usize;
    Ok(format!(
        "{}{defs}<g {attrs}>{inner}</g></svg>",
        &svg[..start]
    ))
}

/// Byte offset just past `<g id="{id}"`, plus that group's `data-pivot`.
fn find_part(svg: &str, id: &str) -> Result<Option<(usize, f32, f32)>> {
    let tag = format!(r#"<g id="{id}""#);
    let Some(at) = svg.find(&tag).map(|i| i + tag.len()) else {
        return Ok(None);
    };
    let head = &svg[at..at + svg[at..].find('>').context("unterminated tag")?];
    let pivot = head
        .split_once(r#"data-pivot=""#)
        .and_then(|(_, rest)| rest.split_once('"'))
        .and_then(|(v, _)| v.split_once(' '))
        .and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)));
    let (x, y) = pivot.ok_or_else(|| anyhow!(r#"group {id:?} needs data-pivot="x y""#))?;
    Ok(Some((at, x, y)))
}

/// Compose one still: weapon in hand, limbs rotated, tint applied. A pose may
/// name limbs a body lacks (a wheel has no knees); those are skipped.
fn pose_svg(body: &str, weapon: &str, frame: &FrameDef) -> Result<String> {
    let mut svg = body.to_owned();
    if let Some((at, x, y)) = find_part(&svg, "weapon")? {
        let slot = at + svg[at..].find('>').context("unterminated tag")? + 1;
        svg.insert_str(
            slot,
            &format!(r#"<g transform="translate({x} {y})">{weapon}</g>"#),
        );
    }
    for (id, (deg, dx, dy)) in &frame.parts {
        if let Some((at, x, y)) = find_part(&svg, id)? {
            svg.insert_str(
                at,
                &format!(r#" transform="translate({dx} {dy}) rotate({deg} {x} {y})""#),
            );
        }
    }
    let matrix = |values: &str| {
        format!(
            r#"<filter id="tint" x="-10%" y="-10%" width="120%" height="120%" color-interpolation-filters="sRGB"><feColorMatrix values="{values}"/></filter>"#
        )
    };
    let defs = match frame.tint {
        Tint::None => return Ok(svg),
        Tint::Flash => matrix("0 0 0 0 .97 0 0 0 0 .96 0 0 0 0 .91 0 0 0 1 0"),
        Tint::Ghost => matrix(".4 .2 .2 0 .1 .2 .5 .3 0 .25 .2 .3 .6 0 .4 0 0 0 .55 0"),
        Tint::Ash => matrix(".25 .25 .15 0 .02 .2 .28 .16 0 .02 .2 .25 .25 0 .05 0 0 0 .7 0"),
        Tint::Danger => concat!(
            r##"<filter id="tint" x="-15%" y="-15%" width="130%" height="130%" color-interpolation-filters="sRGB">"##,
            r##"<feMorphology in="SourceAlpha" operator="dilate" radius="3"/><feGaussianBlur stdDeviation="3.5" result="b"/>"##,
            r##"<feFlood flood-color="#ff3a2a"/><feComposite in2="b" operator="in" result="g"/>"##,
            r##"<feMerge><feMergeNode in="g"/><feMergeNode in="g"/><feMergeNode in="SourceGraphic"/></feMerge></filter>"##
        )
        .to_owned(),
    };
    wrap(
        &svg,
        &format!("<defs>{defs}</defs>"),
        r#"filter="url(#tint)""#,
    )
}

// ------------------------------------------------------------------ pixels ---

/// Rasterise at `scale` texture pixels per SVG unit and trim empty margins.
fn sprite(renderer: &SvgRenderer, svg: &str, scale: f32) -> Result<Sprite> {
    let raw =
        renderer.render_single_frame(svg.as_bytes(), scale / gpui::SMOOTH_SVG_SCALE_FACTOR)?;
    let img = pixel_view(&raw)?;
    let (mut x0, mut y0, mut x1, mut y1) = (img.width(), img.height(), 0, 0);
    for (x, y, p) in img.enumerate_pixels() {
        if p.0[3] > 0 {
            // Keep a margin for the brush wobble to move ink into.
            x0 = x0.min(x.saturating_sub(3));
            y0 = y0.min(y.saturating_sub(3));
            x1 = x1.max((x + 4).min(img.width()));
            y1 = y1.max((y + 4).min(img.height()));
        }
    }
    anyhow::ensure!(x1 > x0, "the drawing is empty");
    let cut = RgbaImage::from_fn(x1 - x0, y1 - y0, |x, y| *img.get_pixel(x0 + x, y0 + y));
    Ok(Sprite {
        off: (x0 as f32 / scale, y0 as f32 / scale),
        size: (cut.width() as f32 / scale, cut.height() as f32 / scale),
        img: texture(cut),
    })
}

/// Bake one pose frame and its wet-deck reflection.
fn bake_figure(renderer: &SvgRenderer, svg: &str, scale: f32, noise: &RgbaImage) -> Result<Figure> {
    let (_, foot_x, foot_y) =
        find_part(svg, "root")?.context(r#"a character needs <g id="root" data-pivot="feet">"#)?;
    let mut right = sprite(renderer, svg, scale)?;
    let (left_edge, top_edge) = view_origin(svg);
    right.off.0 += left_edge - foot_x;
    right.off.1 += top_edge - foot_y;
    let img = brush(&pixel_view(&right.img)?, noise);
    // Half-resolution is enough for a smear on wet wood.
    let (w, h) = (
        (img.width() / 2).max(1),
        ((img.height() as f32 * REFLECT_SQUASH * 0.5) as u32).max(1),
    );
    let mut mirror = image::imageops::resize(
        &image::imageops::flip_vertical(&img),
        w,
        h,
        image::imageops::FilterType::Triangle,
    );
    for (_, y, p) in mirror.enumerate_pixels_mut() {
        let fade = 1.0 - 0.8 * y as f32 / h as f32;
        p.0[3] = (f32::from(p.0[3]) * REFLECT_ALPHA * fade) as u8;
    }
    let below = -(right.off.1 + right.size.1) * REFLECT_SQUASH;
    let size = (right.size.0, right.size.1 * REFLECT_SQUASH);
    right.img = texture(img);
    let reflection = Sprite {
        img: texture(mirror),
        off: (right.off.0, below),
        size,
    };
    Ok(Figure {
        body: Facings::new(right),
        reflection: Facings::new(reflection),
    })
}

/// Hand-painted finish: nudge each pixel along the noise and mottle the paint.
/// Same look as the SVG `paint` filter on scene props, but one shared noise
/// tile instead of a fresh `feTurbulence` for each of ~220 pose frames.
fn brush(src: &image::ImageBuffer<image::Rgba<u8>, &[u8]>, noise: &RgbaImage) -> RgbaImage {
    // Mirrored tiling, so the noise has no seams.
    let fold = |v: u32, n: u32| {
        if (v / n) % 2 == 0 {
            v % n
        } else {
            n - 1 - v % n
        }
    };
    let (w, h) = src.dimensions();
    let alpha_at = |x: i64, y: i64| -> [f32; 4] {
        if x < 0 || y < 0 || x >= i64::from(w) || y >= i64::from(h) {
            return [0.0; 4];
        }
        let p = src.get_pixel(x as u32, y as u32).0.map(f32::from);
        [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]]
    };
    RgbaImage::from_fn(w, h, |x, y| {
        let n = noise
            .get_pixel(fold(x, noise.width()), fold(y, noise.height()))
            .0
            .map(|c| f32::from(c) / 255.0 - 0.5);
        let sx = x as f32 + n[0] * 2.0 * BRUSH_WOBBLE;
        let sy = y as f32 + n[1] * 2.0 * BRUSH_WOBBLE;
        let (fx, fy) = (sx - sx.floor(), sy - sy.floor());
        let (ix, iy) = (sx.floor() as i64, sy.floor() as i64);
        // Bilinear on premultiplied colour, so outlines gain no dark fringe.
        let mut sum = [0.0f32; 4];
        for (dx, dy, weight) in [
            (0, 0, (1.0 - fx) * (1.0 - fy)),
            (1, 0, fx * (1.0 - fy)),
            (0, 1, (1.0 - fx) * fy),
            (1, 1, fx * fy),
        ] {
            for (s, p) in sum.iter_mut().zip(alpha_at(ix + dx, iy + dy)) {
                *s += p * weight;
            }
        }
        if sum[3] < 0.5 {
            return image::Rgba([0; 4]);
        }
        let shade = (1.0 + n[2] * BRUSH_GRAIN) / sum[3];
        image::Rgba([
            (sum[0] * shade) as u8,
            (sum[1] * shade) as u8,
            (sum[2] * shade) as u8,
            sum[3] as u8,
        ])
    })
}

/// Borrow GPUI's BGRA frame without allocating a second pixel buffer.
fn pixel_view(img: &RenderImage) -> Result<image::ImageBuffer<image::Rgba<u8>, &[u8]>> {
    let size = img.size(0);
    img.as_bytes(0)
        .and_then(|b| {
            image::ImageBuffer::from_raw(
                i32::from(size.width) as u32,
                i32::from(size.height) as u32,
                b,
            )
        })
        .context("texture has no pixels")
}

fn pixels(img: &RenderImage) -> Result<RgbaImage> {
    let view = pixel_view(img)?;
    RgbaImage::from_raw(view.width(), view.height(), view.as_raw().to_vec())
        .context("texture has no pixels")
}

fn texture(img: RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new(vec![Frame::new(img)]))
}

fn swap_red_blue(img: &mut RgbaImage) {
    for p in img.pixels_mut() {
        p.0.swap(0, 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset_dir(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets")
            .join(name)
    }

    #[test]
    fn only_drawn_facings_are_evicted() {
        let img = RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
        let pair = Facings::new(Sprite {
            img: texture(img.clone()),
            off: (-1.0, 2.0),
            size: (3.0, 2.0),
        });
        assert_eq!(pair.iter().count(), 1);
        assert!(pair.left.get().is_none());
        let left = pair.get(true);
        assert_eq!(left.off, (-2.0, 2.0));
        assert_eq!(
            pixels(&left.img).unwrap(),
            image::imageops::flip_horizontal(&img)
        );
        assert!(Arc::ptr_eq(&left.img, &pair.get(true).img));
        assert_eq!(pair.iter().count(), 2);
    }

    #[test]
    fn posing_rotates_the_named_limb_and_fills_the_hand() {
        let body =
            r#"<svg><g id="arm" data-pivot="3 4"><g id="weapon" data-pivot="5 6"></g></g></svg>"#;
        let frame = FrameDef {
            tint: Tint::None,
            parts: HashMap::from([
                ("arm".to_owned(), (90.0, 1.0, 2.0)),
                ("tail".to_owned(), (10.0, 0.0, 0.0)),
            ]),
        };
        assert_eq!(
            pose_svg(body, "<path/>", &frame).unwrap(),
            concat!(
                r#"<svg><g id="arm" transform="translate(1 2) rotate(90 3 4)" data-pivot="3 4">"#,
                r#"<g id="weapon" data-pivot="5 6"><g transform="translate(5 6)"><path/></g></g></g></svg>"#
            )
        );
    }

    #[test]
    fn shipped_art_loads_and_covers_every_enemy() {
        // The starting arsenal: `--weapon`'s default plus the sim's second
        // slot (`Sim::new` + `equip`).
        let start = ["katana_iron".to_owned(), "odachi_heavy".to_owned()];
        let art = Art::load(&asset_dir("art"), 0, &start).unwrap();
        for (id, rig) in art.rigs.borrow().iter() {
            for (pose, count) in [(Pose::Idle, 8), (Pose::Walk, 8), (Pose::Attack, 6)] {
                assert_eq!(rig.frame_count(pose), count, "{id} {pose:?}");
            }
            if rig.frame_count(Pose::Dodge) != 0 {
                assert_eq!(rig.frame_count(Pose::Dodge), 3, "{id} dodge");
            }
        }
        let fox = art.rig("boss_kitsune").unwrap();
        assert_eq!(fox.ghosts.len(), 2);
        for (i, ghost) in fox.ghosts.iter().enumerate() {
            let peak = |sprite: &Sprite| {
                pixel_view(&sprite.img)
                    .unwrap()
                    .pixels()
                    .map(|p| p[3])
                    .max()
                    .unwrap()
            };
            assert!(
                peak(ghost.body.get(false)) < peak(fox.frame(Pose::Telegraph, i).body.get(false))
            );
        }
        for name in [
            "fx/shot_dragon",
            "fx/shot_knife",
            "fx/shot_feather",
            "fx/talisman",
        ] {
            let sprite = art.icon(name).unwrap();
            assert_eq!(sprite.size, art.facing_icon(name, true).unwrap().size);
        }
        let content = jh_core::loader::load_content(&asset_dir("data")).unwrap();
        for weapon in &start {
            assert!(art.rig(weapon).is_some(), "no artwork for weapon {weapon}");
        }
        for enemy in &content.enemies {
            assert!(art.rig(&enemy.id).is_some(), "no artwork for {}", enemy.id);
        }
    }

    /// Every upgrade id in `assets/data` has a `cards/<id>.svg` that
    /// rasterises — the shrine draws one per offered card.
    #[test]
    fn every_upgrade_has_a_card() {
        let dir = asset_dir("art");
        let renderer = SvgRenderer::new(Arc::new(()));
        let content = jh_core::loader::load_content(&asset_dir("data")).unwrap();
        assert!(!content.upgrades.is_empty(), "no upgrades shipped");
        for upgrade in &content.upgrades {
            let name = format!("cards/{}", upgrade.id);
            let svg = read_svg(&dir, &name).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            sprite(&renderer, &svg, DETAIL)
                .unwrap_or_else(|e| panic!("{name} does not rasterise: {e:#}"));
        }
    }

    /// Every weapon `--weapon` can pick (all of `weapons.ron`): the SVG must
    /// exist, `player_weapons.ron` must map it to a pose set, and every
    /// composed pose must render without the canvas cropping it — ink on the
    /// border of the raw 1:1 render means the weapon swung out of the
    /// enlarged canvas.
    #[test]
    fn every_player_weapon_builds_an_uncropped_pose() {
        let dir = asset_dir("art");
        let renderer = SvgRenderer::new(Arc::new(()));
        let content = jh_core::loader::load_content(&asset_dir("data")).unwrap();
        let mapping: HashMap<String, String> = read_ron(&dir.join("player_weapons.ron")).unwrap();
        let pose_sets: HashMap<String, HashMap<Pose, Vec<FrameDef>>> =
            read_ron(&dir.join("poses.ron")).unwrap();
        let body = read_svg(&dir, "chars/ronin").unwrap();
        let mut poses = 0;
        for weapon in &content.weapons {
            let weapon_svg = read_svg(&dir, &format!("weapons/{}", weapon.id))
                .unwrap_or_else(|e| panic!("weapon {}: {e:#}", weapon.id));
            let set_name = mapping.get(&weapon.id).unwrap_or_else(|| {
                panic!("weapon {} is missing from player_weapons.ron", weapon.id)
            });
            let set = pose_sets.get(set_name).unwrap_or_else(|| {
                panic!("pose set {set_name:?} (weapon {}) is missing", weapon.id)
            });
            let body = enlarge_canvas(&renderer, &body, &weapon_svg, set).unwrap();
            let blade = svg_inner(&weapon_svg).unwrap();
            for (pose, frames) in set {
                for (i, frame) in frames.iter().enumerate() {
                    let svg = pose_svg(&body, blade, frame)
                        .unwrap_or_else(|e| panic!("{} {pose:?} frame {i}: {e:#}", weapon.id));
                    let raw = renderer
                        .render_single_frame(svg.as_bytes(), 1.0 / gpui::SMOOTH_SVG_SCALE_FACTOR)
                        .unwrap();
                    let img = pixels(&raw).unwrap();
                    let (w, h) = (img.width(), img.height());
                    for x in 0..w {
                        assert_eq!(
                            (img.get_pixel(x, 0).0[3], img.get_pixel(x, h - 1).0[3]),
                            (0, 0),
                            "{} {:?} frame {i} is cropped top or bottom",
                            weapon.id,
                            pose
                        );
                    }
                    for y in 0..h {
                        assert_eq!(
                            (img.get_pixel(0, y).0[3], img.get_pixel(w - 1, y).0[3]),
                            (0, 0),
                            "{} {:?} frame {i} is cropped left or right",
                            weapon.id,
                            pose
                        );
                    }
                    poses += 1;
                }
            }
        }
        assert!(poses > 0, "no weapon poses were checked");
    }

    /// Every scene file parses and names SVGs that exist.
    #[test]
    fn scene_files_name_existing_svgs() {
        let dir = asset_dir("art");
        for act in 0..3 {
            let path = dir.join(scene_file(act));
            let defs: Vec<LayerDef> =
                read_ron(&path).unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
            for (li, layer) in defs.iter().enumerate() {
                for (pi, prop) in layer.props.iter().enumerate() {
                    read_svg(&dir, &prop.svg).unwrap_or_else(|e| {
                        panic!(
                            "{} layer {li} prop {pi} ({}): {e:#}",
                            path.display(),
                            prop.svg
                        )
                    });
                }
            }
        }
    }

    /// Each act has a foreground. Zero blur keeps it sharp like the concept art.
    #[test]
    fn scene_files_have_foreground_with_nonnegative_blur() {
        let dir = asset_dir("art");
        for act in 0..3 {
            let path = dir.join(scene_file(act));
            let defs: Vec<LayerDef> =
                read_ron(&path).unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
            assert!(
                defs.iter().any(|l| l.in_front),
                "{}: no front layer",
                path.display()
            );
            for front in defs.iter().filter(|l| l.in_front) {
                assert!(
                    front.blur >= 0.0,
                    "{}: invalid foreground blur {}",
                    path.display(),
                    front.blur
                );
            }
        }
    }

    /// The blur spreads ink past the old `viewBox` border instead of
    /// clipping it: a rect flush with the border, blurred, must leave ink
    /// in the margin the enlarged canvas added.
    #[test]
    fn blur_spreads_ink_past_the_old_viewbox_border() {
        let svg = r#"<svg width="40" height="40" viewBox="0 0 40 40"><rect x="0" y="0" width="6" height="6" fill="black"/></svg>"#;
        let (blurred, grow) = blur_prepare(svg, 1.0, 4.0).unwrap();
        assert_eq!(grow, (14.0, 14.0));
        let renderer = SvgRenderer::new(Arc::new(()));
        let raw = renderer
            .render_single_frame(blurred.as_bytes(), 1.0 / gpui::SMOOTH_SVG_SCALE_FACTOR)
            .unwrap();
        let img = pixels(&raw).unwrap();
        // Unit 0 (the old border) sits 14/68 into the enlarged canvas.
        let border = (14.0 / 68.0 * img.width() as f32).round() as u32;
        assert!(
            (0..border).any(|x| (0..img.height()).any(|y| img.get_pixel(x, y).0[3] > 0)),
            "the blur did not spread past the old viewBox border"
        );
    }

    /// `id="..."` values and `url(#...)` targets of one SVG, in file order.
    fn ids_and_urls(svg: &str) -> (Vec<&str>, Vec<&str>) {
        let mut ids = Vec::new();
        let mut urls = Vec::new();
        for (at, _) in svg.match_indices("id=\"") {
            if let Some(end) = svg[at + 4..].find('"') {
                ids.push(&svg[at + 4..at + 4 + end]);
            }
        }
        for (at, _) in svg.match_indices("url(#") {
            if let Some(end) = svg[at + 5..].find(')') {
                urls.push(svg[at + 5..at + 5 + end].trim());
            }
        }
        (ids, urls)
    }

    /// Every SVG under `assets/art` keeps its ids unique and every
    /// `url(#name)` pointing at an id of the same file: `sky/moon.svg` once
    /// gave a gradient and a circle the id `halo`, and the moon's halo
    /// silently vanished.
    #[test]
    fn svg_ids_are_unique_and_urls_resolve() {
        let dir = asset_dir("art");
        let mut stack = vec![dir];
        let mut checked = 0;
        while let Some(d) = stack.pop() {
            let entries = fs::read_dir(&d).unwrap_or_else(|e| panic!("{}: {e:#}", d.display()));
            for entry in entries {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "svg") {
                    let svg = fs::read_to_string(&path)
                        .unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
                    let (ids, urls) = ids_and_urls(&svg);
                    let mut seen = HashSet::new();
                    for id in ids {
                        assert!(seen.insert(id), "{}: duplicate id \"{id}\"", path.display());
                    }
                    for url in urls {
                        assert!(
                            seen.contains(url),
                            "{}: url(#{url}) has no matching id",
                            path.display()
                        );
                    }
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "no SVG files under assets/art");
    }
}
