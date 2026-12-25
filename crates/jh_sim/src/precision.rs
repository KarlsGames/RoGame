use super::{Action, Combatant, EventKind, Side, Sim, SimEvent, push_event};

const WINDOW: u16 = 8;
const DURATION: u16 = 60;

/// Call only after the attack's real hit test, including height and timing.
pub(super) fn evaded(target: &Combatant, remaining: &mut u16, events: &mut Vec<SimEvent>) -> bool {
    if !target.fighter.is_invulnerable() {
        return false;
    }
    if target.side == Side::Player
        && *remaining == 0
        && matches!(target.fighter.action, Action::Dodge { elapsed } if elapsed < WINDOW)
    {
        *remaining = DURATION;
        push_event(events, EventKind::FaultTime, target.body.pos_xy);
    }
    true
}

impl Sim {
    // The contact tick (60) completes normally. Then advance the enemy
    // clock once every four ticks, including projectile and hazard timers.
    pub(super) fn enemy_tick_paused(&self) -> bool {
        self.precision_frames % 4 != 0
    }
}
