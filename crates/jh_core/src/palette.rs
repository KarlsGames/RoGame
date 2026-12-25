//! Sengoku palette (spec §2.2). Pure data — no renderer dependency.
//!
//! Colors are stored as sRGB bytes; renderers convert to their own space
//! (e.g. GPUI `Hsla`) at draw time via [`Rgb8::to_rgb01`].

/// An 8-bit-per-channel sRGB color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb8(pub u8, pub u8, pub u8);

impl Rgb8 {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self(r, g, b)
    }

    /// Parse from a `0xRRGGBB` literal.
    pub const fn from_hex(hex: u32) -> Self {
        Self(
            ((hex >> 16) & 0xFF) as u8,
            ((hex >> 8) & 0xFF) as u8,
            (hex & 0xFF) as u8,
        )
    }

    /// Pack back to a `0xRRGGBB` literal.
    pub const fn to_hex(self) -> u32 {
        ((self.0 as u32) << 16) | ((self.1 as u32) << 8) | (self.2 as u32)
    }

    /// sRGB components normalized to `0.0..=1.0`.
    pub const fn to_rgb01(self) -> [f32; 3] {
        [
            self.0 as f32 / 255.0,
            self.1 as f32 / 255.0,
            self.2 as f32 / 255.0,
        ]
    }
}

/// The named Sengoku palette (spec §2.2).
pub mod sengoku {
    use super::Rgb8;

    /// 暮靛墨 `#1D2233` — distant mountains, sky shadow, UI panel base.
    pub const DUSK_INK: Rgb8 = Rgb8::from_hex(0x1D2233);
    /// 濡檜木 `#5A4030` — rain-wet cypress bridge floor, railings, pillars.
    pub const WET_CYPRESS: Rgb8 = Rgb8::from_hex(0x5A4030);
    /// 提燈琥珀 `#F2A649` — lantern glow core, ground reflection, coin pickup.
    pub const LANTERN_AMBER: Rgb8 = Rgb8::from_hex(0xF2A649);
    /// 緋朱漆 `#C92A2A` — slash arcs, red oni, enemy red-flash telegraph, blood.
    pub const VERMILION: Rgb8 = Rgb8::from_hex(0xC92A2A);
    /// 素白紙 `#F8F4E8` — hitstop highlight arc, 2-frame hit silhouette, moon.
    pub const PAPER_WHITE: Rgb8 = Rgb8::from_hex(0xF8F4E8);
    /// 雷蒼 `#63B3ED` — thunder weapon tier / particle accent.
    pub const THUNDER_BLUE: Rgb8 = Rgb8::from_hex(0x63B3ED);
    /// 翠嵐 `#4FD1C5` — jade/wind weapon tier accent.
    pub const JADE_STORM: Rgb8 = Rgb8::from_hex(0x4FD1C5);
    /// 紫電 `#9F7AEA` — purple-lightning / void weapon tier accent.
    pub const VOID_PURPLE: Rgb8 = Rgb8::from_hex(0x9F7AEA);
    /// 日輪金 `#F6C453` — sunfire weapon tier accent.
    pub const SUN_GOLD: Rgb8 = Rgb8::from_hex(0xF6C453);
}

#[cfg(test)]
mod tests {
    use super::{Rgb8, sengoku};

    #[test]
    fn hex_roundtrip() {
        let c = Rgb8::from_hex(0x1D2233);
        assert_eq!(c, Rgb8::new(0x1D, 0x22, 0x33));
        assert_eq!(c.to_hex(), 0x1D2233);
    }

    #[test]
    fn palette_values_match_spec() {
        assert_eq!(sengoku::DUSK_INK.to_hex(), 0x1D2233);
        assert_eq!(sengoku::WET_CYPRESS.to_hex(), 0x5A4030);
        assert_eq!(sengoku::LANTERN_AMBER.to_hex(), 0xF2A649);
        assert_eq!(sengoku::VERMILION.to_hex(), 0xC92A2A);
        assert_eq!(sengoku::PAPER_WHITE.to_hex(), 0xF8F4E8);
    }

    #[test]
    fn rgb01_in_range() {
        let c = Rgb8::from_hex(0xF8F4E8);
        let [r, g, b] = c.to_rgb01();
        for v in [r, g, b] {
            assert!((0.0..=1.0).contains(&v));
        }
    }
}
