//! First-launch onboarding state and quick-start guidance for the 0.2 editor (E7).
//!
//! Pure Rust (compiles without `gui`): holds the welcome/onboarding visibility
//! state, quick-start checklist steps, and user actions returned by the panel.

use super::examples::ExampleEntry;

/// One step in the editor's four-step quick-start checklist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuickStartStep {
    /// 1-based step number.
    pub number: u8,
    /// Short action title (sentence case).
    pub title: &'static str,
    /// Concise hint naming the control or shortcut.
    pub hint: &'static str,
}

/// The four quick-start steps shown in the welcome panel.
pub const QUICK_START_STEPS: [QuickStartStep; 4] = [
    QuickStartStep {
        number: 1,
        title: "Place parts",
        hint: "Open Parts and click the canvas to drop a supply, passives, or ICs (R rotates).",
    },
    QuickStartStep {
        number: 2,
        title: "Wire pins",
        hint: "Click one pin, then another to draw an orthogonal wire, or press L to place a net label.",
    },
    QuickStartStep {
        number: 3,
        title: "Edit values",
        hint: "Select any component to change resistance, voltage, or stock variant in the Inspector.",
    },
    QuickStartStep {
        number: 4,
        title: "Check and simulate",
        hint: "Watch live voltages and currents update as you edit, and clear any Checks findings.",
    },
];

/// Action chosen from the onboarding welcome panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingAction {
    /// No action taken this frame.
    None,
    /// Start a new blank schematic with the Parts palette open.
    NewBlankCircuit,
    /// Open one of the five bundled editor example circuits (copy-on-first-edit).
    OpenExample(&'static ExampleEntry),
    /// Open an existing `.circuit.toml` file from disk.
    OpenCircuitFile,
    /// Close the welcome panel, optionally persisting "do not show on startup".
    Dismiss {
        /// When `true`, save `onboarding_dismissed = true` in preferences.
        dont_show_again: bool,
    },
}

/// Visibility and preference state for the first-launch onboarding panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingState {
    /// Whether the onboarding panel is currently visible.
    pub open: bool,
    /// Whether the user asked not to show onboarding automatically on startup.
    pub dismissed: bool,
    /// Checkbox mirror: "Show on startup" (`!dismissed`).
    pub show_on_startup: bool,
}

impl OnboardingState {
    /// Create onboarding state from the persisted `onboarding_dismissed` preference.
    pub fn from_pref(onboarding_dismissed: bool) -> Self {
        Self {
            open: !onboarding_dismissed,
            dismissed: onboarding_dismissed,
            show_on_startup: !onboarding_dismissed,
        }
    }

    /// Reopen the onboarding panel from the toolbar or menu.
    pub fn reopen(&mut self) {
        self.open = true;
    }

    /// Dismiss the onboarding panel; if `dont_show_again` is true, also mark it dismissed.
    pub fn dismiss(&mut self, dont_show_again: bool) {
        self.open = false;
        // The checkbox is the source of truth, so re-enabling it from a
        // reopened panel brings the welcome back on the next startup.
        self.dismissed = dont_show_again;
        self.show_on_startup = !dont_show_again;
    }

    /// Close the panel after the user launches a circuit (preserving `show_on_startup`).
    pub fn close_on_launch(&mut self) {
        self.open = false;
        self.dismissed = !self.show_on_startup;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_on_first_launch_when_not_dismissed() {
        let state = OnboardingState::from_pref(false);
        assert!(state.open, "first launch should show onboarding");
        assert!(!state.dismissed);
        assert!(state.show_on_startup);
    }

    #[test]
    fn stays_closed_when_dismissed_in_prefs() {
        let state = OnboardingState::from_pref(true);
        assert!(!state.open);
        assert!(state.dismissed);
        assert!(!state.show_on_startup);
    }

    #[test]
    fn dismiss_without_persist_closes_panel_only() {
        let mut state = OnboardingState::from_pref(false);
        state.dismiss(false);
        assert!(!state.open);
        assert!(!state.dismissed);
        assert!(state.show_on_startup);
    }

    #[test]
    fn dismiss_with_persist_marks_dismissed() {
        let mut state = OnboardingState::from_pref(false);
        state.dismiss(true);
        assert!(!state.open);
        assert!(state.dismissed);
        assert!(!state.show_on_startup);
    }

    #[test]
    fn reopen_shows_panel_without_resetting_pref() {
        let mut state = OnboardingState::from_pref(true);
        state.reopen();
        assert!(state.open);
        assert!(state.dismissed);
        assert!(!state.show_on_startup);
    }

    #[test]
    fn close_on_launch_respects_show_on_startup_checkbox() {
        let mut state = OnboardingState::from_pref(false);
        state.show_on_startup = false;
        state.close_on_launch();
        assert!(!state.open);
        assert!(state.dismissed);
    }

    #[test]
    fn quick_start_has_four_ordered_steps() {
        assert_eq!(QUICK_START_STEPS.len(), 4);
        for (i, step) in QUICK_START_STEPS.iter().enumerate() {
            assert_eq!(step.number as usize, i + 1);
            assert!(!step.title.is_empty());
            assert!(!step.hint.is_empty());
        }
    }

    #[test]
    fn dismiss_after_reenable_shows_on_next_startup() {
        let mut state = OnboardingState::from_pref(true);
        state.reopen();
        state.show_on_startup = true;
        state.dismiss(!state.show_on_startup);
        assert!(!state.open);
        assert!(!state.dismissed, "re-checking show on startup must persist");
        assert!(state.show_on_startup);
    }
}
