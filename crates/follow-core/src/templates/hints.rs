//! Saying how to fix the values people and agents tend to get wrong.

use super::step::BUTTONS;
use super::{limits, text::short};
use crate::duration::parse_us;
use crate::keys::KEYS;

/// Common names for keys, in lower case, and their names in the key table.
const ALSO_CALLED: &[(&str, &str)] = &[
    ("ctrl", "ControlLeft"),
    ("control", "ControlLeft"),
    ("shift", "ShiftLeft"),
    ("alt", "AltLeft"),
    ("option", "AltLeft"),
    ("meta", "MetaLeft"),
    ("win", "MetaLeft"),
    ("windows", "MetaLeft"),
    ("super", "MetaLeft"),
    ("cmd", "MetaLeft"),
    ("esc", "Escape"),
    ("return", "Enter"),
    (" ", "Space"),
    ("spacebar", "Space"),
    ("del", "Delete"),
    ("ins", "Insert"),
    ("up", "ArrowUp"),
    ("down", "ArrowDown"),
    ("left", "ArrowLeft"),
    ("right", "ArrowRight"),
    ("pgup", "PageUp"),
    ("pgdn", "PageDown"),
    ("-", "Minus"),
    ("=", "Equal"),
    ("[", "BracketLeft"),
    ("]", "BracketRight"),
    ("\\", "Backslash"),
    (";", "Semicolon"),
    ("'", "Quote"),
    ("`", "Backquote"),
    (",", "Comma"),
    (".", "Period"),
    ("/", "Slash"),
];

pub(super) fn key(text: &str) -> String {
    let named = |name: &str| KEYS.iter().find(|k| k.name.eq_ignore_ascii_case(name));
    // Kept short, as the text could be most of a megabyte.
    let start = short(text);
    let found = named(&start)
        .or_else(|| named(&format!("Key{start}")))
        .or_else(|| named(&format!("Digit{start}")))
        .map(|k| k.name)
        .or_else(|| {
            ALSO_CALLED
                .iter()
                .find(|(other, _)| other.eq_ignore_ascii_case(text))
                .map(|(_, name)| *name)
        });
    let is_button = BUTTONS
        .iter()
        .any(|(_, name)| name.eq_ignore_ascii_case(text));
    match found {
        Some(name) if is_button => format!(
            "Did you mean \"{name}\"? For the mouse button, use buttons = [\"{}\"]",
            text.to_lowercase()
        ),
        Some(name) => format!("Did you mean \"{name}\"?"),
        None if is_button => format!(
            "Mouse buttons go in their own list: buttons = [\"{}\"]",
            text.to_lowercase()
        ),
        None => "`follow-me templates schema` lists every key's name".into(),
    }
}

pub(super) fn button(text: &str) -> String {
    match BUTTONS
        .iter()
        .find(|(_, name)| name.eq_ignore_ascii_case(text))
    {
        Some((_, name)) => format!("Did you mean \"{name}\"?"),
        None => "It's one of left, right, middle, back, forward".into(),
    }
}

/// A duration as format 1 allows it, or how to fix it.
pub(super) fn duration(text: &str) -> Result<u64, String> {
    if text.chars().count() > limits::DURATION_CHARS {
        return Err(format!(
            "can be {} characters at most. Write it like \"1h30m\"",
            limits::DURATION_CHARS
        ));
    }
    // Presets in older builds can't read these, whatever `parse_us` takes.
    if text.contains("us") {
        return Err(format!(
            "\"{text}\" is in us, which templates don't take. Use whole ms, such as \"1ms\""
        ));
    }
    parse_us(text).map_err(|_| format!("\"{text}\" isn't a duration. {}", duration_fix(text)))
}

fn duration_fix(text: &str) -> String {
    let text = text.trim();
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        return format!("Add a unit, such as \"{text}ms\" or \"{text}s\"");
    }
    let whole_ms = [("ms", 1.0), ("s", 1e3), ("m", 6e4), ("h", 36e5)]
        .into_iter()
        .find_map(|(unit, ms)| Some(text.strip_suffix(unit)?.trim().parse::<f64>().ok()? * ms))
        .filter(|ms| (0.0..=86_400_000.0).contains(ms) && (ms - ms.round()).abs() < 1e-6);
    match whole_ms {
        Some(ms) => format!("Use whole numbers: \"{}ms\"", ms.round() as u64),
        None => "Use whole numbers with ms, s, m or h, such as \"250ms\" or \"1h30m\"".into(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn mistakes_get_the_fix_theyd_need() {
        for (wrong, fix) in [
            ("W", "KeyW"),
            ("keyw", "KeyW"),
            ("1", "Digit1"),
            ("Ctrl", "ControlLeft"),
            ("f5", "F5"),
            ("esc", "Escape"),
        ] {
            assert_eq!(super::key(wrong), format!("Did you mean \"{fix}\"?"));
        }
        assert!(super::key("left").contains("buttons = [\"left\"]"));
        assert!(super::key("middle").contains("buttons = [\"middle\"]"));
        for (wrong, fix) in [
            ("1.5s", "\"1500ms\""),
            ("250", "\"250ms\""),
            ("2 s", "\"2000ms\""),
        ] {
            assert!(super::duration(wrong).unwrap_err().contains(fix), "{wrong}");
        }
        assert!(super::duration("5us").unwrap_err().contains("whole ms"));
    }
}
