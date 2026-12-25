//! Out-of-combat economy (spec §5.3): 魂火 soul-fire + 小判 koban currency,
//! the combo-grade drop multiplier, and special-item collection.
//!
//! Currency is *banked on pickup*, not on death: a slain yokai drops physical
//! [`crate::entity::Drop`] entities that magnetise to the player
//! ([`jh_core::constants::MAGNET_RADIUS_PX`]); the sim banks them on contact.

use jh_core::model::{ComboGrade, DropKind, DropTable};

use crate::entity::DropPayload;

/// Scales a drop value by the combo multiplier, saturating at `u16::MAX`.
fn scale_u16(base: u16, mult: f32) -> u16 {
    let scaled = (base as f32 * mult).round();
    // Clamp into u16 without `as` truncation surprises.
    if scaled <= 0.0 {
        0
    } else if scaled >= u16::MAX as f32 {
        u16::MAX
    } else {
        scaled as u16
    }
}

/// Banked currency + collected items for the current run.
#[derive(Debug, Clone, Default)]
pub struct Economy {
    /// 魂火 soul-fire banked.
    pub soulfire: u32,
    /// 小判 koban banked.
    pub koban: u32,
    /// Special items collected (seals, scrolls, onigiri, anvil tickets, orbs).
    pub items: Vec<DropKind>,
}

impl Economy {
    /// New, empty economy.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Expand an enemy's drop table into payloads, scaling currency by the
    /// live combo grade multiplier (spec §5.3). Deterministic — drop tables are
    /// fixed values, not probabilistic — so a seed replays identically.
    ///
    /// Writes into `out` (a caller-owned reusable buffer) to honour the §8.1
    /// "no per-frame allocation" rule; enemy deaths are event-driven, not a
    /// hot path, but the buffer keeps the pattern uniform.
    pub fn roll_drops(table: &DropTable, grade: ComboGrade, out: &mut Vec<DropPayload>) {
        let mult = grade.multiplier();
        if table.koban > 0 {
            out.push(DropPayload::Koban(scale_u16(table.koban, mult)));
        }
        if table.soulfire > 0 {
            out.push(DropPayload::Soulfire(scale_u16(table.soulfire, mult)));
        }
        for kind in &table.special {
            out.push(DropPayload::Item(kind.clone()));
        }
    }

    /// Bank a collected drop payload. Returns `(soulfire, koban)` added.
    pub fn bank(&mut self, payload: &DropPayload) -> (u32, u32) {
        match payload {
            DropPayload::Koban(n) => {
                let v = u32::from(*n);
                self.koban += v;
                (0, v)
            }
            DropPayload::Soulfire(n) => {
                let v = u32::from(*n);
                self.soulfire += v;
                (v, 0)
            }
            DropPayload::Item(kind) => {
                self.items.push(kind.clone());
                (0, 0)
            }
            // The golden fire heals on pickup (step_drops); banking banks nothing.
            DropPayload::GoldenFire => (0, 0),
        }
    }
}
