//! Hotkey matching and detection of the user touching their own devices.

use crate::event::{InputEvent, MouseButton};
use crate::keys::Key;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyAction {
    Record,
    PlayPause,
    Panic,
    Overlay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkeys {
    pub record: Key,
    pub play_pause: Key,
    pub panic: Key,
    pub overlay: Key,
}

impl Default for Hotkeys {
    fn default() -> Self {
        let k = |name| Key::from_name(name).expect("default hotkeys are in the key table");
        Hotkeys {
            record: k("F9"),
            play_pause: k("F10"),
            panic: k("F12"),
            overlay: k("F8"),
        }
    }
}

impl Hotkeys {
    pub fn contains(&self, key: Key) -> bool {
        key == self.record || key == self.play_pause || key == self.panic || key == self.overlay
    }

    /// The action for an event. Only the press triggers it.
    pub fn action(&self, event: &InputEvent) -> Option<HotkeyAction> {
        match *event {
            InputEvent::Key { key, down: true } if key == self.panic => Some(HotkeyAction::Panic),
            InputEvent::Key { key, down: true } if key == self.overlay => {
                Some(HotkeyAction::Overlay)
            }
            InputEvent::Key { key, down: true } if key == self.record => Some(HotkeyAction::Record),
            InputEvent::Key { key, down: true } if key == self.play_pause => {
                Some(HotkeyAction::PlayPause)
            }
            _ => None,
        }
    }
}

/// Whether a key is used to type or to move about: letters, digits, Space,
/// Enter, Tab, Backspace, Esc, punctuation, Caps Lock, the arrows and the
/// modifiers. Such a key as a hotkey would act whenever it's typed anywhere.
pub fn is_typing_key(key: Key) -> bool {
    matches!(key.0, 4..=57 | 79..=82 | 100 | 224..=231)
}

/// Pixels of accumulated motion that count as the user moving the mouse, so
/// sensor jitter or a bumped desk doesn't abort a run.
const MOVE_THRESHOLD: i64 = 8;

/// Decides whether physical events mean the user has taken over.
#[derive(Default)]
pub struct ActivityDetector {
    dx: i64,
    dy: i64,
}

impl ActivityDetector {
    /// All the relative motion seen so far.
    pub fn motion(&self) -> (i64, i64) {
        (self.dx, self.dy)
    }

    /// Key and button releases never count: the key that launched a run is
    /// usually released just after it starts. Neither do absolute positions,
    /// because a game recentring its cursor also changes them; relative motion
    /// comes straight from the device.
    pub fn is_activity(&mut self, event: &InputEvent, hotkeys: &Hotkeys) -> bool {
        match *event {
            InputEvent::Key { key, down } => down && !hotkeys.contains(key),
            InputEvent::Button { down, .. } => down,
            InputEvent::Wheel { .. } => true,
            InputEvent::MoveRel { dx, dy } => {
                self.dx += i64::from(dx);
                self.dy += i64::from(dy);
                self.dx.abs() >= MOVE_THRESHOLD || self.dy.abs() >= MOVE_THRESHOLD
            }
            InputEvent::MoveAbs { .. } => false,
        }
    }
}

/// Tracks a pause caused by the user's own input, and decides when it's over:
/// nothing held down, and no input for the idle time.
#[derive(Debug, Default)]
pub struct InputPause {
    last_input_us: u64,
    held_keys: Vec<Key>,
    held_buttons: Vec<MouseButton>,
}

impl InputPause {
    pub fn new(now_us: u64) -> Self {
        InputPause {
            last_input_us: now_us,
            ..Default::default()
        }
    }

    pub fn note(&mut self, event: &InputEvent, at_us: u64) {
        self.last_input_us = self.last_input_us.max(at_us);
        match *event {
            InputEvent::Key { key, down } => {
                self.held_keys.retain(|k| *k != key);
                if down {
                    self.held_keys.push(key);
                }
            }
            InputEvent::Button { button, down } => {
                self.held_buttons.retain(|b| *b != button);
                if down {
                    self.held_buttons.push(button);
                }
            }
            _ => {}
        }
    }

    pub fn idle_for(&self, idle_us: u64, now_us: u64) -> bool {
        self.held_keys.is_empty()
            && self.held_buttons.is_empty()
            && now_us.saturating_sub(self.last_input_us) >= idle_us
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hk() -> Hotkeys {
        Hotkeys {
            record: Key::from_name("F9").unwrap(),
            play_pause: Key::from_name("F10").unwrap(),
            panic: Key::from_name("F12").unwrap(),
            overlay: Key::from_name("F8").unwrap(),
        }
    }

    #[test]
    fn action_fires_on_press_only() {
        let panic = Key::from_name("F12").unwrap();
        assert_eq!(
            hk().action(&InputEvent::Key {
                key: panic,
                down: true
            }),
            Some(HotkeyAction::Panic)
        );
        assert_eq!(
            hk().action(&InputEvent::Key {
                key: panic,
                down: false
            }),
            None
        );
    }

    #[test]
    fn activity_ignores_hotkeys_releases_and_jitter() {
        let mut d = ActivityDetector::default();
        let w = Key::from_name("KeyW").unwrap();
        let f10 = Key::from_name("F10").unwrap();
        assert!(!d.is_activity(
            &InputEvent::Key {
                key: f10,
                down: true
            },
            &hk()
        ));
        assert!(!d.is_activity(
            &InputEvent::Key {
                key: w,
                down: false
            },
            &hk()
        ));
        assert!(!d.is_activity(&InputEvent::MoveRel { dx: 2, dy: 1 }, &hk()));
        assert!(d.is_activity(&InputEvent::MoveRel { dx: 6, dy: 0 }, &hk()));
        assert!(d.is_activity(&InputEvent::Key { key: w, down: true }, &hk()));
    }

    #[test]
    fn cursor_recentring_is_not_activity() {
        let mut d = ActivityDetector::default();
        assert!(!d.is_activity(&InputEvent::MoveAbs { x: 500, y: 500 }, &hk()));
        assert!(!d.is_activity(&InputEvent::MoveAbs { x: 960, y: 540 }, &hk()));
    }

    #[test]
    fn input_pause_waits_for_idle_and_for_everything_released() {
        let w = Key::from_name("KeyW").unwrap();
        let mut p = InputPause::new(1000);
        assert!(!p.idle_for(500, 1400));
        assert!(p.idle_for(500, 1500));
        p.note(&InputEvent::Key { key: w, down: true }, 1600);
        assert!(!p.idle_for(500, 99_000), "a held key keeps it paused");
        p.note(
            &InputEvent::Key {
                key: w,
                down: false,
            },
            99_000,
        );
        assert!(!p.idle_for(500, 99_100));
        assert!(p.idle_for(500, 99_500));
        p.note(
            &InputEvent::Button {
                button: MouseButton::Left,
                down: true,
            },
            100_000,
        );
        assert!(!p.idle_for(500, 200_000));
    }

    #[test]
    fn typing_keys_are_known() {
        for name in [
            "KeyA",
            "Digit0",
            "Space",
            "Escape",
            "Slash",
            "CapsLock",
            "ArrowUp",
            "ShiftLeft",
            "MetaRight",
        ] {
            assert!(is_typing_key(Key::from_name(name).unwrap()), "{name}");
        }
        for name in [
            "F1",
            "F12",
            "F13",
            "F24",
            "Pause",
            "ScrollLock",
            "Insert",
            "Numpad5",
            "PrintScreen",
        ] {
            if let Some(k) = Key::from_name(name) {
                assert!(!is_typing_key(k), "{name}");
            }
        }
    }
}
