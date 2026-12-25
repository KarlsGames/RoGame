//! Combo tracking (spec §5.3): a running hit counter that escalates the
//! soul-fire / koban [`ComboGrade`] multiplier and drops when the player stops
//! connecting.

use jh_core::model::ComboGrade;

/// Frames without a connecting hit before the combo drops. Design value.
pub const COMBO_TIMEOUT_FRAMES: u32 = 90;

/// Tracks the current combo and derives its [`ComboGrade`].
#[derive(Debug, Clone)]
pub struct ComboTracker {
    hits: u32,
    last_hit_frame: u32,
    timeout_frames: u32,
}

impl Default for ComboTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ComboTracker {
    /// New tracker at zero hits.
    #[must_use]
    pub fn new() -> Self {
        Self {
            hits: 0,
            last_hit_frame: 0,
            timeout_frames: COMBO_TIMEOUT_FRAMES,
        }
    }

    /// Current combo grade from the hit count.
    #[must_use]
    pub const fn grade(&self) -> ComboGrade {
        ComboGrade::from_hits(self.hits)
    }

    /// Current consecutive hit count.
    #[must_use]
    pub const fn hits(&self) -> u32 {
        self.hits
    }

    /// Register a connecting hit at `frame`; returns the new grade.
    pub fn register_hit(&mut self, frame: u32) -> ComboGrade {
        self.hits = self.hits.saturating_add(1);
        self.last_hit_frame = frame;
        self.grade()
    }

    /// Advance to `frame`, dropping the combo if it has timed out.
    pub fn tick(&mut self, frame: u32) {
        if self.hits > 0 && frame.saturating_sub(self.last_hit_frame) >= self.timeout_frames {
            self.hits = 0;
        }
    }

    /// Force-reset the combo (e.g. the player took a hit).
    pub fn reset(&mut self) {
        self.hits = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grade_escalates_with_hits() {
        let mut t = ComboTracker::new();
        assert_eq!(t.grade(), ComboGrade::Bing);
        for frame in 0..5 {
            t.register_hit(frame);
        }
        assert_eq!(t.hits(), 5);
        assert_eq!(t.grade(), ComboGrade::Yi);
        for frame in 5..10 {
            t.register_hit(frame);
        }
        assert_eq!(t.grade(), ComboGrade::Jia);
    }

    #[test]
    fn combo_times_out_without_hits() {
        let mut t = ComboTracker::new();
        t.register_hit(0);
        t.register_hit(1);
        assert_eq!(t.hits(), 2);
        // Within the timeout window the combo persists.
        t.tick(50);
        assert_eq!(t.hits(), 2);
        // Past the timeout it drops.
        t.tick(COMBO_TIMEOUT_FRAMES + 1);
        assert_eq!(t.hits(), 0);
        assert_eq!(t.grade(), ComboGrade::Bing);
    }

    #[test]
    fn reset_clears_the_combo() {
        let mut t = ComboTracker::new();
        for frame in 0..20 {
            t.register_hit(frame);
        }
        assert!(t.grade() > ComboGrade::Bing);
        t.reset();
        assert_eq!(t.hits(), 0);
        assert_eq!(t.grade(), ComboGrade::Bing);
    }
}
