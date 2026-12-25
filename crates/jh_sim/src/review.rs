use super::Sim;

pub const RUN_WAVE_COUNT: usize = 13;
const LOW_DAMAGE: u32 = 8;
const MEDIUM_DAMAGE_MIN: u32 = LOW_DAMAGE + 1;
const MEDIUM_DAMAGE: u32 = 24;
const BASE_TIME_TICKS: u32 = 180;
const TIME_TICKS_PER_ENEMY: u32 = 150;
const PARTIAL_TIME_FACTOR: u32 = 2;
const HIGH_COMBO_PER_ENEMY: u32 = 2;
const PURE_SCORE: u32 = 8;
const PLATINUM_SCORE: u32 = 7;
const GOLD_SCORE: u32 = 6;
const STEEL_SCORE: u32 = 4;
const BRONZE_SCORE: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Medal {
    #[default]
    Gravel,
    Bronze,
    Steel,
    Gold,
    Platinum,
    Pure,
}

impl Medal {
    const ALL: [Self; 6] = [
        Self::Gravel,
        Self::Bronze,
        Self::Steel,
        Self::Gold,
        Self::Platinum,
        Self::Pure,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Gravel => "礫岩",
            Self::Bronze => "青銅",
            Self::Steel => "精鋼",
            Self::Gold => "黃金",
            Self::Platinum => "白金",
            Self::Pure => "純白金",
        }
    }

    pub fn from_index(index: u8) -> Option<Self> {
        Self::ALL.get(usize::from(index)).copied()
    }

    pub const fn index(self) -> u8 {
        self as u8
    }
}

/// Per-room results, retained while choosing cards and on the final screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaveReview {
    pub max_combo: u32,
    pub damage_taken: u32,
    pub continuations: u32,
    pub ticks: u32,
    pub enemies: u32,
    pub scenery_hits: u32,
    pub broken: u32,
}

impl WaveReview {
    /// Damage bands avoid rewarding weapons just for doing more hits per kill.
    pub fn grade(&self) -> &'static str {
        match self.damage_taken {
            0 => "無傷",
            1..=LOW_DAMAGE => "上",
            MEDIUM_DAMAGE_MIN..=MEDIUM_DAMAGE => "中",
            _ => "苦戰",
        }
    }

    pub fn medal(&self) -> Medal {
        let damage = match self.damage_taken {
            0 => 3,
            1..=LOW_DAMAGE => 2,
            MEDIUM_DAMAGE_MIN..=MEDIUM_DAMAGE => 1,
            _ => 0,
        };
        let target_ticks =
            BASE_TIME_TICKS.saturating_add(TIME_TICKS_PER_ENEMY.saturating_mul(self.enemies));
        let time = u32::from(self.ticks <= target_ticks)
            + u32::from(self.ticks <= target_ticks.saturating_mul(PARTIAL_TIME_FACTOR));
        let combo = u32::from(self.max_combo >= self.enemies)
            + u32::from(self.max_combo >= self.enemies.saturating_mul(HIGH_COMBO_PER_ENEMY));
        match damage + time + combo + u32::from(self.scenery_hits > 0) {
            PURE_SCORE => Medal::Pure,
            PLATINUM_SCORE => Medal::Platinum,
            GOLD_SCORE => Medal::Gold,
            STEEL_SCORE..GOLD_SCORE => Medal::Steel,
            BRONZE_SCORE..STEEL_SCORE => Medal::Bronze,
            _ => Medal::Gravel,
        }
    }

    pub fn hint(&self) -> &'static str {
        if self.damage_taken > 0 {
            "等敵人出招快碰到你時再閃避，趁敵人減速回身反擊"
        } else if self.continuations == 0 {
            "打刀第二擊命中後側閃，再按 J 接第三刀突進"
        } else {
            "閃避中按 Q 或 E 預約換武，收身後用新武器起手"
        }
    }
}

impl Sim {
    pub fn wave_review(&self) -> WaveReview {
        WaveReview {
            damage_taken: self.player().map_or(0, |p| p.wave_damage),
            ..self.review
        }
    }

    pub fn run_medals(&self) -> &[Option<Medal>; RUN_WAVE_COUNT] {
        &self.run_medals
    }

    pub(super) fn record_wave_medal(&mut self) {
        if !self.player().is_some_and(|p| p.is_alive()) {
            return;
        }
        let start = self.content.acts[..self.wave.act_index]
            .iter()
            .map(|act| act.waves.len())
            .sum::<usize>();
        let index = start + self.wave.wave_index;
        if self.run_medals[index].is_some() {
            return;
        }
        let medal = self.wave_review().medal();
        self.run_medals[index] = Some(medal);
        self.medal = Some(medal);
        if self.wave.wave_index + 1 == self.wave.act_wave_count(&self.content) {
            let medals = &self.run_medals[start..=index];
            if medals.iter().all(Option::is_some) {
                let sum: usize = medals
                    .iter()
                    .flatten()
                    .map(|m| usize::from(m.index()))
                    .sum();
                self.act_medal = Some(Medal::ALL[(sum + medals.len() / 2) / medals.len()]);
            }
        }
    }

    pub(super) fn start_next_wave(&mut self) {
        self.wave_delay = 0;
        self.review = WaveReview::default();
        self.combo.reset();
        self.saved_light = false;
        self.resumed_light = false;
        self.light_chain = 0;
        self.light_swing_end = 0;
        self.third_light_dash = false;
        self.precision_frames = 0;
        if let Some(player) = self.player_mut() {
            player.wave_damage = 0;
        }
    }
}
