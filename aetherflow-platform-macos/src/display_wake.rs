//! Whether a crossing can place the cursor, or must hand control back.
//!
//! `CGDisplay::active_displays` leaves out a display whose panel is asleep,
//! so a crossing onto a sleeping Mac used to fail with no displays and the
//! host kept the pointer. Online displays include that sleeping panel.

use std::time::Duration;

/// How long to wait for a sleeping display to become drawable after a
/// crossing. A machine with no display at all gives up immediately.
pub const DISPLAY_WAKE_BUDGET: Duration = Duration::from_millis(2_000);

/// Gap between checks while waiting for the panel to come back.
pub const DISPLAY_WAKE_POLL: Duration = Duration::from_millis(50);

/// What to do with one crossing, given the displays visible right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryDisplayDecision {
    /// At least one display is awake. Place the cursor.
    Place,
    /// A display is connected but not drawable yet. Wake it and check again.
    WakeAndWait,
    /// Nothing to place on, or the wait is over. Hand control back.
    ReturnControl,
}

/// `active` counts drawable displays. Asleep ones are not in it.
/// `online` includes sleeping displays that are still connected.
/// `elapsed` is how long this crossing has already waited.
pub fn entry_display_decision(
    active: usize,
    online: usize,
    elapsed: Duration,
    budget: Duration,
) -> EntryDisplayDecision {
    if active > 0 {
        EntryDisplayDecision::Place
    } else if online > 0 && elapsed < budget {
        EntryDisplayDecision::WakeAndWait
    } else {
        EntryDisplayDecision::ReturnControl
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_awake_display_places_even_if_the_budget_is_spent() {
        assert_eq!(
            entry_display_decision(1, 1, DISPLAY_WAKE_BUDGET, DISPLAY_WAKE_BUDGET),
            EntryDisplayDecision::Place
        );
    }

    #[test]
    fn a_sleeping_display_waits_then_hands_control_back() {
        let budget = DISPLAY_WAKE_BUDGET;
        assert_eq!(
            entry_display_decision(0, 1, Duration::ZERO, budget),
            EntryDisplayDecision::WakeAndWait
        );
        assert_eq!(
            entry_display_decision(0, 1, budget - Duration::from_millis(1), budget),
            EntryDisplayDecision::WakeAndWait
        );
        assert_eq!(
            entry_display_decision(0, 1, budget, budget),
            EntryDisplayDecision::ReturnControl
        );
    }

    #[test]
    fn no_display_hands_control_back_immediately() {
        assert_eq!(
            entry_display_decision(0, 0, Duration::ZERO, DISPLAY_WAKE_BUDGET),
            EntryDisplayDecision::ReturnControl
        );
    }
}
