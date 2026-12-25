//! Wave director (spec §1, §6): drives the three-act run
//! 外郭木橋 → 城下町焰巷 → 天守修羅壇, resolving each wave's `WaveSpawn`
//! enemy ids into `GameContent::enemies` indices for the sim to instantiate.
//!
//! The director owns only *progression* state (which act/wave, whether the
//! current room has been spawned); the sim owns the enemy entities and decides
//! when a room is clear.

use jh_core::model::GameContent;

/// Result of clearing the current room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaveOutcome {
    /// Another wave remains in the current act.
    NextWave,
    /// The act is cleared; advanced to the next act's first wave.
    NextAct,
    /// Every act is cleared — the run is complete (victory).
    RunComplete,
}

/// Tracks act/wave progression and resolves spawns.
#[derive(Debug, Clone, PartialEq)]
pub struct WaveDirector {
    /// Current act index into `GameContent::acts`.
    pub act_index: usize,
    /// Current wave index within the act.
    pub wave_index: usize,
    /// Whether the current room's enemies have been spawned.
    spawned: bool,
}

impl Default for WaveDirector {
    fn default() -> Self {
        Self::new()
    }
}

impl WaveDirector {
    /// New director at act 0, wave 0, nothing spawned.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            act_index: 0,
            wave_index: 0,
            spawned: false,
        }
    }

    /// True when the current room has been spawned (and must be cleared).
    #[must_use]
    pub const fn is_spawned(&self) -> bool {
        self.spawned
    }

    /// Mark the current room as spawned (call after instantiating its enemies).
    pub fn mark_spawned(&mut self) {
        self.spawned = true;
    }

    /// The number of waves in the current act.
    #[must_use]
    pub fn act_wave_count(&self, content: &GameContent) -> usize {
        content
            .acts
            .get(self.act_index)
            .map_or(0, |act| act.waves.len())
    }

    /// True when the current room is the last room of the last act — the run
    /// ends here, so no forging shrine opens after it (spec §5.3).
    #[must_use]
    pub fn is_final_room(&self, content: &GameContent) -> bool {
        self.wave_index + 1 >= self.act_wave_count(content)
            && self.act_index + 1 >= content.acts.len()
    }

    /// Resolve the current room's spawns into `(enemy_index, count)` pairs.
    ///
    /// Unknown enemy ids are skipped (content validation already rejects them at
    /// load; this is defence in depth for hand-edited RON). Allocates a small
    /// `Vec`, but only once per room start — never a per-frame hot path.
    #[must_use]
    pub fn current_spawns(&self, content: &GameContent) -> Vec<(usize, u16)> {
        let Some(act) = content.acts.get(self.act_index) else {
            return Vec::new();
        };
        let Some(wave) = act.waves.get(self.wave_index) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(wave.spawns.len());
        for spawn in &wave.spawns {
            if let Some(idx) = content.enemies.iter().position(|e| e.id == spawn.enemy_id) {
                out.push((idx, spawn.count));
            }
        }
        out
    }

    /// Advance to the next room after the current one is cleared.
    ///
    /// Returns [`WaveOutcome::RunComplete`] when the final act's final wave has
    /// been cleared. Otherwise moves to the next wave (or next act) and resets
    /// the spawned flag so the sim re-spawns on the following tick.
    pub fn advance(&mut self, content: &GameContent) -> WaveOutcome {
        self.spawned = false;
        if self.wave_index + 1 < self.act_wave_count(content) {
            self.wave_index += 1;
            return WaveOutcome::NextWave;
        }
        // Act cleared: try the next act.
        if self.act_index + 1 < content.acts.len() {
            self.act_index += 1;
            self.wave_index = 0;
            return WaveOutcome::NextAct;
        }
        WaveOutcome::RunComplete
    }
}
