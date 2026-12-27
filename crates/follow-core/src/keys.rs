//! Canonical physical key IDs. A [`Key`] is a USB HID usage code, which makes
//! recordings independent of OS and keyboard layout. On disk keys use their
//! W3C `code` name ("KeyW", "ControlLeft") so files stay readable.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(pub u16);

/// One row of the key table.
#[derive(Clone, Copy, Debug)]
pub struct KeyInfo {
    pub name: &'static str,
    pub hid: u16,
    /// Linux `KEY_*` code.
    pub evdev: u16,
    /// Windows set-1 scancode.
    pub scan: u16,
    /// Windows "extended" (E0-prefixed) flag.
    pub ext: bool,
}

macro_rules! keys {
    ($(($name:literal, $hid:literal, $evdev:literal, $scan:literal, $ext:literal)),* $(,)?) => {
        pub const KEYS: &[KeyInfo] = &[
            $(KeyInfo { name: $name, hid: $hid, evdev: $evdev, scan: $scan, ext: $ext }),*
        ];
    };
}

keys![
    ("KeyA", 4, 30, 0x1E, false),
    ("KeyB", 5, 48, 0x30, false),
    ("KeyC", 6, 46, 0x2E, false),
    ("KeyD", 7, 32, 0x20, false),
    ("KeyE", 8, 18, 0x12, false),
    ("KeyF", 9, 33, 0x21, false),
    ("KeyG", 10, 34, 0x22, false),
    ("KeyH", 11, 35, 0x23, false),
    ("KeyI", 12, 23, 0x17, false),
    ("KeyJ", 13, 36, 0x24, false),
    ("KeyK", 14, 37, 0x25, false),
    ("KeyL", 15, 38, 0x26, false),
    ("KeyM", 16, 50, 0x32, false),
    ("KeyN", 17, 49, 0x31, false),
    ("KeyO", 18, 24, 0x18, false),
    ("KeyP", 19, 25, 0x19, false),
    ("KeyQ", 20, 16, 0x10, false),
    ("KeyR", 21, 19, 0x13, false),
    ("KeyS", 22, 31, 0x1F, false),
    ("KeyT", 23, 20, 0x14, false),
    ("KeyU", 24, 22, 0x16, false),
    ("KeyV", 25, 47, 0x2F, false),
    ("KeyW", 26, 17, 0x11, false),
    ("KeyX", 27, 45, 0x2D, false),
    ("KeyY", 28, 21, 0x15, false),
    ("KeyZ", 29, 44, 0x2C, false),
    ("Digit1", 30, 2, 0x02, false),
    ("Digit2", 31, 3, 0x03, false),
    ("Digit3", 32, 4, 0x04, false),
    ("Digit4", 33, 5, 0x05, false),
    ("Digit5", 34, 6, 0x06, false),
    ("Digit6", 35, 7, 0x07, false),
    ("Digit7", 36, 8, 0x08, false),
    ("Digit8", 37, 9, 0x09, false),
    ("Digit9", 38, 10, 0x0A, false),
    ("Digit0", 39, 11, 0x0B, false),
    ("Enter", 40, 28, 0x1C, false),
    ("Escape", 41, 1, 0x01, false),
    ("Backspace", 42, 14, 0x0E, false),
    ("Tab", 43, 15, 0x0F, false),
    ("Space", 44, 57, 0x39, false),
    ("Minus", 45, 12, 0x0C, false),
    ("Equal", 46, 13, 0x0D, false),
    ("BracketLeft", 47, 26, 0x1A, false),
    ("BracketRight", 48, 27, 0x1B, false),
    ("Backslash", 49, 43, 0x2B, false),
    ("Semicolon", 51, 39, 0x27, false),
    ("Quote", 52, 40, 0x28, false),
    ("Backquote", 53, 41, 0x29, false),
    ("Comma", 54, 51, 0x33, false),
    ("Period", 55, 52, 0x34, false),
    ("Slash", 56, 53, 0x35, false),
    ("CapsLock", 57, 58, 0x3A, false),
    ("F1", 58, 59, 0x3B, false),
    ("F2", 59, 60, 0x3C, false),
    ("F3", 60, 61, 0x3D, false),
    ("F4", 61, 62, 0x3E, false),
    ("F5", 62, 63, 0x3F, false),
    ("F6", 63, 64, 0x40, false),
    ("F7", 64, 65, 0x41, false),
    ("F8", 65, 66, 0x42, false),
    ("F9", 66, 67, 0x43, false),
    ("F10", 67, 68, 0x44, false),
    ("F11", 68, 87, 0x57, false),
    ("F12", 69, 88, 0x58, false),
    ("PrintScreen", 70, 99, 0x37, true),
    ("ScrollLock", 71, 70, 0x46, false),
    ("Insert", 73, 110, 0x52, true),
    ("Home", 74, 102, 0x47, true),
    ("PageUp", 75, 104, 0x49, true),
    ("Delete", 76, 111, 0x53, true),
    ("End", 77, 107, 0x4F, true),
    ("PageDown", 78, 109, 0x51, true),
    ("ArrowRight", 79, 106, 0x4D, true),
    ("ArrowLeft", 80, 105, 0x4B, true),
    ("ArrowDown", 81, 108, 0x50, true),
    ("ArrowUp", 82, 103, 0x48, true),
    ("NumLock", 83, 69, 0x45, false),
    ("NumpadDivide", 84, 98, 0x35, true),
    ("NumpadMultiply", 85, 55, 0x37, false),
    ("NumpadSubtract", 86, 74, 0x4A, false),
    ("NumpadAdd", 87, 78, 0x4E, false),
    ("NumpadEnter", 88, 96, 0x1C, true),
    ("Numpad1", 89, 79, 0x4F, false),
    ("Numpad2", 90, 80, 0x50, false),
    ("Numpad3", 91, 81, 0x51, false),
    ("Numpad4", 92, 75, 0x4B, false),
    ("Numpad5", 93, 76, 0x4C, false),
    ("Numpad6", 94, 77, 0x4D, false),
    ("Numpad7", 95, 71, 0x47, false),
    ("Numpad8", 96, 72, 0x48, false),
    ("Numpad9", 97, 73, 0x49, false),
    ("Numpad0", 98, 82, 0x52, false),
    ("NumpadDecimal", 99, 83, 0x53, false),
    ("IntlBackslash", 100, 86, 0x56, false),
    ("ContextMenu", 101, 127, 0x5D, true),
    // Keyboards rarely have these, but mice and macro pads send them.
    ("F13", 104, 183, 0x64, false),
    ("F14", 105, 184, 0x65, false),
    ("F15", 106, 185, 0x66, false),
    ("F16", 107, 186, 0x67, false),
    ("F17", 108, 187, 0x68, false),
    ("F18", 109, 188, 0x69, false),
    ("F19", 110, 189, 0x6A, false),
    ("F20", 111, 190, 0x6B, false),
    ("F21", 112, 191, 0x6C, false),
    ("F22", 113, 192, 0x6D, false),
    ("F23", 114, 193, 0x6E, false),
    ("F24", 115, 194, 0x76, false),
    ("ControlLeft", 224, 29, 0x1D, false),
    ("ShiftLeft", 225, 42, 0x2A, false),
    ("AltLeft", 226, 56, 0x38, false),
    ("MetaLeft", 227, 125, 0x5B, true),
    ("ControlRight", 228, 97, 0x1D, true),
    ("ShiftRight", 229, 54, 0x36, false),
    ("AltRight", 230, 100, 0x38, true),
    ("MetaRight", 231, 126, 0x5C, true),
];

impl Key {
    pub fn info(self) -> Option<&'static KeyInfo> {
        KEYS.iter().find(|k| k.hid == self.0)
    }
    pub fn from_name(name: &str) -> Option<Key> {
        KEYS.iter().find(|k| k.name == name).map(|k| Key(k.hid))
    }
    pub fn from_evdev(code: u16) -> Option<Key> {
        KEYS.iter().find(|k| k.evdev == code).map(|k| Key(k.hid))
    }
    pub fn from_scan(scan: u16, ext: bool) -> Option<Key> {
        // Windows' low-level hook reports NumLock as extended, though it is
        // injected as non-extended.
        if scan == 0x45 {
            return Key::from_name("NumLock");
        }
        KEYS.iter()
            .find(|k| k.scan == scan && k.ext == ext)
            .map(|k| Key(k.hid))
    }
}

/// Keys held, in fixed space, as the Windows hooks keep it and they mustn't
/// allocate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeySet([u64; 4]);

const _: () = {
    let mut i = 0;
    while i < KEYS.len() {
        assert!(KEYS[i].hid < 256, "KeySet holds codes under 256");
        i += 1;
    }
};

impl KeySet {
    pub const fn new() -> Self {
        KeySet([0; 4])
    }

    fn slot(key: Key) -> Option<(usize, u64)> {
        let i = usize::from(key.0);
        (i < 256).then(|| (i / 64, 1 << (i % 64)))
    }

    /// Whether it wasn't there before: always, for a key outside the table.
    pub fn insert(&mut self, key: Key) -> bool {
        let Some((word, bit)) = Self::slot(key) else {
            return true;
        };
        let new = self.0[word] & bit == 0;
        self.0[word] |= bit;
        new
    }

    pub fn remove(&mut self, key: Key) -> bool {
        let Some((word, bit)) = Self::slot(key) else {
            return true;
        };
        let had = self.0[word] & bit != 0;
        self.0[word] &= !bit;
        had
    }

    pub fn contains(&self, key: Key) -> bool {
        Self::slot(key).is_some_and(|(word, bit)| self.0[word] & bit != 0)
    }

    pub fn iter(&self) -> impl Iterator<Item = Key> + '_ {
        (0..256u16).map(Key).filter(|&k| self.contains(k))
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.info() {
            Some(i) => f.write_str(i.name),
            None => write!(f, "hid:{}", self.0),
        }
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.info() {
            Some(i) => s.serialize_str(i.name),
            None => s.serialize_str(&format!("hid:{}", self.0)),
        }
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if let Some(code) = s.strip_prefix("hid:") {
            return code.parse().map(Key).map_err(serde::de::Error::custom);
        }
        Key::from_name(&s).ok_or_else(|| serde::de::Error::custom(format!("unknown key {s:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_key_fits_a_key_set() {
        assert!(KEYS.iter().all(|k| k.hid < 256));
        let mut set = KeySet::new();
        for k in KEYS {
            assert!(set.insert(Key(k.hid)), "{}", k.name);
            assert!(!set.insert(Key(k.hid)), "{} again", k.name);
        }
        assert_eq!(set.iter().count(), KEYS.len());
        for k in KEYS {
            assert!(set.remove(Key(k.hid)));
            assert!(!set.remove(Key(k.hid)));
        }
        assert_eq!(set, KeySet::new());
        assert!(set.insert(Key(300)) && set.insert(Key(300)) && set.remove(Key(300)));
    }

    #[test]
    fn table_has_no_duplicate_ids() {
        let mut names = HashSet::new();
        let mut hids = HashSet::new();
        let mut evdevs = HashSet::new();
        let mut scans = HashSet::new();
        for k in KEYS {
            assert!(names.insert(k.name), "name {}", k.name);
            assert!(hids.insert(k.hid), "hid {}", k.name);
            assert!(evdevs.insert(k.evdev), "evdev {}", k.name);
            assert!(scans.insert((k.scan, k.ext)), "scan {}", k.name);
        }
    }

    #[test]
    fn every_key_round_trips_through_each_os_code() {
        for k in KEYS {
            let key = Key(k.hid);
            assert_eq!(Key::from_evdev(k.evdev), Some(key));
            assert_eq!(Key::from_scan(k.scan, k.ext), Some(key));
            assert_eq!(Key::from_name(k.name), Some(key));
        }
    }

    #[test]
    fn non_extended_scancodes_match_evdev() {
        // Linux key codes below 89 are the PC set-1 scancodes, which gives an
        // independent check on both columns.
        for k in KEYS.iter().filter(|k| !k.ext && k.evdev < 89) {
            assert_eq!(k.scan, k.evdev, "{}", k.name);
        }
    }

    #[test]
    fn displays_the_name_people_know() {
        assert_eq!(Key::from_name("F12").unwrap().to_string(), "F12");
    }

    #[test]
    fn known_cross_os_values() {
        let w = Key::from_name("KeyW").unwrap().info().unwrap();
        assert_eq!((w.hid, w.evdev, w.scan), (26, 17, 0x11));
        assert_eq!(Key::from_scan(0x45, true), Key::from_name("NumLock"));
        let f13 = Key::from_name("F13").unwrap().info().unwrap();
        assert_eq!((f13.hid, f13.evdev, f13.scan), (104, 183, 0x64));
        let f24 = Key::from_name("F24").unwrap().info().unwrap();
        assert_eq!((f24.hid, f24.evdev, f24.scan), (115, 194, 0x76));
    }
}
