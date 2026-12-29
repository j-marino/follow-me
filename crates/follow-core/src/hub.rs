//! The macro hub: combinations of modifiers and one key or mouse button, each
//! playing a preset. This is the model, the rules for which combinations are
//! allowed, and the [`Matcher`] a capture hook runs on every event.

use crate::event::{InputEvent, MouseButton};
use crate::hotkey::Hotkeys;
use crate::keys::{Key, KeySet};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Which modifiers are held, either side counting the same.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods(pub u8);

impl Mods {
    pub const CTRL: u8 = 1;
    pub const SHIFT: u8 = 2;
    pub const ALT: u8 = 4;
    pub const WIN: u8 = 8;
    const NAMES: [(u8, &'static str); 4] = [
        (Mods::CTRL, "Ctrl"),
        (Mods::SHIFT, "Shift"),
        (Mods::ALT, "Alt"),
        (Mods::WIN, "Win"),
    ];

    pub fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }
}

/// The modifier a key is, if it's one.
pub fn modifier_of(key: Key) -> Option<u8> {
    let name = key.info()?.name;
    Some(match name {
        "ControlLeft" | "ControlRight" => Mods::CTRL,
        "ShiftLeft" | "ShiftRight" => Mods::SHIFT,
        "AltLeft" | "AltRight" => Mods::ALT,
        "MetaLeft" | "MetaRight" => Mods::WIN,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Trigger {
    Key(Key),
    Button(MouseButton),
}

impl Trigger {
    /// The trigger an event presses or releases, and whether it's the press.
    pub fn of(event: &InputEvent) -> Option<(Trigger, bool)> {
        match *event {
            InputEvent::Key { key, down } if modifier_of(key).is_none() => {
                Some((Trigger::Key(key), down))
            }
            InputEvent::Button { button, down } => Some((Trigger::Button(button), down)),
            _ => None,
        }
    }
}

/// Each button's name on disk and the name people know it by.
const BUTTON_NAMES: [(MouseButton, &str, &str); 5] = [
    (MouseButton::Left, "MouseLeft", "Left button"),
    (MouseButton::Right, "MouseRight", "Right button"),
    (MouseButton::Middle, "MouseMiddle", "Middle button"),
    (MouseButton::Back, "MouseBack", "Back button"),
    (MouseButton::Forward, "MouseForward", "Forward button"),
];

fn button_names(button: MouseButton) -> (&'static str, &'static str) {
    BUTTON_NAMES
        .iter()
        .find(|(b, ..)| *b == button)
        .map(|&(_, file, friendly)| (file, friendly))
        .expect("every button has names")
}

/// Modifiers plus one key or button. On disk it's "Ctrl+Alt+Digit1".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Combo {
    pub mods: Mods,
    pub trigger: Trigger,
}

impl Combo {
    /// How people know it: "Ctrl+Alt+1", "Back button".
    pub fn friendly(&self) -> String {
        let mut out = self.mod_prefix();
        match self.trigger {
            Trigger::Key(key) => out.push_str(&friendly_key(key)),
            Trigger::Button(b) => out.push_str(button_names(b).1),
        }
        out
    }

    fn mod_prefix(&self) -> String {
        let mut out = String::new();
        for (bit, name) in Mods::NAMES {
            if self.mods.has(bit) {
                out.push_str(name);
                out.push('+');
            }
        }
        out
    }

    /// The keys and buttons that make it up, for waiting until they're let go.
    pub fn keys(&self) -> (Vec<Key>, Option<MouseButton>) {
        let mut keys: Vec<Key> = crate::keys::KEYS
            .iter()
            .map(|k| Key(k.hid))
            .filter(|k| modifier_of(*k).is_some_and(|m| self.mods.has(m)))
            .collect();
        let button = match self.trigger {
            Trigger::Key(k) => {
                keys.push(k);
                None
            }
            Trigger::Button(b) => Some(b),
        };
        (keys, button)
    }
}

/// "KeyA" is A, "Digit1" is 1, "Numpad1" stays.
pub fn friendly_key(key: Key) -> String {
    let name = key.to_string();
    for prefix in ["Key", "Digit"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            if rest.len() == 1 {
                return rest.to_string();
            }
        }
    }
    name
}

impl fmt::Display for Combo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.mod_prefix())?;
        match self.trigger {
            Trigger::Key(key) => write!(f, "{key}"),
            Trigger::Button(b) => f.write_str(button_names(b).0),
        }
    }
}

impl FromStr for Combo {
    type Err = String;

    /// Takes the file's form, and the friendly one: "Ctrl+Alt+1".
    fn from_str(s: &str) -> Result<Self, String> {
        let parts: Vec<&str> = s.split('+').map(str::trim).collect();
        let (last, mods) = parts
            .split_last()
            .filter(|(l, _)| !l.is_empty())
            .ok_or("it's empty")?;
        let mut bits = 0;
        for m in mods {
            let bit = match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => Mods::CTRL,
                "shift" => Mods::SHIFT,
                "alt" => Mods::ALT,
                "win" | "meta" | "super" => Mods::WIN,
                _ => match Key::from_name(m).and_then(modifier_of) {
                    Some(bit) => bit,
                    None => return Err(format!("{m:?} isn't Ctrl, Shift, Alt or Win")),
                },
            };
            bits |= bit;
        }
        let trigger = if let Some((b, ..)) = BUTTON_NAMES
            .iter()
            .find(|(_, n, f)| n.eq_ignore_ascii_case(last) || f.eq_ignore_ascii_case(last))
        {
            Trigger::Button(*b)
        } else {
            let key = Key::from_name(last)
                .or_else(|| {
                    let c = last.chars().next()?;
                    (last.len() == 1).then_some(())?;
                    if c.is_ascii_alphabetic() {
                        Key::from_name(&format!("Key{}", c.to_ascii_uppercase()))
                    } else if c.is_ascii_digit() {
                        Key::from_name(&format!("Digit{c}"))
                    } else {
                        None
                    }
                })
                .or_else(|| {
                    // Any case: "f13", "space", "escape".
                    crate::keys::KEYS
                        .iter()
                        .find(|k| k.name.eq_ignore_ascii_case(last))
                        .map(|k| Key(k.hid))
                })
                .ok_or_else(|| format!("{last:?} isn't a key or mouse button follow-me knows"))?;
            if modifier_of(key).is_some() {
                return Err("it needs a key or button that isn't Ctrl, Shift, Alt or Win".into());
            }
            Trigger::Key(key)
        };
        Ok(Combo {
            mods: Mods(bits),
            trigger,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Warn(String),
    Refused(String),
}

fn is_f_key(key: Key) -> bool {
    key.to_string()
        .strip_prefix('F')
        .is_some_and(|n| n.parse::<u8>().is_ok())
}

/// Whether a combination can be used, given the hotkeys and the other mappings'
/// combinations with their presets.
pub fn check(combo: &Combo, hotkeys: &Hotkeys, others: &[(Combo, String)]) -> Verdict {
    use Verdict::{Ok as Fine, Refused, Warn};
    let m = combo.mods.0;
    const C: u8 = Mods::CTRL;
    const S: u8 = Mods::SHIFT;
    const A: u8 = Mods::ALT;
    const W: u8 = Mods::WIN;
    let key_name = match combo.trigger {
        Trigger::Key(k) => k.to_string(),
        Trigger::Button(_) => String::new(),
    };
    let name = key_name.as_str();
    if let Trigger::Key(key) = combo.trigger {
        if modifier_of(key).is_some() {
            return Refused("a modifier on its own would stop you typing".into());
        }
        let hotkey = [
            (hotkeys.panic, "the panic key"),
            (hotkeys.record, "the record key"),
            (hotkeys.play_pause, "the play key"),
            (hotkeys.overlay, "the overlay key"),
        ]
        .into_iter()
        .find(|(k, _)| *k == key);
        if let Some((_, what)) = hotkey {
            return Refused(format!(
                "{} is {what}, which works whatever else is held",
                friendly_key(key)
            ));
        }
    }
    if let Some((_, preset)) = others.iter().find(|(c, _)| c == combo) {
        return Refused(format!("already used by {preset}"));
    }
    match (m, name) {
        (x, "Delete") if x == C | A => {
            return Refused("Windows keeps Ctrl+Alt+Del for itself".into())
        }
        (W, "KeyL") => return Refused("Windows keeps Win+L for itself".into()),
        (x, "Escape") if x == C | S || x == C | A => {
            return Refused("it's a way out when something goes wrong".into())
        }
        _ => {}
    }
    match combo.trigger {
        Trigger::Button(MouseButton::Left | MouseButton::Right) => {
            return Refused("the left and right buttons can't be used".into())
        }
        Trigger::Button(MouseButton::Middle) if m == 0 => {
            return Warn("programs use the middle button: browsers open links with it".into())
        }
        Trigger::Button(_) => return Fine,
        Trigger::Key(key) => {
            let special = is_f_key(key) || matches!(name, "ScrollLock" | "PrintScreen" | "Pause");
            if (m == 0 || m == S) && !special {
                return Refused("this would stop you typing: add Ctrl, Alt or Win".into());
            }
        }
    }
    let common: &[(u8, &str, &str)] = &[
        (C, "KeyC", "copy"),
        (C, "KeyV", "paste"),
        (C, "KeyX", "cut"),
        (C, "KeyZ", "undo"),
        (C, "KeyY", "redo"),
        (C, "KeyA", "select all"),
        (C, "KeyS", "save"),
        (C, "KeyW", "close tab"),
        (C, "KeyT", "new tab"),
        (C, "KeyF", "find"),
        (C, "KeyN", "new window"),
        (A, "Tab", "switching windows"),
        (A, "F4", "closing windows"),
        (W, "KeyD", "show the desktop"),
        (W, "KeyE", "open Explorer"),
        (W, "KeyR", "open Run"),
        (W, "Tab", "Task View"),
        (0, "PrintScreen", "screenshots"),
    ];
    if let Some((_, _, what)) = common.iter().find(|(cm, n, _)| *cm == m && *n == name) {
        return Warn(format!(
            "this stops {what} working in every program while the hub is on"
        ));
    }
    if m == W && name.starts_with("Digit") {
        return Warn(
            "this stops opening taskbar programs in every program while the hub is on".into(),
        );
    }
    if m == 0 && matches!(name, "F1" | "F2" | "F3" | "F4" | "F5" | "F6" | "F7" | "F11") {
        return Warn(format!(
            "programs use {name}: it stops working in them while the hub is on"
        ));
    }
    Fine
}

/// What a capture hook does with an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Pass,
    /// A mapping's trigger, pressed, repeated or released. `swallow` says the
    /// focused program mustn't see it.
    Hub {
        id: u16,
        swallow: bool,
    },
}

/// One mapping as the hook sees it: combination, id and whether the trigger is
/// passed through too.
pub type Entry = (Combo, u16, bool);

/// Runs inside a low-level hook, where slowness gets the hook removed, so no
/// I/O or allocation: `tests/hook_paths_dont_allocate.rs`.
#[derive(Default, Debug)]
pub struct Matcher {
    held: KeySet,
    /// Triggers pressed as a mapping's, until they're released.
    active: [Option<(Trigger, u16, bool)>; 8],
    table: Vec<Entry>,
}

impl Matcher {
    pub const fn new() -> Self {
        Matcher {
            held: KeySet::new(),
            active: [None; 8],
            table: Vec::new(),
        }
    }

    pub fn set_table(&mut self, table: Vec<Entry>) {
        self.table = table;
    }

    pub fn mods(&self) -> Mods {
        Mods(
            self.held
                .iter()
                .filter_map(modifier_of)
                .fold(0, |m, b| m | b),
        )
    }

    /// A key's auto-repeat: the hub's only if its press was.
    pub fn repeat(&self, event: &InputEvent) -> Decision {
        match Trigger::of(event) {
            Some((trigger, _)) => self
                .active
                .iter()
                .flatten()
                .find(|(t, ..)| *t == trigger)
                .map_or(Decision::Pass, |&(_, id, swallow)| Decision::Hub {
                    id,
                    swallow,
                }),
            None => Decision::Pass,
        }
    }

    pub fn on_event(&mut self, event: &InputEvent) -> Decision {
        if let InputEvent::Key { key, down } = *event {
            if modifier_of(key).is_some() {
                if down {
                    self.held.insert(key);
                } else {
                    self.held.remove(key);
                }
                return Decision::Pass;
            }
        }
        let Some((trigger, down)) = Trigger::of(event) else {
            return Decision::Pass;
        };
        for slot in &mut self.active {
            if let Some((t, id, swallow)) = *slot {
                if t == trigger {
                    if !down {
                        *slot = None;
                    }
                    return Decision::Hub { id, swallow };
                }
            }
        }
        if !down {
            return Decision::Pass;
        }
        let mods = self.mods();
        match self
            .table
            .iter()
            .find(|(c, ..)| c.trigger == trigger && c.mods == mods)
        {
            Some(&(_, id, pass)) => {
                if let Some(free) = self.active.iter_mut().find(|a| a.is_none()) {
                    *free = Some((trigger, id, !pass));
                }
                Decision::Hub { id, swallow: !pass }
            }
            None => Decision::Pass,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Countdown {
    /// Starts once the combination is let go.
    #[default]
    None,
    /// The preset's own countdown.
    Preset,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuringRun {
    /// Another preset playing means this one doesn't start.
    #[default]
    Ignore,
    /// Stops the other one, then starts.
    Replace,
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_default<T: Default + PartialEq>(t: &T) -> bool {
    *t == T::default()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mapping {
    /// Empty while it hasn't been chosen.
    pub combo: String,
    pub preset: String,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    pub countdown: Countdown,
    #[serde(default, skip_serializing_if = "is_default")]
    pub during_run: DuringRun,
    /// The focused program sees the trigger too.
    #[serde(default, skip_serializing_if = "is_default")]
    pub pass_through: bool,
}

impl Mapping {
    pub fn new(combo: &str, preset: &str) -> Self {
        Mapping {
            combo: combo.to_string(),
            preset: preset.to_string(),
            enabled: true,
            countdown: Countdown::None,
            during_run: DuringRun::Ignore,
            pass_through: false,
        }
    }

    pub fn combo(&self) -> Result<Combo, String> {
        self.combo.parse()
    }
}

/// Everything in `hub.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Hub {
    pub on: bool,
    /// Keeps running in the background when the window closes.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    #[serde(rename = "mapping")]
    pub mappings: Vec<Mapping>,
}

impl Hub {
    /// A mapping that can't be read is left out and named in the problems.
    pub fn from_toml(text: &str) -> Result<(Hub, Vec<String>), String> {
        crate::toml_guard::check(text).map_err(|e| format!("hub.toml: {e}"))?;
        let value: toml::Table = text.parse().map_err(|e| format!("hub.toml: {e}"))?;
        let mut hub = Hub {
            on: value
                .get("on")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false),
            background: value
                .get("background")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false),
            mappings: Vec::new(),
        };
        let mut problems = Vec::new();
        if let Some(list) = value.get("mapping").and_then(toml::Value::as_array) {
            for (i, m) in list.iter().enumerate() {
                match m.clone().try_into::<Mapping>() {
                    Ok(m) => hub.mappings.push(m),
                    Err(e) => problems.push(format!("mapping {} skipped: {e}", i + 1)),
                }
            }
        }
        Ok((hub, problems))
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("the hub serialises")
    }

    /// What a hook matches, the mapping's index being its id, and why any
    /// mapping is left out. `exists` says whether a preset is there.
    pub fn table(
        &self,
        hotkeys: &Hotkeys,
        exists: impl Fn(&str) -> bool,
    ) -> (Vec<Entry>, Vec<String>) {
        let mut table = Vec::new();
        let mut taken: Vec<(Combo, String)> = Vec::new();
        let mut skipped = Vec::new();
        for (i, m) in self.mappings.iter().enumerate() {
            if !m.enabled || m.combo.is_empty() {
                continue;
            }
            let combo = match m.combo() {
                Ok(c) => c,
                Err(e) => {
                    skipped.push(format!("{:?} for {}: {e}", m.combo, m.preset));
                    continue;
                }
            };
            if let Verdict::Refused(why) = check(&combo, hotkeys, &taken) {
                skipped.push(format!("{} for {}: {why}", combo.friendly(), m.preset));
                continue;
            }
            if !exists(&m.preset) {
                skipped.push(format!(
                    "{} for {}: there's no such preset",
                    combo.friendly(),
                    m.preset
                ));
                continue;
            }
            taken.push((combo, m.preset.clone()));
            table.push((combo, i as u16, m.pass_through));
        }
        (table, skipped)
    }

    /// Whether any enabled mapping uses a key, for refusing it as a hotkey.
    pub fn uses_key(&self, key: Key) -> Option<&Mapping> {
        self.mappings
            .iter()
            .find(|m| m.enabled && m.combo().is_ok_and(|c| c.trigger == Trigger::Key(key)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> Combo {
        s.parse().unwrap()
    }

    fn k(name: &str) -> Key {
        Key::from_name(name).unwrap()
    }

    fn key(name: &str, down: bool) -> InputEvent {
        InputEvent::Key { key: k(name), down }
    }

    #[test]
    fn parses_prints_and_shows() {
        let combo = c("Ctrl+Alt+Digit1");
        assert_eq!(combo.to_string(), "Ctrl+Alt+Digit1");
        assert_eq!(combo.friendly(), "Ctrl+Alt+1");
        assert_eq!(c("ctrl+alt+1"), combo);
        assert_eq!(c("Alt+Ctrl+Digit1"), combo);
        assert_eq!(c("ControlRight+AltLeft+1"), combo);
        assert_eq!(c("MouseBack").friendly(), "Back button");
        assert_eq!(c("Win+f13").to_string(), "Win+F13");
        assert_eq!(c("Ctrl+a").to_string(), "Ctrl+KeyA");
        assert!("Ctrl+".parse::<Combo>().is_err());
        assert!("Ctrl+Shift".parse::<Combo>().is_err());
        assert!("Hyper+A".parse::<Combo>().is_err());
        assert!("Ctrl+Nope".parse::<Combo>().is_err());
    }

    #[test]
    fn refusals_and_warnings() {
        let hk = Hotkeys::default();
        let v = |s: &str| check(&c(s), &hk, &[]);
        for refused in [
            "F12",
            "Ctrl+F12",
            "Shift+F9",
            "Ctrl+Alt+Delete",
            "Win+L",
            "Ctrl+Shift+Escape",
            "Ctrl+Alt+Escape",
            "MouseLeft",
            "Ctrl+MouseRight",
            "KeyA",
            "Shift+KeyA",
            "Space",
            "Enter",
            "ArrowUp",
            "Digit1",
        ] {
            assert!(
                matches!(v(refused), Verdict::Refused(_)),
                "{refused}: {:?}",
                v(refused)
            );
        }
        for warned in [
            "Ctrl+C",
            "Ctrl+V",
            "Alt+Tab",
            "Alt+F4",
            "Win+D",
            "Win+Digit3",
            "PrintScreen",
            "F1",
            "F11",
            "MouseMiddle",
        ] {
            assert!(
                matches!(v(warned), Verdict::Warn(_)),
                "{warned}: {:?}",
                v(warned)
            );
        }
        for fine in [
            "F13",
            "F24",
            "Ctrl+Alt+1",
            "MouseBack",
            "MouseForward",
            "Ctrl+MouseMiddle",
            "ScrollLock",
            "Ctrl+Numpad1",
            "Shift+F13",
        ] {
            assert_eq!(v(fine), Verdict::Ok, "{fine}");
        }
        let others = vec![(c("F13"), "farm".to_string())];
        assert_eq!(
            check(&c("F13"), &hk, &others),
            Verdict::Refused("already used by farm".into())
        );
        assert_eq!(check(&c("Ctrl+F13"), &hk, &others), Verdict::Ok);
    }

    fn matcher() -> Matcher {
        let mut m = Matcher::default();
        m.set_table(vec![
            (c("Ctrl+Shift+1"), 0, false),
            (c("F13"), 1, false),
            (c("MouseBack"), 2, true),
        ]);
        m
    }

    #[test]
    fn exactly_those_modifiers() {
        let mut m = matcher();
        m.on_event(&key("ControlLeft", true));
        assert_eq!(m.on_event(&key("Digit1", true)), Decision::Pass);
        assert_eq!(m.on_event(&key("Digit1", false)), Decision::Pass);
        m.on_event(&key("ShiftRight", true));
        assert_eq!(
            m.on_event(&key("Digit1", true)),
            Decision::Hub {
                id: 0,
                swallow: true
            }
        );
        // A repeat is the hub's too, and so is the release, even with Ctrl up.
        assert_eq!(
            m.on_event(&key("Digit1", true)),
            Decision::Hub {
                id: 0,
                swallow: true
            }
        );
        m.on_event(&key("ControlLeft", false));
        assert_eq!(
            m.on_event(&key("Digit1", false)),
            Decision::Hub {
                id: 0,
                swallow: true
            }
        );
        // Only that release: the next one is ordinary.
        assert_eq!(m.on_event(&key("Digit1", false)), Decision::Pass);
    }

    #[test]
    fn other_keys_held_dont_stop_it() {
        let mut m = matcher();
        m.on_event(&key("KeyW", true));
        assert_eq!(
            m.on_event(&key("F13", true)),
            Decision::Hub {
                id: 1,
                swallow: true
            }
        );
        // Both sides of one modifier: letting go of one still leaves it held.
        m.on_event(&key("F13", false));
        m.on_event(&key("ControlLeft", true));
        m.on_event(&key("ControlRight", true));
        m.on_event(&key("ControlLeft", false));
        assert_eq!(m.mods(), Mods(Mods::CTRL));
        assert_eq!(m.on_event(&key("F13", true)), Decision::Pass);
    }

    #[test]
    fn pass_through_and_a_table_change_mid_press() {
        let mut m = matcher();
        let back = |down| InputEvent::Button {
            button: MouseButton::Back,
            down,
        };
        assert_eq!(
            m.on_event(&back(true)),
            Decision::Hub {
                id: 2,
                swallow: false
            }
        );
        m.on_event(&back(false));
        assert_eq!(
            m.on_event(&key("F13", true)),
            Decision::Hub {
                id: 1,
                swallow: true
            }
        );
        m.set_table(Vec::new());
        // Released after the hub went off: still swallowed, as its press was.
        assert_eq!(
            m.on_event(&key("F13", false)),
            Decision::Hub {
                id: 1,
                swallow: true
            }
        );
        assert_eq!(m.on_event(&key("F13", true)), Decision::Pass);
    }

    #[test]
    fn triggers_held_beyond_the_slots_still_match_but_their_releases_pass() {
        let names = [
            "F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20", "F21",
        ];
        let mut m = Matcher::default();
        m.set_table(
            names
                .iter()
                .enumerate()
                .map(|(i, n)| (c(n), i as u16, false))
                .collect(),
        );
        for (i, n) in names.iter().enumerate() {
            let id = i as u16;
            let hub = Decision::Hub { id, swallow: true };
            assert_eq!(m.on_event(&key(n, true)), hub, "{n}");
        }
        for (i, n) in names.iter().enumerate() {
            let id = i as u16;
            let expected = if i < m.active.len() {
                Decision::Hub { id, swallow: true }
            } else {
                Decision::Pass
            };
            assert_eq!(m.on_event(&key(n, false)), expected, "{n}");
        }
    }

    #[test]
    fn file_keeps_what_it_can() {
        let text = r#"
on = true
future = "ignored"

[[mapping]]
combo = "Ctrl+Alt+Digit1"
preset = "open-tab"
new_field = 3

[[mapping]]
combo = "MouseBack"
preset = "farm"
countdown = "preset"
during_run = "replace"
pass_through = true

[[mapping]]
preset = "no combo field"

[[mapping]]
combo = "Ctrl+Nope"
preset = "bad"

[[mapping]]
combo = "F12"
preset = "panic"

[[mapping]]
combo = "Ctrl+Alt+1"
preset = "duplicate"

[[mapping]]
combo = "F13"
preset = "gone"
"#;
        let (hub, problems) = Hub::from_toml(text).unwrap();
        assert!(hub.on);
        assert_eq!(hub.mappings.len(), 6);
        assert_eq!(problems.len(), 1);
        assert_eq!(hub.mappings[1].countdown, Countdown::Preset);
        assert_eq!(hub.mappings[1].during_run, DuringRun::Replace);
        let (table, skipped) = hub.table(&Hotkeys::default(), |p| p != "gone");
        assert_eq!(
            table,
            vec![(c("Ctrl+Alt+1"), 0, false), (c("MouseBack"), 1, true)]
        );
        assert_eq!(skipped.len(), 4, "{skipped:?}");
        let (again, none) = Hub::from_toml(&hub.to_toml()).unwrap();
        assert_eq!(again, hub);
        assert!(none.is_empty());
        assert!(!hub.to_toml().contains("enabled"));
        assert!(hub.uses_key(k("F12")).is_some());
    }
}
