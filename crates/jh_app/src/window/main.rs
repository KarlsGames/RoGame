//! # jinjo-hyakki-window — GPUI windowed renderer (spec §10.3)
//!
//! Thin frontend over the deterministic sim: a dedicated thread runs
//! [`jh_sim::Sim`] at a fixed 60 Hz step; the UI polls a bounded
//! `RenderSnapshot` channel (~125 Hz), forwards keyboard and gamepad state as
//! [`PlayerInput`], and repaints whenever a new snapshot lands. The scene
//! is drawn on a full-window `canvas()` from the layered SVG artwork in
//! `assets/art` ([`art`] loads it, [`scene`] and [`hud`] paint it); HUD text is
//! an element overlay.
//!
//! ```text
//! cargo run -p jh_app --bin jinjo-hyakki-window -- --seed 20261222
//! ```
//!
//! Controls (spec §3): WASD/arrows move, J light attack, K heavy attack,
//! Space/Shift dodge, L parry, F interact, Q/E swap weapon. F5 reloads the
//! current act's artwork from disk.

mod art;
mod hud;
mod progress;
mod scene;
mod shrine;

use std::cell::RefCell;
use std::collections::HashSet;
use std::mem;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, ensure};
use clap::Parser;
use crossbeam_channel::{Receiver, Sender, bounded};
use glam::Vec2;
use gpui::{
    App, AppContext, Bounds, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    KeyUpEvent, ParentElement, Point, QuitMode, Render, Styled, Task, TaskExt, TitlebarOptions,
    Window, WindowBounds, WindowOptions, canvas, div, px, rgb, size,
};
use gpui_platform::application;
use jh_audio::Cue;
use jh_core::constants::FIXED_DT_SEC;
use jh_core::loader::load_content;
use jh_core::model::GameContent;
use jh_core::palette::sengoku::DUSK_INK;
use jh_core::rng::RunSeed;
use jh_sim::{EventKind, PlayerInput, RenderSnapshot, Sim};

use art::{Art, Layer, Rig, Sprite, load_player_rig, scene_file};
use scene::{History, Stage};

// ------------------------------------------------------------ input bits ---

const HELD_UP: u16 = 1 << 0;
const HELD_DOWN: u16 = 1 << 1;
const HELD_LEFT: u16 = 1 << 2;
const HELD_RIGHT: u16 = 1 << 3;
const ACT_LIGHT: u16 = 1 << 4;
const ACT_HEAVY: u16 = 1 << 5;
const ACT_DODGE: u16 = 1 << 6;
const ACT_PARRY: u16 = 1 << 7;
const ACT_INTERACT: u16 = 1 << 8;
const ACT_SWAP: u16 = 1 << 9;

/// Loaded artwork plus what the view needs to look it up and reload it.
struct Artwork {
    art: Art,
    dir: PathBuf,
    enemy_ids: Vec<String>,
    /// The run's content, for the HUD's name lookups (weapons, upgrades).
    content: GameContent,
    /// The weapons the run starts holding (`--weapon` + the sim's second
    /// slot), for an F5 before the first snapshot lands.
    start_weapons: Vec<String>,
}

/// `(act, rasterised layers)` — the background scenery thread's reply.
type SceneryMsg = (usize, Result<Vec<Layer>>);

/// `(weapon id, rasterised rig)` — the rig-baking thread's reply.
type RigMsg = (String, Result<Rig>);

/// View state: the freshest snapshot plus the raw keyboard bitmasks the poll
/// task drains into [`PlayerInput`]s. Key listeners and the poll task run on
/// the same (UI) thread, so plain fields suffice — no locking.
struct GameView {
    /// Freshest snapshot from the sim; `None` until the first tick lands.
    latest: Option<RenderSnapshot>,
    /// Artwork, and where to re-read it from on F5.
    art: Rc<Art>,
    art_dir: PathBuf,
    /// The run's content, for the HUD's and shrine's name lookups.
    content: Rc<GameContent>,
    /// The weapons the run starts holding, for an F5 before the first
    /// snapshot lands.
    start_weapons: Vec<String>,
    /// Act whose scenery is currently painted (0-based, like the sim's).
    displayed_act: usize,
    /// Last act a scenery load was started for; de-dups while the background
    /// thread rasterises and stops retries while a file is missing.
    requested_act: Option<usize>,
    /// Replies from the scenery thread; the poll task drains them.
    scenery_tx: Sender<SceneryMsg>,
    /// The player rig the scene draws: the active slot's weapon once its rig
    /// is baked, else the last-drawn one — an evolution's rig bakes in the
    /// background while the old blade keeps swinging (spec §6).
    drawn_rig: Option<String>,
    /// Weapon id whose rig is baking on a background thread; de-dups the
    /// request and stops retries after a failure, like `requested_act`.
    requested_rig: Option<String>,
    /// Replies from the rig-baking threads; the poll task drains them.
    rig_tx: Sender<RigMsg>,
    /// Enemy ids by `CombatantSnapshot::def_index`, to look up artwork.
    enemy_ids: Rc<[String]>,
    /// Animation clocks; shared with the canvas paint closure.
    history: Rc<RefCell<History>>,
    /// Held movement keys (`HELD_*` bits).
    held: u16,
    /// Action presses waiting for the next poll (`ACT_*` bits).
    pending: u16,
    #[cfg(windows)]
    pads: [Pad; 4],
    /// The last input came from a gamepad, so key hints name its buttons.
    pad_hints: bool,
    /// Keyboard focus anchor so key events dispatch to this view.
    focus: FocusHandle,
    /// Handle to the snapshot/input poll task; keeps it alive for the view's
    /// lifetime. Never read — dropping the view ends the run.
    #[allow(dead_code)]
    poll: Task<()>,
}

impl GameView {
    fn new(
        window: &mut Window,
        snap_rx: Receiver<RenderSnapshot>,
        input_tx: Sender<PlayerInput>,
        artwork: Artwork,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        // Fresh scenery layers and player rigs travel back from the
        // background threads through the poll task's channel.
        let (scenery_tx, scenery_rx) = bounded::<SceneryMsg>(4);
        let (rig_tx, rig_rx) = bounded::<RigMsg>(4);

        // Poll at ~125 Hz: push the freshest keyboard state to the sim thread
        // and adopt the newest snapshot. The sim runs on its own thread at a
        // fixed 60 Hz, so UI stalls (paint, resize, …) never drop sim frames.
        let mut audio = jh_audio::Audio::load(&default_asset_dir("audio"));
        let mut telegraphs = std::collections::HashSet::new();
        let mut audio_frame = None;
        let mut finisher_active = false;
        let poll = cx.spawn(async move |this, cx| {
            let interval = Duration::from_millis(8);
            loop {
                cx.background_executor().timer(interval).await;
                let mut newest: Option<RenderSnapshot> = None;
                while let Ok(snap) = snap_rx.try_recv() {
                    if let Some(audio) = &mut audio {
                        if audio_frame.is_some_and(|prev| prev > snap.frame) {
                            telegraphs.clear();
                            audio.reset_cues();
                            finisher_active = false;
                        }
                        audio_frame = Some(snap.frame);
                        audio.set_slow_music(snap.hud.precision_frames > 0);
                        if telegraph_started(
                            &mut telegraphs,
                            snap.combatants
                                .iter()
                                .filter(|c| !c.is_player && c.telegraphing)
                                .map(|c| c.id),
                        ) {
                            audio.play_cue(Cue::Telegraph, snap.frame);
                        }
                        let finisher = snap
                            .combatants
                            .iter()
                            .any(|c| c.is_player && c.swing.is_some_and(|swing| swing.finisher));
                        if snap.events.iter().any(|event| {
                            matches!(event.kind, EventKind::LightHit | EventKind::HeavyHit)
                        }) {
                            audio.hit();
                        }
                        for event in &snap.events {
                            let cue = match event.kind {
                                EventKind::Dodge => Cue::Dodge,
                                EventKind::FaultTime
                                | EventKind::RiftOpen
                                | EventKind::RiftStart => Cue::FaultTime,
                                EventKind::RiftWon => Cue::Finisher,
                                EventKind::RiftLost => Cue::Hurt,
                                EventKind::Parry => Cue::Parry,
                                EventKind::PlayerHurt => Cue::Hurt,
                                EventKind::PropBreak => Cue::PropBreak,
                                EventKind::Collapse | EventKind::RubbleStrike => Cue::Collapse,
                                EventKind::Explosion => Cue::Explosion,
                                EventKind::Finisher if finisher && !finisher_active => {
                                    Cue::Finisher
                                }
                                EventKind::Pickup => {
                                    audio.pickup(snap.frame);
                                    continue;
                                }
                                _ => continue,
                            };
                            audio.play_cue(cue, snap.frame);
                        }
                        finisher_active = finisher;
                    }
                    newest = Some(snap);
                }
                let mut scenery: Vec<SceneryMsg> = Vec::new();
                while let Ok(msg) = scenery_rx.try_recv() {
                    scenery.push(msg);
                }
                let mut rigs: Vec<RigMsg> = Vec::new();
                while let Ok(msg) = rig_rx.try_recv() {
                    rigs.push(msg);
                }
                let alive = this
                    .update(cx, |view, cx| {
                        let _ = input_tx.try_send(view.take_input(cx));
                        for msg in scenery {
                            view.adopt_scenery(msg, cx);
                        }
                        for msg in rigs {
                            view.adopt_rig(msg, cx);
                        }
                        if let Some(snap) = newest {
                            let act = shown_act(&snap);
                            if view
                                .latest
                                .as_ref()
                                .is_some_and(|prev| prev.frame > snap.frame)
                            {
                                *view.history.borrow_mut() = History::default();
                            }
                            view.history.borrow_mut().observe(&snap);
                            // Point the scene at the active slot's rig, baking
                            // it when the snapshot reveals a weapon with none.
                            view.track_rigs(&snap, cx);
                            view.latest = Some(snap);
                            // Act switched: rasterise the new scenery off the
                            // UI thread and keep painting the old until it lands.
                            if act != view.displayed_act && view.requested_act != Some(act) {
                                view.requested_act = Some(act);
                                view.spawn_scenery_load(act);
                            }
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });

        Self {
            latest: None,
            art: Rc::new(artwork.art),
            art_dir: artwork.dir,
            content: Rc::new(artwork.content),
            start_weapons: artwork.start_weapons,
            displayed_act: 0,
            requested_act: None,
            scenery_tx,
            drawn_rig: None,
            requested_rig: None,
            rig_tx,
            enemy_ids: artwork.enemy_ids.into(),
            history: Rc::default(),
            held: 0,
            pending: 0,
            #[cfg(windows)]
            pads: Default::default(),
            pad_hints: false,
            focus,
            poll,
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.is_held {
            return; // OS auto-repeat: actions are edge-triggered, skip.
        }
        self.show_pad_hints(false, cx);
        let key = event.keystroke.key.to_ascii_lowercase();
        match key.as_str() {
            "w" | "up" => self.held |= HELD_UP,
            "s" | "down" => self.held |= HELD_DOWN,
            "a" | "left" => self.held |= HELD_LEFT,
            "d" | "right" => self.held |= HELD_RIGHT,
            "j" => self.pending |= ACT_LIGHT,
            "k" => self.pending |= ACT_HEAVY,
            "space" | "shift" => self.pending |= ACT_DODGE,
            "l" => self.pending |= ACT_PARRY,
            "f" => self.pending |= ACT_INTERACT,
            "q" | "e" => self.pending |= ACT_SWAP,
            "f5" => {
                // Reload the current act's scenery and the rigs of the
                // weapons the run holds right now — not the `--weapon` one.
                // A later act whose scenery file is missing falls back to
                // act 1's instead of failing the reload.
                let act = self.latest.as_ref().map_or(0, shown_act);
                let act = if !self.art_dir.join(scene_file(act)).exists() {
                    0
                } else {
                    act
                };
                match Art::load(&self.art_dir, act, &self.held_weapon_ids()) {
                    Ok(art) => {
                        // Drop the replaced artwork's textures from the
                        // atlas so repeated reloads do not grow memory.
                        evict_textures(self.art.sprites(), cx);
                        self.art = Rc::new(art);
                        self.displayed_act = act;
                        self.requested_act = Some(act);
                        // The reload baked every held rig; point the scene at
                        // the active slot's and forget any rig still
                        // requested — a thread's late reply is dropped by
                        // `adopt_rig` (the id is already baked).
                        self.requested_rig = None;
                        if let Some(id) = self.active_weapon_id()
                            && self.art.rig(&id).is_some()
                        {
                            self.drawn_rig = Some(id);
                        }
                    }
                    Err(e) => eprintln!("[art] reload failed, keeping the old artwork: {e:#}"),
                }
            }
            _ => {}
        }
    }

    fn key_up(&mut self, event: &KeyUpEvent) {
        let key = event.keystroke.key.to_ascii_lowercase();
        match key.as_str() {
            "w" | "up" => self.held &= !HELD_UP,
            "s" | "down" => self.held &= !HELD_DOWN,
            "a" | "left" => self.held &= !HELD_LEFT,
            "d" | "right" => self.held &= !HELD_RIGHT,
            _ => {}
        }
    }

    /// Name gamepad buttons or keys in the hints. The overview sends no
    /// snapshots to repaint on, so a change repaints by itself.
    fn show_pad_hints(&mut self, pad: bool, cx: &mut Context<Self>) {
        if mem::replace(&mut self.pad_hints, pad) != pad {
            cx.notify();
        }
    }

    /// Consume pending action presses and build this poll's [`PlayerInput`].
    fn take_input(&mut self, cx: &mut Context<Self>) -> PlayerInput {
        let mut dir = Vec2::ZERO;
        if self.held & HELD_UP != 0 {
            dir.y -= 1.0; // world +y is screen-down; W moves up.
        }
        if self.held & HELD_DOWN != 0 {
            dir.y += 1.0;
        }
        if self.held & HELD_LEFT != 0 {
            dir.x -= 1.0;
        }
        if self.held & HELD_RIGHT != 0 {
            dir.x += 1.0;
        }
        #[cfg(windows)]
        {
            let (stick, actions) = gamepad(&mut self.pads);
            // XInput reports to background windows too; only play in front.
            if (stick != Vec2::ZERO || actions != 0) && cx.active_window().is_some() {
                dir += stick;
                self.pending |= actions;
                self.show_pad_hints(true, cx);
            }
        }
        if dir.length_squared() > 1.0 {
            dir = dir.normalize();
        }
        let pressed = mem::take(&mut self.pending);
        PlayerInput {
            move_dir: dir,
            light: pressed & ACT_LIGHT != 0,
            heavy: pressed & ACT_HEAVY != 0,
            dodge: pressed & ACT_DODGE != 0,
            parry: pressed & ACT_PARRY != 0,
            interact: pressed & ACT_INTERACT != 0,
            swap: pressed & ACT_SWAP != 0,
        }
    }

    /// The weapon ids the run holds right now — the two arsenal slots,
    /// deduped — or the starting pair before the first snapshot lands.
    fn held_weapon_ids(&self) -> Vec<String> {
        let Some(snap) = self.latest.as_ref() else {
            return self.start_weapons.clone();
        };
        let mut ids: Vec<String> = Vec::new();
        for w in snap
            .hud
            .weapons
            .iter()
            .filter_map(|w| self.content.weapons.get(w.weapon))
        {
            if !ids.contains(&w.id) {
                ids.push(w.id.clone());
            }
        }
        ids
    }

    /// The weapon id of the active arsenal slot, per the latest snapshot.
    fn active_weapon_id(&self) -> Option<String> {
        let snap = self.latest.as_ref()?;
        snap.hud
            .weapons
            .get(snap.hud.active)
            .and_then(|w| self.content.weapons.get(w.weapon))
            .map(|w| w.id.clone())
    }

    /// Point the scene at the active slot's rig, baking it on a background
    /// thread when the snapshot reveals a weapon with none (an evolution),
    /// and dropping the rigs of weapons the run no longer holds. The
    /// last-drawn rig keeps swinging until its replacement lands; a failed
    /// load prints one line and keeps the old rig, with no retry until the
    /// weapon is active again after a swap.
    fn track_rigs(&mut self, snap: &RenderSnapshot, cx: &mut Context<Self>) {
        let held: HashSet<&str> = snap
            .hud
            .weapons
            .iter()
            .filter_map(|w| self.content.weapons.get(w.weapon))
            .map(|w| w.id.as_str())
            .collect();
        let active = snap
            .hud
            .weapons
            .get(snap.hud.active)
            .and_then(|w| self.content.weapons.get(w.weapon))
            .map(|w| w.id.clone());
        if let Some(id) = &active {
            if self.art.rig(id).is_some() {
                // The rig is here (or just landed): draw it, forget the
                // request.
                self.drawn_rig = Some(id.clone());
                if self.requested_rig.as_deref() == Some(id.as_str()) {
                    self.requested_rig = None;
                }
            } else if self.requested_rig.as_deref() != Some(id.as_str()) {
                self.requested_rig = Some(id.clone());
                self.spawn_rig_load(id);
            }
        }
        // Rigs of weapons the run let go: evict their textures — except the
        // rig the scene still draws until its replacement lands.
        let stale = self
            .art
            .retain_player_rigs(&held, self.drawn_rig.as_deref());
        evict_textures(stale.into_iter(), cx);
    }

    /// Bake one player rig on a background thread (an evolution's weapon);
    /// it comes back through the poll task's channel. The UI thread never
    /// blocks.
    fn spawn_rig_load(&self, id: &str) {
        let dir = self.art_dir.clone();
        let id = id.to_owned();
        let tx = self.rig_tx.clone();
        let result = std::thread::Builder::new()
            .name(format!("rig-{id}"))
            .spawn({
                let id = id.clone();
                move || {
                    let rig = load_player_rig(&dir, &id);
                    let _ = tx.send((id, rig));
                }
            });
        if let Err(e) = result {
            eprintln!("[art] rig {id} thread failed to start: {e}");
        }
    }

    /// File a freshly baked player rig. A weapon F5 rebaked while the thread
    /// ran already has its rig in the new artwork: the incoming copy is
    /// dropped instead of overwriting it, so its textures never reach the
    /// atlas. A failed load prints one line and keeps the old rig.
    fn adopt_rig(&mut self, msg: RigMsg, cx: &mut Context<Self>) {
        let (id, rig) = msg;
        match rig {
            Ok(rig) => {
                if self.art.rig(&id).is_some() {
                    evict_textures(rig.sprites(), cx);
                } else {
                    self.art.set_player_rig(id, rig);
                }
            }
            Err(e) => eprintln!("[art] player rig {id:?} unavailable, keeping the old one: {e:#}"),
        }
    }

    /// Rasterise one act's scenery on a background thread; the layers come
    /// back through the poll task's channel. The UI thread never blocks.
    fn spawn_scenery_load(&self, act: usize) {
        let dir = self.art_dir.clone();
        let tx = self.scenery_tx.clone();
        let result = std::thread::Builder::new()
            .name(format!("scenery-act{}", act + 1))
            .spawn(move || {
                let _ = tx.send((act, Art::load_scenery(&dir, act)));
            });
        if let Err(e) = result {
            eprintln!("[art] act {} scenery thread failed to start: {e}", act + 1);
        }
    }

    /// Swap freshly rasterised scenery in and evict the old act's textures.
    /// A result for an act the run has moved past is dropped — the next poll
    /// triggers the current act instead. A missing file keeps the current
    /// scenery and is not retried until F5 or the next act change.
    fn adopt_scenery(&mut self, msg: SceneryMsg, cx: &mut Context<Self>) {
        let (act, layers) = msg;
        if self.latest.as_ref().is_some_and(|s| shown_act(s) != act) {
            // Cycling past an act on the overview must not block a later pick.
            if self.requested_act == Some(act) {
                self.requested_act = None;
            }
            return;
        }
        match layers {
            Ok(layers) => {
                let old = self.art.layers.replace(layers);
                evict_textures(
                    old.iter()
                        .flat_map(|layer| layer.props.iter())
                        .flat_map(|prop| prop.frames.iter().cloned()),
                    cx,
                );
                self.displayed_act = act;
                // The overview sends no further snapshots to repaint on.
                cx.notify();
            }
            Err(e) => eprintln!(
                "[art] act {} scenery unavailable, keeping act {}: {e:#}",
                act + 1,
                self.displayed_act + 1
            ),
        }
    }
}

/// Evict the outgoing sprites' textures from the gpui atlas. Callers pass
/// only the replaced artwork's: rasterising the same SVG twice makes
/// distinct images, so a fresh load shares nothing with what it replaces.
fn evict_textures(sprites: impl Iterator<Item = Sprite>, cx: &mut Context<GameView>) {
    for sprite in sprites {
        cx.drop_image(sprite.img, None);
    }
}

impl Render for GameView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = self.latest.clone();
        let (art, enemy_ids) = (self.art.clone(), self.enemy_ids.clone());
        let drawn_rig = self.drawn_rig.clone();
        let content = self.content.clone();
        let history = self.history.clone();
        let view = Bounds::new(Point::default(), window.viewport_size());
        let keys = if self.pad_hints {
            &hud::PAD
        } else {
            &hud::KEYBOARD
        };
        let hud_text = snap
            .as_ref()
            .map(|snap| hud::text(view, snap, &content, keys));
        div()
            .size_full()
            .bg(rgb(DUSK_INK.to_hex()))
            .track_focus(&self.focus)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.pending |= ACT_LIGHT;
                    this.show_pad_hints(false, cx);
                }),
            )
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.pending |= ACT_HEAVY;
                    this.show_pad_hints(false, cx);
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.key_down(event, cx)))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| this.key_up(event)))
            .child(
                div().absolute().top_0().left_0().size_full().flex().child(
                    canvas(
                        |_bounds, _window, _cx| (),
                        move |bounds, _marker, window, _cx| {
                            if let Some(snap) = &snap {
                                let stage = Stage::fit(bounds);
                                let history = history.borrow();
                                scene::draw(
                                    window,
                                    stage,
                                    &art,
                                    &enemy_ids,
                                    drawn_rig.as_deref(),
                                    snap,
                                    &history,
                                );
                                hud::draw(window, stage, &art, snap, &content);
                            }
                        },
                    )
                    .flex_1(),
                ),
            )
            .children(hud_text)
    }
}

// -------------------------------------------------------------- sim thread ---

/// Spawn the fixed-step sim thread. It drains every queued input each tick
/// (newest `move_dir` wins, action presses OR-merge so no tap between polls
/// is lost). Wait for input before combat and for F after a run.
fn spawn_sim(
    content: GameContent,
    seed: RunSeed,
    weapon: String,
    secondary: Option<String>,
    input_rx: Receiver<PlayerInput>,
    snap_tx: Sender<RenderSnapshot>,
) {
    std::thread::Builder::new()
        .name("sim-60hz".to_owned())
        .spawn(move || {
            let mut seed = seed;
            let mut progress = progress::Progress::load();
            loop {
                let mut sim = Sim::new(content.clone(), seed);
                // `--weapon`: validated in main, so equipping cannot fail here.
                let _ = sim.equip(&weapon);
                if let Some(id) = &secondary {
                    assert!(sim.equip_secondary(id));
                }
                progress.apply(&mut sim);
                let mut map = progress.map(&content);
                sim.set_map(map);
                sim.set_snapshot_sender(snap_tx.clone());
                if snap_tx.send(sim.snapshot()).is_err() {
                    return;
                }
                let mut input = loop {
                    let Ok(msg) = input_rx.recv() else { return };
                    if msg.swap {
                        if map.cycle() {
                            sim.set_map(map);
                            if snap_tx.send(sim.snapshot()).is_err() {
                                return;
                            }
                        }
                        continue;
                    }
                    if msg.move_dir != Vec2::ZERO
                        || msg.light
                        || msg.heavy
                        || msg.dodge
                        || msg.parry
                        || msg.interact
                    {
                        break msg;
                    }
                };
                assert!(sim.start_at_act(map.selected));
                let step = Duration::from_secs_f32(FIXED_DT_SEC);

                if sim.asura_unlocked && input.parry {
                    sim.asura = true;
                    input.parry = false;
                }
                let mut next = Instant::now();
                loop {
                    while let Ok(msg) = input_rx.try_recv() {
                        input.move_dir = msg.move_dir;
                        input.light |= msg.light;
                        input.heavy |= msg.heavy;
                        input.dodge |= msg.dodge;
                        input.parry |= msg.parry;
                        input.interact |= msg.interact;
                        input.swap |= msg.swap;
                    }
                    sim.tick(&input);
                    // Buttons are edge-triggered inside the sim; clear the merged
                    // presses so the next press registers as a fresh rising edge.
                    input.light = false;
                    input.heavy = false;
                    input.dodge = false;
                    input.parry = false;
                    input.interact = false;
                    input.swap = false;

                    if sim.run_over {
                        progress.finish(&sim);
                        eprintln!(
                            "[sim] run over at frame {} (victory={})",
                            sim.frame, sim.victory
                        );
                        loop {
                            let Ok(msg) = input_rx.recv() else { return };
                            if msg.interact {
                                break;
                            }
                        }
                        seed = RunSeed(seed.0.wrapping_add(1));
                        break;
                    }

                    // Fixed-step pacing with a spin tail: Windows' Sleep granularity
                    // (~15.6 ms) would otherwise alias against the 16.6 ms tick.
                    next += step;
                    wait_until(next);
                    if next + step * 6 < Instant::now() {
                        next = Instant::now(); // resync after a long stall
                    }
                }
            }
        })
        .expect("sim thread spawns");
}

/// Sleep until `deadline`, spinning the last ≤2 ms (Windows timer granularity).
fn wait_until(deadline: Instant) {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let rem = deadline - now;
        if rem > Duration::from_millis(2) {
            std::thread::sleep(rem - Duration::from_millis(1));
        } else {
            std::hint::spin_loop();
        }
    }
}

// -------------------------------------------------------------------- main ---

/// CLI knobs for the windowed renderer.
#[derive(Parser)]
#[command(
    name = "jinjo-hyakki-window",
    about = "燼城百鬼 — GPUI windowed renderer"
)]
struct Args {
    /// Deterministic run seed (same seed ⇒ same run, frame for frame).
    #[arg(long, default_value_t = 20261222)]
    seed: u64,

    /// Weapon the run starts with. The player rig draws
    /// `assets/art/weapons/<id>.svg` with the pose set from `player_weapons.ron`.
    #[arg(long, default_value = "katana_iron")]
    weapon: String,

    /// Optional second starting weapon, e.g. --secondary yari_cross.
    #[arg(long)]
    secondary: Option<String>,

    /// Directory holding the shipped `*.ron` content. Defaults to the
    /// repository's `assets/data`, resolved at compile time.
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Directory holding the layered SVG artwork. Defaults to `assets/art`.
    #[arg(long)]
    art_dir: Option<PathBuf>,

    /// Write a PNG of every character pose into this directory and exit.
    #[arg(long)]
    art_sheets: Option<PathBuf>,
}

/// A downloaded build keeps `assets` beside the exe; cargo builds use the
/// repository's, from any cwd.
fn default_asset_dir(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("assets")))
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets"))
        .join(name)
}

/// The act whose scenery belongs on screen: the one picked on the overview
/// before a run starts, so it is loaded by the time enemies move.
fn shown_act(snap: &RenderSnapshot) -> usize {
    snap.map.map_or(snap.hud.act, |map| map.selected)
}

fn telegraph_started(
    previous: &mut std::collections::HashSet<u64>,
    enemies: impl Iterator<Item = u64>,
) -> bool {
    let current: std::collections::HashSet<_> = enemies.collect();
    let started = !current.is_subset(previous);
    *previous = current;
    started
}

#[test]
fn telegraph_cues_follow_enemy_rising_edges() {
    let mut previous = std::collections::HashSet::new();
    assert!(telegraph_started(&mut previous, [1, 2].into_iter()));
    assert!(!telegraph_started(&mut previous, [2, 1].into_iter()));
    assert!(!telegraph_started(&mut previous, [2].into_iter()));
    assert!(telegraph_started(&mut previous, [2, 1].into_iter()));
}

fn main() -> Result<()> {
    let args = Args::parse();
    let art_dir = args.art_dir.unwrap_or_else(|| default_asset_dir("art"));
    let data_dir = args.data_dir.unwrap_or_else(|| default_asset_dir("data"));
    let content = load_content(&data_dir)
        .with_context(|| format!("loading content from {}", data_dir.display()))?;
    // `--weapon` must name a content weapon; the error lists the valid ids.
    let known: Vec<&str> = content.weapons.iter().map(|w| w.id.as_str()).collect();
    ensure!(
        known.contains(&args.weapon.as_str()),
        "unknown weapon {:?}; valid ids: {}",
        args.weapon,
        known.join(", ")
    );
    // The run starts with `--weapon` in slot 0 and 大太刀 `odachi_heavy` in
    // slot 1 (spec §1); `Sim::equip` moves 刀 `katana_iron` to slot 1 when
    // `--weapon` already is the 大太刀. Both rigs bake at start.
    let second = if let Some(id) = args.secondary.as_deref() {
        ensure!(
            known.contains(&id) && id != args.weapon,
            "secondary must be a different valid weapon: {}",
            known.join(", ")
        );
        id
    } else if args.weapon == "odachi_heavy" {
        "katana_iron"
    } else {
        "odachi_heavy"
    };
    let start_weapons = vec![args.weapon.clone(), second.to_owned()];
    let started = Instant::now();
    let art = Art::load(&art_dir, 0, &start_weapons)?;
    eprintln!("[art] loaded in {:.1?}", started.elapsed());
    if let Some(out) = args.art_sheets {
        return art.write_sheets(&out);
    }

    let artwork = Artwork {
        art,
        dir: art_dir,
        enemy_ids: content.enemies.iter().map(|e| e.id.clone()).collect(),
        content: content.clone(),
        start_weapons,
    };

    // sim thread → snapshots → UI poll; keyboard → inputs → sim.
    let (snap_tx, snap_rx) = bounded::<RenderSnapshot>(64);
    let (input_tx, input_rx) = bounded::<PlayerInput>(256);
    spawn_sim(
        content,
        RunSeed(args.seed),
        args.weapon,
        args.secondary,
        input_rx,
        snap_tx,
    );

    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(1920.0), px(1080.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("燼城百鬼 — Jinjō Hyakki".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    cx.new(|cx| GameView::new(window, snap_rx, input_tx, artwork, cx))
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    Ok(())
}

/// One of XInput's four controller slots.
#[cfg(windows)]
#[derive(Default)]
struct Pad {
    /// Buttons down at the last poll.
    buttons: u16,
    /// Polls left before an empty slot is queried again.
    wait: u8,
}

/// Every connected pad's stick and fresh presses, merged: Windows picks the
/// slot, so the player's pad is not always the first.
#[cfg(windows)]
fn gamepad(pads: &mut [Pad; 4]) -> (Vec2, u16) {
    use windows::Win32::UI::Input::XboxController::*;
    let (mut dir, mut actions) = (Vec2::ZERO, 0);
    for (slot, pad) in (0..).zip(pads) {
        if pad.wait > 0 {
            pad.wait -= 1;
            continue;
        }
        let mut state = XINPUT_STATE::default();
        // SAFETY: state is writable for the duration of XInputGetState.
        if unsafe { XInputGetState(slot, &mut state) } != 0 {
            // Querying an empty slot is slow: look again in about 2 s, at
            // staggered times so no poll pays for all four.
            *pad = Pad {
                buttons: 0,
                wait: 240 + slot as u8,
            };
            continue;
        }
        let (stick, pressed) = map_pad(&mut pad.buttons, state.Gamepad);
        dir += stick;
        actions |= pressed;
    }
    (dir, actions)
}

#[cfg(windows)]
fn map_pad(
    previous: &mut u16,
    g: windows::Win32::UI::Input::XboxController::XINPUT_GAMEPAD,
) -> (Vec2, u16) {
    use windows::Win32::UI::Input::XboxController::*;
    let mut dir = Vec2::new(g.sThumbLX as f32, -(g.sThumbLY as f32)) / 32767.;
    let dead = XINPUT_GAMEPAD_LEFT_THUMB_DEADZONE.0 as f32 / 32767.;
    dir = dir.normalize_or_zero() * ((dir.length() - dead) / (1. - dead)).clamp(0., 1.);
    let b = g.wButtons;
    if b.contains(XINPUT_GAMEPAD_DPAD_LEFT) {
        dir.x -= 1.;
    }
    if b.contains(XINPUT_GAMEPAD_DPAD_RIGHT) {
        dir.x += 1.;
    }
    if b.contains(XINPUT_GAMEPAD_DPAD_UP) {
        dir.y -= 1.;
    }
    if b.contains(XINPUT_GAMEPAD_DPAD_DOWN) {
        dir.y += 1.;
    }
    let pressed = b.0 & !*previous;
    *previous = b.0;
    let mut actions = 0;
    for (button, act) in [
        (XINPUT_GAMEPAD_X, ACT_LIGHT),
        (XINPUT_GAMEPAD_Y, ACT_HEAVY),
        (XINPUT_GAMEPAD_A, ACT_DODGE),
        (XINPUT_GAMEPAD_B, ACT_PARRY),
        (XINPUT_GAMEPAD_RIGHT_SHOULDER, ACT_SWAP),
        (XINPUT_GAMEPAD_LEFT_SHOULDER, ACT_INTERACT),
    ] {
        if pressed & button.0 != 0 {
            actions |= act;
        }
    }
    (dir.clamp_length_max(1.), actions)
}

#[cfg(all(windows, test))]
#[test]
fn pad_edges_and_deadzone() {
    use windows::Win32::UI::Input::XboxController::*;
    let mut prev = 0;
    let pad = XINPUT_GAMEPAD {
        wButtons: XINPUT_GAMEPAD_X | XINPUT_GAMEPAD_DPAD_UP,
        sThumbLX: 100,
        ..Default::default()
    };
    assert_eq!(map_pad(&mut prev, pad), (-Vec2::Y, ACT_LIGHT));
    assert_eq!(map_pad(&mut prev, pad), (-Vec2::Y, 0));
}
