//! Heads-up display: ink-stroke panels from `assets/art/hud`, live bars
//! clipped out of brush-stroke sprites, and the text laid over them.

use glam::{Vec2, vec2};
use gpui::{
    Bounds, ContentMask, Div, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Styled as _, Window, div, fill, px, rgb,
};
use jh_core::model::{ComboGrade, GameContent};
use jh_core::palette::sengoku::{
    DUSK_INK, JADE_STORM, LANTERN_AMBER, PAPER_WHITE, SUN_GOLD, THUNDER_BLUE, VERMILION,
};
use jh_sim::{HudSnapshot, Medal, RenderSnapshot, Rift};

use crate::art::{Art, Sprite};
use crate::scene::Stage;
use crate::shrine;

/// 標楷體: brush-written kana and numerals to match the woodblock art.
pub(crate) const BRUSH_FONT: &str = "DFKai-SB";
pub(crate) const TEXT_FONT: &str = "Noto Serif TC";

// Panel anchors, stage pixels.
const VITALS: Vec2 = vec2(18.0, 14.0);
const PURSE: Vec2 = vec2(136.0, 118.0);
const PLAQUE: Vec2 = vec2(1650.0, -6.0);
const COMBO: Vec2 = vec2(1590.0, 210.0);
const HINT: Vec2 = vec2(460.0, 1032.0);
/// Result scroll (end screen): 900×420, centred on the 1920×1080 stage.
const RESULT: Vec2 = vec2(510.0, 330.0);
/// Weapon plates under the purse (spec §1): slot 0, then slot 1.
const WEAPON_PLATES: [Vec2; 2] = [vec2(130.0, 176.0), vec2(130.0, 236.0)];
/// Precise-dodge plate: `weapon_slot_on` enlarged, centred above the fighters.
const PRECISION: Vec2 = vec2(729.0, 150.0);
const PRECISION_SCALE: f32 = 1.4;
/// Rift trial countdown or invitation, above the precise-dodge plate.
const RIFT: Vec2 = vec2(729.0, 62.0);
/// Campaign overview before a run starts; its vignettes sit at `MAP_ACTS`.
const MAP: Vec2 = vec2(410.0, 226.0);
const MAP_ACTS: [Vec2; 3] = [vec2(40.0, 78.0), vec2(386.0, 78.0), vec2(732.0, 78.0)];
const MAP_MEDALS_Y: f32 = 256.0;
const MAP_MEDAL_STEP: f32 = 62.0;
/// Core shards of this run, right of the purse.
const SHARDS: Vec2 = vec2(396.0, 122.0);
/// Queued-swap tag: a small `weapon_slot`, offset from the plate it swaps to.
const SWAP_TAG: Vec2 = vec2(334.0, 11.0);
const SWAP_TAG_SCALE: f32 = 0.6;
/// The wave review's second strip sits this far below its first.
const REVIEW_STEP: Vec2 = vec2(0.0, 44.0);
/// The wave's medal, left of both strips.
const REVIEW_MEDAL: Vec2 = vec2(-96.0, -16.0);
/// End screen: every medal of the run in one row on the result scroll.
const RUN_MEDALS: Vec2 = vec2(126.0, 308.0);
const RUN_MEDAL_STEP: f32 = 44.0;
/// Paper white dimmed for the idle weapon plate and the shrine's side text.
pub(crate) const DIM_PAPER: u32 = 0xB5AD9C;

/// Paint panels and bars. Text goes on top as elements, see [`text`].
pub fn draw(
    window: &mut Window,
    stage: Stage,
    art: &Art,
    snap: &RenderSnapshot,
    content: &GameContent,
) {
    let hud = &snap.hud;
    let mut put = |name: &str, at: Vec2, k: f32| {
        if let Some(s) = art.icon(name) {
            stage.blit(window, s, at, k);
        }
    };
    put("hud/vitals", VITALS, 1.0);
    put("hud/purse", PURSE, 1.0);
    put("drops/soulfire", PURSE + vec2(14.0, 5.0), 0.9);
    put("drops/koban", PURSE + vec2(144.0, 5.0), 0.9);
    put("hud/plaque", PLAQUE, 1.0);
    put("hud/hint_strip", HINT, 1.0);
    // Weapon plates under the purse: the active slot's plate is lit. The
    // shrine hides both — the cards cover them and the anvil panel names
    // the other slot instead (see [`crate::shrine::text`]).
    if snap.shrine.is_none() {
        for (i, plate) in WEAPON_PLATES.iter().enumerate() {
            let name = if i == hud.active {
                "hud/weapon_slot_on"
            } else {
                "hud/weapon_slot"
            };
            put(name, *plate, 1.0);
        }
    }
    // The shrine freezes the world: no combo blot while it is open.
    if hud.combo_hits > 0 && snap.shrine.is_none() {
        put("hud/combo_splash", COMBO, 1.0);
    }
    if let Some(map) = &snap.map {
        put("hud/map", MAP, 1.0);
        for (act, cell) in MAP_ACTS.iter().enumerate() {
            if !map.unlocked[act] {
                put("hud/map_lock", MAP + *cell, 1.0);
            }
            for (i, wave) in act_waves(content, act).enumerate() {
                if let Some(medal) = map.best.get(wave).copied().flatten() {
                    let at = MAP + *cell + vec2(9.0 + MAP_MEDAL_STEP * i as f32, MAP_MEDALS_Y);
                    put(&format!("hud/medal_{}", medal.index()), at, 0.5);
                }
            }
        }
        put(
            "hud/map_select",
            MAP + MAP_ACTS[map.selected] - vec2(12.0, 12.0),
            1.0,
        );
    }
    if hud.shards > 0 {
        put("hud/shard", SHARDS, 0.6);
    }
    if rift_line(snap, &KEYBOARD).is_some() {
        put("hud/weapon_slot", RIFT, PRECISION_SCALE);
    }
    if in_combat(snap) {
        if hud.precision_frames > 0 {
            put("hud/weapon_slot_on", PRECISION, PRECISION_SCALE);
        }
        if hud.swap_pending {
            let plate = WEAPON_PLATES[1 - hud.active];
            put("hud/weapon_slot", plate + SWAP_TAG, SWAP_TAG_SCALE);
        }
    }

    let hp = hud.hp as f32 / hud.max_hp.max(1) as f32;
    fill_bar(
        window,
        stage,
        art,
        "hud/hp_fill",
        VITALS + vec2(128.0, 31.0),
        hp,
    );
    let gauge = hud.special_gauge;
    fill_bar(
        window,
        stage,
        art,
        "hud/gauge_fill",
        VITALS + vec2(132.0, 70.0),
        gauge,
    );
    if snap.run_over {
        // End screen: dim the stage, then lay the result scroll over it.
        // Blitted directly: `put`'s mutable borrow of `window` would
        // conflict with the dimming quad.
        window.paint_quad(fill(stage.full(), rgb(DUSK_INK.to_hex()).opacity(0.6)));
        if let Some(s) = art.icon("hud/result_scroll") {
            stage.blit(window, s, RESULT, 1.0);
        }
        for (i, medal) in hud.run_medals.iter().enumerate() {
            if let Some(s) = medal.and_then(|m| medal_icon(art, m)) {
                let at = RESULT + RUN_MEDALS + vec2(RUN_MEDAL_STEP * i as f32, 0.0);
                stage.blit(window, s, at, RUN_MEDAL_STEP / 120.0);
            }
        }
    } else if let Some(shrine) = &snap.shrine {
        // Forging shrine (spec §5.3): dim the stage as the end screen does,
        // then lay the cards and the anvil over it.
        window.paint_quad(fill(stage.full(), rgb(DUSK_INK.to_hex()).opacity(0.6)));
        shrine::draw(window, stage, art, shrine, content);
    }
    // Over the dimming: the wave review's two strips.
    if let (Some(at), Some(s)) = (review_anchor(snap), art.icon("hud/hint_strip")) {
        stage.blit(window, s, at, 1.0);
        stage.blit(window, s, at + REVIEW_STEP, 1.0);
        if let Some(m) = hud.medal.and_then(|m| medal_icon(art, m)) {
            stage.blit(window, m, at + REVIEW_MEDAL, 1.0);
        }
    }
}

/// Run-wide wave indices of one act, matching the medal arrays.
fn act_waves(content: &GameContent, act: usize) -> std::ops::Range<usize> {
    let count = |a: &jh_core::model::ActDef| a.waves.len();
    let start = content.acts.iter().take(act).map(count).sum();
    start..start + content.acts.get(act).map_or(0, count)
}

/// Countdown during a rift trial, or the way in once the room is clear.
fn rift_line(snap: &RenderSnapshot, keys: &Keys) -> Option<String> {
    let rift = snap.rift.as_ref().filter(|_| in_combat(snap))?;
    match rift.state {
        Rift::Trial { left } => Some(format!("裂隙試煉　{} 秒", left.div_ceil(60))),
        Rift::Open if snap.hud.rift_choice => Some(format!("按 {} 進入裂隙試煉", keys.interact)),
        Rift::Open if snap.hud.enemies_alive == 0 => Some("裂隙已開・靠近試煉".to_owned()),
        _ => None,
    }
}

fn medal_icon(art: &Art, medal: Medal) -> Option<&Sprite> {
    art.icon(&format!("hud/medal_{}", medal.index()))
}

/// The room's result in one line; a room lost to death has no medal.
fn review_line(hud: &HudSnapshot) -> String {
    let r = &hud.review;
    let medal = hud
        .medal
        .map_or_else(String::new, |m| format!("{}・", m.title()));
    let act = hud
        .act_medal
        .map_or_else(String::new, |m| format!("　本幕 {}", m.title()));
    format!(
        "本波戰評・{medal}{}　{} 秒　最高連擊 {}　承受傷害 {}　續斬 {}　場景傷敵 {}{act}",
        r.grade(),
        r.ticks / 60,
        r.max_combo,
        r.damage_taken,
        r.continuations,
        r.scenery_hits,
    )
}

/// The world is live: no shrine open and the run still going.
fn in_combat(snap: &RenderSnapshot) -> bool {
    !snap.run_over && snap.shrine.is_none()
}

/// Where the wave review goes: under the result scroll, or between the anvil
/// panel and the key hints. Hidden during combat.
fn review_anchor(snap: &RenderSnapshot) -> Option<Vec2> {
    if snap.run_over {
        Some(vec2(460.0, 770.0))
    } else if snap.shrine.is_some() {
        Some(vec2(460.0, 938.0))
    } else {
        None
    }
}

/// Reveal the left `frac` of a brush stroke.
fn fill_bar(window: &mut Window, stage: Stage, art: &Art, name: &str, at: Vec2, frac: f32) {
    let Some(s) = art.icon(name) else { return };
    let width = s.off.0 + s.size.0 * frac.clamp(0.0, 1.0);
    let mask = ContentMask {
        bounds: stage.rect(at, vec2(width, s.off.1 + s.size.1)),
    };
    window.with_content_mask(Some(mask), |window| stage.blit(window, s, at, 1.0));
}

/// One absolutely positioned text box in stage pixels: `at` is its top-left,
/// `width` caps the box (text is nowrap inside it), `size` the stage-pixel
/// font size. The shrine's wrapping description relaxes the nowrap.
pub(crate) fn label(
    stage: Stage,
    at: Vec2,
    width: f32,
    size: f32,
    font: &'static str,
    color: u32,
) -> Div {
    let b = stage.rect(at, vec2(width, size * 1.4));
    div()
        .absolute()
        .left(b.origin.x)
        .top(b.origin.y)
        .w(b.size.width)
        .font_family(font)
        .text_size(px(size * stage.scale))
        .line_height(b.size.height)
        .text_color(rgb(color))
        .whitespace_nowrap()
}

/// What the hints call each control on one input device.
pub struct Keys {
    walk: &'static str,
    pick: &'static str,
    light: &'static str,
    pub heavy: &'static str,
    /// Attacks as the opening hint names them, mouse included.
    attacks: [&'static str; 2],
    dodge: &'static str,
    parry: &'static str,
    pub swap: &'static str,
    interact: &'static str,
}

pub const KEYBOARD: Keys = Keys {
    walk: "WASD",
    pick: "A/D",
    light: "J",
    heavy: "K",
    attacks: ["J／滑鼠左鍵", "K／滑鼠右鍵"],
    dodge: "Space",
    parry: "L",
    swap: "Q/E",
    interact: "F",
};

/// Xbox names for the buttons `map_pad` reads.
pub const PAD: Keys = Keys {
    walk: "左搖桿",
    pick: "左搖桿",
    light: "X",
    heavy: "Y",
    attacks: ["X", "Y"],
    dodge: "A",
    parry: "B",
    swap: "RB",
    interact: "LB",
};

/// Text overlay, positioned in the same stage pixels as [`draw`].
pub fn text(
    view: Bounds<Pixels>,
    snap: &RenderSnapshot,
    content: &GameContent,
    keys: &Keys,
) -> impl IntoElement + use<> {
    let hud = &snap.hud;
    let stage = Stage::fit(view);
    let paper = PAPER_WHITE.to_hex();
    let mut root = div()
        .id("hud")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(
            label(
                stage,
                VITALS + vec2(140.0, 33.0),
                320.0,
                17.0,
                TEXT_FONT,
                paper,
            )
            .child(format!("{} / {}", hud.hp, hud.max_hp)),
        )
        .child(
            label(
                stage,
                PURSE + vec2(62.0, 10.0),
                80.0,
                22.0,
                TEXT_FONT,
                JADE_STORM.to_hex(),
            )
            .child(hud.soulfire.to_string()),
        )
        .child(
            label(
                stage,
                PURSE + vec2(192.0, 10.0),
                90.0,
                22.0,
                TEXT_FONT,
                SUN_GOLD.to_hex(),
            )
            .child(hud.koban.to_string()),
        )
        .child(
            label(
                stage,
                PLAQUE + vec2(0.0, 36.0),
                250.0,
                28.0,
                BRUSH_FONT,
                0x2a1a12,
            )
            .text_center()
            .child(format!("第{}幕・波{}", hud.act + 1, hud.wave + 1)),
        )
        .child(
            label(
                stage,
                PLAQUE + vec2(0.0, 74.0),
                250.0,
                17.0,
                TEXT_FONT,
                0x8a2a1c,
            )
            .text_center()
            .child(format!("殘敵 {}", hud.enemies_alive)),
        )
        .child(
            label(
                stage,
                HINT + vec2(0.0, 9.0),
                1000.0,
                17.0,
                TEXT_FONT,
                LANTERN_AMBER.to_hex(),
            )
            .text_center()
            .child(format!(
                "{}家紋 {}/5　{}",
                if snap.asura { "修羅　" } else { "" },
                snap.crest_level,
                hint_text(snap, keys)
            )),
        );
    if snap.run_over {
        // End screen: verdict, where the run ended, and the banked totals.
        let (title, verdict) = if snap.victory {
            ("百鬼討滅", SUN_GOLD.to_hex())
        } else {
            ("討死", VERMILION.to_hex())
        };
        root = root
            .child(
                label(
                    stage,
                    RESULT + vec2(230.0, 76.0),
                    440.0,
                    96.0,
                    BRUSH_FONT,
                    verdict,
                )
                .text_center()
                .child(title),
            )
            .child(
                label(
                    stage,
                    RESULT + vec2(230.0, 212.0),
                    440.0,
                    30.0,
                    BRUSH_FONT,
                    paper,
                )
                .text_center()
                .child(format!("抵達：第{}幕・波{}", hud.act + 1, hud.wave + 1)),
            )
            .child(
                label(
                    stage,
                    RESULT + vec2(150.0, 280.0),
                    280.0,
                    26.0,
                    TEXT_FONT,
                    JADE_STORM.to_hex(),
                )
                .text_center()
                .child(format!("魂火 {}", hud.soulfire)),
            )
            .child(
                label(
                    stage,
                    RESULT + vec2(470.0, 280.0),
                    280.0,
                    26.0,
                    TEXT_FONT,
                    SUN_GOLD.to_hex(),
                )
                .text_center()
                .child(format!("小判 {}", hud.koban)),
            );
    }
    if let Some(at) = review_anchor(snap) {
        let review = &hud.review;
        root = root
            .child(
                label(stage, at + vec2(0.0, 8.0), 1000.0, 20.0, TEXT_FONT, paper)
                    .text_center()
                    .child(review_line(hud)),
            )
            .child(
                label(
                    stage,
                    at + REVIEW_STEP + vec2(0.0, 8.0),
                    1000.0,
                    20.0,
                    TEXT_FONT,
                    SUN_GOLD.to_hex(),
                )
                .text_center()
                .child(review.hint()),
            );
    }
    if let Some(map) = &snap.map {
        for (act, cell) in MAP_ACTS.iter().enumerate() {
            let name = content.acts.get(act).map_or("", |a| a.name.as_str());
            let at = MAP + *cell + vec2(0.0, 220.0);
            root = root.child(
                label(stage, at, 328.0, 26.0, BRUSH_FONT, DUSK_INK.to_hex())
                    .text_center()
                    .child(name.to_owned()),
            );
        }
        root = root.child(
            label(
                stage,
                MAP + vec2(40.0, 40.0),
                1020.0,
                20.0,
                TEXT_FONT,
                DUSK_INK.to_hex(),
            )
            .text_center()
            .child(format!("歷來最佳獎牌　核心碎片 {}", map.shards)),
        );
    }
    if hud.shards > 0 {
        root = root.child(
            label(
                stage,
                SHARDS + vec2(44.0, 6.0),
                60.0,
                22.0,
                TEXT_FONT,
                THUNDER_BLUE.to_hex(),
            )
            .child(hud.shards.to_string()),
        );
    }
    if let Some(line) = rift_line(snap, keys) {
        root = root.child(
            label(
                stage,
                RIFT + vec2(70.0, 16.0),
                372.0,
                32.0,
                BRUSH_FONT,
                paper,
            )
            .text_center()
            .child(line),
        );
    }
    if in_combat(snap) {
        if hud.precision_frames > 0 {
            root = root.child(
                label(
                    stage,
                    PRECISION + vec2(70.0, 12.0),
                    372.0,
                    40.0,
                    BRUSH_FONT,
                    paper,
                )
                .text_center()
                .child("斷層時間・反擊"),
            );
        }
        if hud.swap_pending {
            root = root.child(
                label(
                    stage,
                    WEAPON_PLATES[1 - hud.active] + SWAP_TAG + vec2(36.0, 5.0),
                    150.0,
                    17.0,
                    TEXT_FONT,
                    LANTERN_AMBER.to_hex(),
                )
                .child("收招後換武"),
            );
        }
    }
    // Weapon plates: each held weapon's name and level, under the purse.
    // The shrine hides them too — its anvil panel names the other slot.
    if snap.shrine.is_none() {
        for (i, plate) in WEAPON_PLATES.iter().enumerate() {
            let slot = &hud.weapons[i];
            let color = if i == hud.active { paper } else { DIM_PAPER };
            root = root.child(
                label(
                    stage,
                    *plate + vec2(50.0, 13.0),
                    270.0,
                    22.0,
                    TEXT_FONT,
                    color,
                )
                .child(format!(
                    "{} Lv.{}",
                    content.weapons[slot.weapon].name, slot.level
                )),
            );
        }
    }
    // Forging shrine: card names, descriptions and the anvil panel.
    if !snap.run_over {
        if let Some(shrine) = &snap.shrine {
            root = root.child(shrine::text(stage, shrine, &snap.hud, content, keys));
        }
    }
    // The shrine freezes the world: the combo blot and its count stay hidden
    // while it is open (the splash sprite is dropped in `draw` too).
    if hud.combo_hits == 0 || snap.shrine.is_some() {
        return root;
    }
    let grade = grade_char(hud.combo_grade);
    // 修羅 is the only two-character grade; it has to fit the same blot.
    let size = if grade.chars().count() > 1 {
        84.0
    } else {
        116.0
    };
    root.child(
        label(
            stage,
            COMBO + vec2(0.0, 92.0 - size * 0.7),
            300.0,
            size,
            BRUSH_FONT,
            grade_color(hud.combo_grade),
        )
        .text_center()
        .child(grade),
    )
    .child(
        label(
            stage,
            COMBO + vec2(0.0, 150.0),
            300.0,
            24.0,
            BRUSH_FONT,
            paper,
        )
        .text_center()
        .child(format!("{} 連擊", hud.combo_hits)),
    )
}

/// Key hints for the strip at the bottom: the shrine swaps the fight
/// hints for card and forge keys while it is open.
fn hint_text(snap: &RenderSnapshot, keys: &Keys) -> String {
    let Keys {
        walk,
        pick,
        light,
        heavy,
        attacks,
        dodge,
        parry,
        swap,
        interact,
    } = keys;
    if snap.run_over {
        return if snap.victory {
            format!("修羅與隱藏家紋解鎖　{interact} 再戰")
        } else {
            format!("{interact} 再戰")
        };
    }
    if snap.frame == 0 && snap.asura_unlocked {
        return format!("{swap} 選幕　{parry} 挑戰修羅　其他操作開始普通難度");
    }
    if snap
        .map
        .is_some_and(|map| map.unlocked[1..].contains(&true))
    {
        return format!(
            "{swap} 選幕　移動或攻擊開始　{walk} 移動　{light} 輕攻　{heavy} 重攻　{dodge} 閃避　{parry} 彈反"
        );
    }
    if snap.frame == 0 {
        let [light, heavy] = attacks;
        return format!(
            "移動或攻擊開始　{walk} 移動　{light} 輕攻　{heavy} 重攻　{dodge} 閃避　{parry} 彈反"
        );
    }
    if let Some(shrine) = &snap.shrine {
        if snap.fox_reward {
            return format!("九尾狐殘卷二選一　{light} 龍脈　{heavy} 鬼神");
        }
        if snap.cursed {
            return format!(
                "咒鐘已響　下波加赤鬼，通關得神話殘卷　{light} 取卡／離開　{heavy} 鍛造"
            );
        }
        let cards = if shrine.picked.is_some() {
            format!("{light} 離開神龕")
        } else {
            format!("{pick} 選卡　{light} 取卡")
        };
        return format!(
            "{cards}　{heavy} 鍛造　{swap} 換武器　{parry} 敲咒鐘（下波加赤鬼換神話殘卷）"
        );
    }
    format!(
        "{walk} 移動　{light} 輕攻　{heavy} 重攻　{dodge} 閃避　{parry} 彈反　{swap} 換武器　{interact} 互動"
    )
}

fn grade_color(grade: ComboGrade) -> u32 {
    match grade {
        ComboGrade::Bing => PAPER_WHITE.to_hex(),
        ComboGrade::Yi => THUNDER_BLUE.to_hex(),
        ComboGrade::Jia => JADE_STORM.to_hex(),
        ComboGrade::Ji => SUN_GOLD.to_hex(),
        ComboGrade::Xiuluo => VERMILION.to_hex(),
    }
}

fn grade_char(grade: ComboGrade) -> &'static str {
    match grade {
        ComboGrade::Bing => "丙",
        ComboGrade::Yi => "乙",
        ComboGrade::Jia => "甲",
        ComboGrade::Ji => "極",
        ComboGrade::Xiuluo => "修羅",
    }
}
