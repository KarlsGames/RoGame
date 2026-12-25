//! Input buffering (spec §5.1): retain the most recent `INPUT_BUFFER_FRAMES`
//! (~8 frames / 133 ms) of button commands so a press made during hitstun or
//! hitstop fires on the first frame control is restored.

use std::collections::VecDeque;

use jh_core::constants::INPUT_BUFFER_FRAMES;

/// Player actions mapped from the control scheme (spec §1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    /// 輕攻擊 (J / LMB).
    Light,
    /// 重攻擊 / 奧義 (K / RMB).
    Heavy,
    /// 閃避 / 居合墊步 (Shift / Space).
    Dodge,
    /// 彈反 / 架招 (L).
    Parry,
    /// 互動拾取 (F).
    Interact,
    /// 副手 / 切換武器 (Q / E) — swap the active weapon slot.
    Swap,
}

/// A single buffered button press, tagged with the sim frame it occurred on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputEvent {
    /// Simulation frame (monotonic, 60 Hz) the button went down.
    pub frame: u32,
    pub button: Button,
}

/// A fixed-window ring of recent [`InputEvent`]s.
///
/// An event pressed at frame `F` stays consumable while
/// `current_frame - F < INPUT_BUFFER_FRAMES`. Consuming removes exactly one
/// event (oldest-first), so a buffered press fires once.
#[derive(Debug, Clone)]
pub struct InputBuffer {
    events: VecDeque<InputEvent>,
    window_frames: u32,
}

impl Default for InputBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl InputBuffer {
    /// New empty buffer with the spec's 8-frame window.
    #[must_use]
    pub fn new() -> Self {
        Self {
            events: VecDeque::new(),
            window_frames: u32::from(INPUT_BUFFER_FRAMES),
        }
    }

    /// Record a button press at `frame`.
    pub fn push(&mut self, frame: u32, button: Button) {
        self.events.push_back(InputEvent { frame, button });
        self.purge(frame);
    }

    /// True if `button` was pressed within the live window at `current_frame`.
    #[must_use]
    pub fn pressed_within(&self, current_frame: u32, button: Button) -> bool {
        self.events
            .iter()
            .any(|e| e.button == button && self.in_window(e.frame, current_frame))
    }

    /// Consume the oldest in-window press of `button`, returning its frame.
    ///
    /// Returns `None` if the button was not pressed within the window. This is
    /// the "fire on the first available frame" path: the sim calls it once per
    /// frame and acts on `Some`.
    pub fn consume(&mut self, current_frame: u32, button: Button) -> Option<u32> {
        // Drop aged-out events first so the buffer stays bounded as the sim
        // polls every frame.
        self.purge(current_frame);
        // Find the oldest (front-most) in-window event for this button.
        let idx = self
            .events
            .iter()
            .position(|e| e.button == button && self.in_window(e.frame, current_frame))?;
        let event = self.events.remove(idx)?;
        Some(event.frame)
    }

    /// Drop events that have aged out of the window (housekeeping; `push`
    /// already purges, but the sim may call this when no input arrives).
    pub fn purge(&mut self, current_frame: u32) {
        while let Some(front) = self.events.front() {
            if !self.in_window(front.frame, current_frame) {
                self.events.pop_front();
            } else {
                break;
            }
        }
    }

    /// Number of buffered (not yet expired) events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// True when no events are buffered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Clear all buffered events.
    pub fn clear(&mut self) {
        self.events.clear();
    }

    fn in_window(&self, event_frame: u32, current_frame: u32) -> bool {
        // Guard against non-monotonic clocks; an event is live for
        // `window_frames` frames after it was pressed.
        current_frame >= event_frame && current_frame - event_frame < self.window_frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_is_consumable_within_window() {
        let mut buf = InputBuffer::new();
        buf.push(100, Button::Light);
        // elapsed 0..7 -> live (window = 8)
        assert!(buf.pressed_within(100, Button::Light));
        assert!(buf.pressed_within(107, Button::Light));
        assert_eq!(buf.consume(107, Button::Light), Some(100));
        // consumed -> no longer available
        assert!(!buf.pressed_within(107, Button::Light));
        assert_eq!(buf.consume(107, Button::Light), None);
    }

    #[test]
    fn press_expires_after_window() {
        let mut buf = InputBuffer::new();
        buf.push(100, Button::Light);
        // elapsed 8 -> expired (8 frames is the boundary, not inclusive)
        assert!(!buf.pressed_within(108, Button::Light));
        assert_eq!(buf.consume(108, Button::Light), None);
        assert!(buf.is_empty(), "purge on query dropped the stale event");
    }

    #[test]
    fn acceptance_eight_frame_buffer_boundary() {
        // Spec §9: "8 幀 Input Buffer 通過單測". Pin the exact boundary.
        let mut buf = InputBuffer::new();
        buf.push(0, Button::Heavy);
        for elapsed in 0..u32::from(INPUT_BUFFER_FRAMES) {
            assert!(
                buf.pressed_within(elapsed, Button::Heavy),
                "elapsed {elapsed} must be within the {INPUT_BUFFER_FRAMES}-frame window"
            );
        }
        // One frame past the window is dead.
        assert!(!buf.pressed_within(INPUT_BUFFER_FRAMES as u32, Button::Heavy));
    }

    #[test]
    fn buffered_input_survives_hitstop_and_fires_once() {
        // Simulate: press during a 6-frame hitstop, control restores at frame
        // 106, the buffered press must fire on the first available frame.
        let mut buf = InputBuffer::new();
        buf.push(102, Button::Dodge); // pressed mid-hitstop
        // During hitstop the sim does not consume; at frame 106 it does:
        assert_eq!(buf.consume(106, Button::Dodge), Some(102));
        // And it does not fire a second time.
        assert_eq!(buf.consume(107, Button::Dodge), None);
    }

    #[test]
    fn distinct_buttons_do_not_interfere() {
        let mut buf = InputBuffer::new();
        buf.push(50, Button::Light);
        buf.push(51, Button::Parry);
        assert!(buf.pressed_within(52, Button::Light));
        assert!(buf.pressed_within(52, Button::Parry));
        assert_eq!(buf.consume(52, Button::Parry), Some(51));
        assert!(buf.pressed_within(52, Button::Light));
        assert!(!buf.pressed_within(52, Button::Parry));
    }

    #[test]
    fn consume_is_oldest_first() {
        let mut buf = InputBuffer::new();
        buf.push(10, Button::Light);
        buf.push(12, Button::Light);
        // Oldest (frame 10) fires first.
        assert_eq!(buf.consume(13, Button::Light), Some(10));
        assert_eq!(buf.consume(13, Button::Light), Some(12));
        assert_eq!(buf.consume(13, Button::Light), None);
    }

    #[test]
    fn purge_drops_only_stale_events() {
        let mut buf = InputBuffer::new();
        buf.push(0, Button::Light);
        buf.push(9, Button::Heavy);
        buf.purge(10); // window covers frames 3..=9 at current=10 -> frame 0 is stale
        assert!(!buf.pressed_within(10, Button::Light));
        assert!(buf.pressed_within(10, Button::Heavy));
        assert_eq!(buf.len(), 1);
    }
}
