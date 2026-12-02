//! Automates (Phase 7C, ADR 0020): programs outside the process that send commands through
//! the native API, and the operator's guard over them.
//!
//! The guard is a function of the state alone, so that a journal replays the same refusals:
//! « Automate » off, or the operator holding the controls ([`AutomationState::held_until_ms`],
//! set and cleared by [`Event`](crate::Event)s that `vma-control` journals), refuse every
//! command of an automate. The wall clock only decides *when* `vma-control` reports that a
//! hold is over.

use serde::{Deserialize, Serialize};

use crate::command::Command;

/// Default length of the operator's hold, in seconds (`phase-7.md` Q10).
pub const DEFAULT_HOLD_SECS: u32 = 30;
/// Range of the hold, in seconds.
pub const MIN_HOLD_SECS: u32 = 1;
pub const MAX_HOLD_SECS: u32 = 600;
/// Longest name of an automate, in characters.
pub const MAX_AUTOMATE_NAME_CHARS: usize = 64;
/// Automates connected at once.
pub const MAX_AUTOMATES: usize = 16;

/// An automate's connection, numbered by the API (unique within a session).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AutomateId(pub u32);

impl std::fmt::Display for AutomateId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "automate {}", self.0)
    }
}

/// A connected automate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomateState {
    pub id: AutomateId,
    /// As it introduced itself.
    pub name: String,
    /// When it connected: UTC wall clock, milliseconds since 1970 (for display only).
    pub since_ms: u64,
}

/// The « Automate » button and the operator's hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationState {
    /// The button: off at every start (ADR 0020, question C), never in a project.
    pub enabled: bool,
    /// How long an operator's switching gesture keeps the automates off.
    pub hold_secs: u32,
    /// The operator holds the controls until then (UTC wall clock, milliseconds since 1970):
    /// the automates' commands are refused. `None`: no hold.
    pub held_until_ms: Option<u64>,
    /// In connection order.
    pub automates: Vec<AutomateState>,
}

impl Default for AutomationState {
    fn default() -> Self {
        Self {
            enabled: false,
            hold_secs: DEFAULT_HOLD_SECS,
            held_until_ms: None,
            automates: Vec::new(),
        }
    }
}

impl AutomationState {
    pub fn automate(&self, id: AutomateId) -> Option<&AutomateState> {
        self.automates.iter().find(|a| a.id == id)
    }

    /// Seconds left of the hold at `now_ms` (rounded up), 0 when there is none.
    pub fn hold_left_secs(&self, now_ms: u64) -> u64 {
        self.held_until_ms
            .map_or(0, |until| until.saturating_sub(now_ms).div_ceil(1000))
    }
}

/// Whether `command` is a switching gesture: from the operator, it starts a hold (ADR 0020,
/// question A). Faders, settings and set-up do not.
pub fn is_switching(command: &Command) -> bool {
    matches!(
        command,
        Command::SetPreview { .. }
            | Command::PreviewNext
            | Command::PreviewPrevious
            | Command::Cut
            | Command::CutDirect { .. }
            | Command::Transition { .. }
            | Command::QuickPlay { .. }
            | Command::SetFader { .. }
            | Command::Mix { .. }
            | Command::FadeToBlack
            | Command::OverlayIn { .. }
            | Command::OverlayOut { .. }
            | Command::OverlayOff { .. }
            | Command::OverlayToggle { .. }
            | Command::OverlayAllOff
            | Command::ReplayPlayEvent { .. }
            | Command::ReplayPlay
            | Command::ReplayAuto { .. }
    )
}

/// Whether only the operator (never an automate) may send `command`: the guard itself and
/// the automates' comings and goings.
pub fn is_operator_only(command: &Command) -> bool {
    matches!(
        command,
        Command::SetAutomation { .. }
            | Command::SetAutomationHold { .. }
            | Command::SetShortcuts { .. }
            | Command::AutomateJoined { .. }
            | Command::AutomateLeft { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_left_is_rounded_up() {
        let mut a = AutomationState::default();
        assert_eq!(a.hold_left_secs(5_000), 0);
        a.held_until_ms = Some(10_000);
        assert_eq!(a.hold_left_secs(0), 10);
        assert_eq!(a.hold_left_secs(9_001), 1);
        assert_eq!(a.hold_left_secs(9_999), 1);
        assert_eq!(a.hold_left_secs(10_000), 0);
        assert_eq!(a.hold_left_secs(20_000), 0);
    }

    #[test]
    fn faders_and_settings_are_not_switching() {
        assert!(is_switching(&Command::Cut));
        assert!(is_switching(&Command::SetFader { value: 10 }));
        assert!(!is_switching(&Command::SetBusMute {
            bus: vma_core::AudioBus::Master,
            mute: true
        }));
        assert!(!is_switching(&Command::SetAutomation { enabled: true }));
    }
}
