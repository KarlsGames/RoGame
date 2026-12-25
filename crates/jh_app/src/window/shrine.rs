//! Forging shrine screen (spec §5.3): three upgrade cards, the anvil panel
//! and their text, drawn over the dimmed stage while a shrine is open.

use glam::{Vec2, vec2};
use gpui::{Div, ParentElement as _, Styled as _, Window, div, fill, rgb};
use jh_core::constants::VIEW_WIDTH_PX;
use jh_core::model::{GameContent, WeaponTier};
use jh_core::palette::sengoku::{DUSK_INK, LANTERN_AMBER, PAPER_WHITE, SUN_GOLD, VERMILION};
use jh_sim::{ForgeStep, HudSnapshot, ShrineSnapshot, WeaponSnapshot};

use crate::art::Art;
use crate::hud::{BRUSH_FONT, DIM_PAPER, Keys, TEXT_FONT, label};
use crate::scene::Stage;

/// The three card anchors, stage pixels; `hud/card` is 360×540.
const CARDS: [Vec2; 3] = [vec2(360.0, 130.0), vec2(780.0, 130.0), vec2(1200.0, 130.0)];
/// Anvil panel anchor; `hud/forge_panel` is 1120×190.
const FORGE: Vec2 = vec2(400.0, 740.0);
/// Dark ink for card names and descriptions.
const INK: u32 = 0x2a1a12;

/// Paint the cards and the anvil panel. The stage is already dimmed by
/// [`crate::hud::draw`]; text goes on top as elements, see [`text`].
pub fn draw(
    window: &mut Window,
    stage: Stage,
    art: &Art,
    shrine: &ShrineSnapshot,
    content: &GameContent,
) {
    // The lit card (420×600) sits under the cursor card, 30 px per side.
    if let Some(card) = CARDS.get(shrine.cursor) {
        put_icon(window, stage, art, "hud/card_lit", *card - vec2(30.0, 30.0));
    }
    for (i, card) in CARDS.iter().enumerate() {
        put_icon(window, stage, art, "hud/card", *card);
        let face = format!("cards/{}", content.upgrades[shrine.cards[i]].id);
        // The 180×180 face is centred on the card at + (180, 196).
        put_icon(window, stage, art, &face, *card + vec2(90.0, 106.0));
    }
    // After a pick the two unchosen cards fade into the dusk.
    if let Some(picked) = shrine.picked {
        for (i, card) in CARDS.iter().enumerate() {
            if i != picked {
                window.paint_quad(fill(
                    stage.rect(*card, vec2(360.0, 540.0)),
                    rgb(DUSK_INK.to_hex()).opacity(0.6),
                ));
            }
        }
    }
    put_icon(window, stage, art, "hud/forge_panel", FORGE);
}

/// Text overlay: title, card names, wrapped descriptions, the picked mark
/// and the three anvil lines.
pub fn text(
    stage: Stage,
    shrine: &ShrineSnapshot,
    hud: &HudSnapshot,
    content: &GameContent,
    keys: &Keys,
) -> Div {
    let slot = &hud.weapons[hud.active];
    let mut root = div().child(
        label(
            stage,
            vec2(0.0, 36.0),
            VIEW_WIDTH_PX,
            60.0,
            BRUSH_FONT,
            SUN_GOLD.to_hex(),
        )
        .text_center()
        .child("鍛造神龕"),
    );
    for (i, card) in CARDS.iter().enumerate() {
        let upgrade = &content.upgrades[shrine.cards[i]];
        root = root
            .child(
                label(
                    stage,
                    *card + vec2(0.0, 318.0),
                    360.0,
                    38.0,
                    BRUSH_FONT,
                    INK,
                )
                .text_center()
                .child(upgrade.name.clone()),
            )
            .child(
                // The description must wrap inside x+66..x+294, so it drops
                // the nowrap the `label` helper sets.
                label(
                    stage,
                    *card + vec2(66.0, 372.0),
                    228.0,
                    19.0,
                    TEXT_FONT,
                    INK,
                )
                .whitespace_normal()
                .child(upgrade.description.clone()),
            );
        if shrine.picked == Some(i) {
            root = root.child(
                label(
                    stage,
                    *card + vec2(0.0, 424.0),
                    360.0,
                    26.0,
                    BRUSH_FONT,
                    VERMILION.to_hex(),
                )
                .text_center()
                .child("已取得"),
            );
        }
    }
    // Anvil panel: what the weapon is, what one heavy press would do, and
    // what the bank holds. Text starts at x+280 of the 1120 px panel.
    let at = FORGE + vec2(280.0, 0.0);
    let (line2, line2_color) = forge_line(shrine, slot, content, keys.heavy);
    root.child(
        label(
            stage,
            at + vec2(0.0, 28.0),
            840.0,
            34.0,
            BRUSH_FONT,
            PAPER_WHITE.to_hex(),
        )
        .child(format!(
            "{} Lv.{}",
            content.weapons[slot.weapon].name, slot.level
        )),
    )
    .child(
        label(
            stage,
            at + vec2(0.0, 82.0),
            840.0,
            24.0,
            TEXT_FONT,
            line2_color,
        )
        .child(line2),
    )
    .child(
        label(
            stage,
            at + vec2(0.0, 130.0),
            840.0,
            18.0,
            TEXT_FONT,
            DIM_PAPER,
        )
        .child(held_line(shrine)),
    )
    // The other slot, since the shrine hides the weapon plates: Q/E swaps
    // to it. Right-aligned inside the panel's x+700..x+1070, clear of line
    // 1 even at its longest name (翠嵐雙脇差・疾風, brush 34).
    .child({
        let other = &hud.weapons[1 - hud.active];
        label(
            stage,
            FORGE + vec2(700.0, 34.0),
            370.0,
            20.0,
            TEXT_FONT,
            DIM_PAPER,
        )
        .text_right()
        .child(format!(
            "{}：{} Lv.{}",
            keys.swap, content.weapons[other.weapon].name, other.level
        ))
    })
}

/// The anvil's second line: what one heavy press would do right now, and
/// the colour that line takes.
fn forge_line(
    shrine: &ShrineSnapshot,
    slot: &WeaponSnapshot,
    content: &GameContent,
    key: &str,
) -> (String, u32) {
    match &shrine.forge {
        ForgeStep::Evolve { weapon, .. } => (
            format!("{key} 進化為「{}」", content.weapons[*weapon].name),
            SUN_GOLD.to_hex(),
        ),
        ForgeStep::Level {
            ticket: Some(_), ..
        } => (
            format!("{key} 升到 Lv.{}（用一張鐵砧券）", slot.level + 1),
            LANTERN_AMBER.to_hex(),
        ),
        ForgeStep::Level {
            ticket: None,
            koban,
            soulfire,
        } => (
            format!(
                "{key} 升到 Lv.{}（小判 {}、魂火 {}）",
                slot.level + 1,
                koban,
                soulfire
            ),
            LANTERN_AMBER.to_hex(),
        ),
        ForgeStep::TooPoor { koban, soulfire } => (
            format!(
                "升到 Lv.{} 要小判 {}、魂火 {}，還不夠",
                slot.level + 1,
                koban,
                soulfire
            ),
            DIM_PAPER,
        ),
        ForgeStep::Done => (
            match content.weapons[slot.weapon].tier {
                WeaponTier::Ultimate => "已是究極武器",
                WeaponTier::Super => "已到 Lv.3，取得殘卷即可覺醒",
                WeaponTier::Common => "已到 Lv.3，取得對應的印即可進化",
            }
            .to_string(),
            DIM_PAPER,
        ),
    }
}

/// The anvil's third line: what the bank holds, non-zero entries only,
/// joined by an ideographic space.
fn held_line(shrine: &ShrineSnapshot) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut push = |name: &str, count: usize| {
        if count > 0 {
            parts.push(if count >= 2 {
                format!("{name}×{count}")
            } else {
                name.to_string()
            });
        }
    };
    for (name, count) in ["雷印", "焰印", "風印"].iter().zip(shrine.seals) {
        push(name, usize::from(count));
    }
    for (name, count) in ["龍脈殘卷", "鬼神殘卷", "天照殘卷"]
        .iter()
        .zip(shrine.scrolls)
    {
        push(name, usize::from(count));
    }
    push("鐵砧券", shrine.tickets);
    for (name, count) in [
        ("鋒利", shrine.affixes.keen),
        ("斬破", shrine.affixes.break_),
        ("疾風", shrine.affixes.tempo),
    ] {
        push(name, usize::from(count));
    }
    if parts.is_empty() {
        "尚無印記與殘卷".to_string()
    } else {
        parts.join("　")
    }
}

/// Blit one icon sprite by name, ignoring groups the art directory lacks.
fn put_icon(window: &mut Window, stage: Stage, art: &Art, name: &str, at: Vec2) {
    if let Some(s) = art.icon(name) {
        stage.blit(window, s, at, 1.0);
    }
}
