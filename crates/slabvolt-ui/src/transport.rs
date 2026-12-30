//! Transport keyboard shortcuts (#197): `Space` Play/Pause and `.` Step.
//!
//! Both are bare keys, ignored while a text field has keyboard focus and on
//! auto-repeat, so holding `Space` does not flicker between Play and Pause.

use egui::{Key, Modifiers};

/// What a transport shortcut asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportAction {
    /// `Space`: play when paused, pause when playing.
    TogglePlay,
    /// `.`: advance one step while paused (ignored while playing).
    Step,
}

/// One key press from this frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct KeyPress {
    pub key: Key,
    pub modifiers: Modifiers,
    /// Auto-repeat from a held key.
    pub repeat: bool,
}

/// Bare keys and key combinations the app and editor already bind (#178):
/// `R` / `Shift+R` rotate, `W` wire, `L` label, `Delete` / `Backspace`,
/// `Esc`, `` ` `` console, `F3` serial find, and the `Ctrl`/`Cmd` file and
/// undo keys. The transport keys must not be in this list.
#[cfg(test)]
pub(crate) const EXISTING_BINDINGS: &[Key] = &[
    Key::R,
    Key::W,
    Key::L,
    Key::S,
    Key::N,
    Key::O,
    Key::Z,
    Key::Y,
    Key::D,
    Key::Delete,
    Key::Backspace,
    Key::Escape,
    Key::Backtick,
    Key::F3,
    Key::Enter,
];

/// The transport action for `press`, or `None` when `typing` (a text field
/// has focus), the key repeats, a modifier is held, or the key is not a
/// transport key.
#[must_use]
pub(crate) fn transport_action(press: KeyPress, typing: bool) -> Option<TransportAction> {
    if typing || press.repeat || press.modifiers.any() {
        return None;
    }
    match press.key {
        Key::Space => Some(TransportAction::TogglePlay),
        Key::Period => Some(TransportAction::Step),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use egui::{Key, Modifiers};

    use super::*;

    fn press(key: Key, modifiers: Modifiers) -> KeyPress {
        KeyPress {
            key,
            modifiers,
            repeat: false,
        }
    }

    #[test]
    fn space_toggles_play_and_period_steps_when_not_typing() {
        assert_eq!(
            transport_action(press(Key::Space, Modifiers::NONE), false),
            Some(TransportAction::TogglePlay)
        );
        assert_eq!(
            transport_action(press(Key::Period, Modifiers::NONE), false),
            Some(TransportAction::Step)
        );
    }

    #[test]
    fn shortcuts_are_ignored_while_typing_in_a_text_field() {
        assert_eq!(transport_action(press(Key::Space, Modifiers::NONE), true), None);
        assert_eq!(transport_action(press(Key::Period, Modifiers::NONE), true), None);
    }

    #[test]
    fn held_keys_and_modified_keys_do_not_fire() {
        let held = KeyPress {
            repeat: true,
            ..press(Key::Space, Modifiers::NONE)
        };
        assert_eq!(transport_action(held, false), None);
        for m in [Modifiers::COMMAND, Modifiers::CTRL, Modifiers::SHIFT, Modifiers::ALT] {
            assert_eq!(transport_action(press(Key::Space, m), false), None, "{m:?}");
            assert_eq!(transport_action(press(Key::Period, m), false), None, "{m:?}");
        }
    }

    #[test]
    fn transport_keys_collide_with_no_existing_binding() {
        for bound in EXISTING_BINDINGS {
            for key in [Key::Space, Key::Period] {
                assert_ne!(*bound, key, "{key:?} is already bound");
            }
        }
        // R rotates the selection in the editor, so Reset gets no R shortcut.
        assert_eq!(transport_action(press(Key::R, Modifiers::NONE), false), None);
        assert_eq!(transport_action(press(Key::S, Modifiers::NONE), false), None);
    }
}
