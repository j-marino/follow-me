//! What a template would do, so that it can be read before it's used. It's
//! worked out from the compiled events, so nothing it does can hide in how the
//! steps are written. It never says that a template is safe.

use super::text::short;
use super::Template;
use crate::amend::Input;
use crate::event::{InputEvent, TimedEvent};
use crate::keys::Key;
use crate::math;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::fmt;

/// A press this long says how long it's held.
const LONG_PRESS_US: u64 = 500_000;
/// The longest run of inputs that's looked for repeating.
const LONGEST_PATTERN: usize = 8;
/// Key combinations a warning names.
const NAMED: usize = 8;

const MODIFIERS: [&str; 8] = [
    "ControlLeft",
    "ControlRight",
    "AltLeft",
    "AltRight",
    "MetaLeft",
    "MetaRight",
    "ShiftLeft",
    "ShiftRight",
];

/// What each key types on a US layout, alone and with Shift.
const TYPES: &[(&str, char, char)] = &[
    ("Digit1", '1', '!'),
    ("Digit2", '2', '@'),
    ("Digit3", '3', '#'),
    ("Digit4", '4', '$'),
    ("Digit5", '5', '%'),
    ("Digit6", '6', '^'),
    ("Digit7", '7', '&'),
    ("Digit8", '8', '*'),
    ("Digit9", '9', '('),
    ("Digit0", '0', ')'),
    ("Space", ' ', ' '),
    ("Minus", '-', '_'),
    ("Equal", '=', '+'),
    ("BracketLeft", '[', '{'),
    ("BracketRight", ']', '}'),
    ("Backslash", '\\', '|'),
    ("IntlBackslash", '\\', '|'),
    ("Semicolon", ';', ':'),
    ("Quote", '\'', '"'),
    ("Backquote", '`', '~'),
    ("Comma", ',', '<'),
    ("Period", '.', '>'),
    ("Slash", '/', '?'),
    ("NumpadDivide", '/', '/'),
    ("NumpadMultiply", '*', '*'),
    ("NumpadSubtract", '-', '-'),
    ("NumpadAdd", '+', '+'),
    ("NumpadDecimal", '.', '.'),
];

#[derive(Clone, Debug, PartialEq)]
pub struct MousePath {
    pub length: f64,
    /// On the screen if it's positioned, or else from where it starts.
    pub end: (i64, i64),
}

#[derive(Debug)]
pub struct Summary {
    pub duration_us: u64,
    pub positioned: bool,
    pub path: Option<MousePath>,
    /// Everything it does, in order, with repeats folded.
    pub inputs: Vec<String>,
    /// The same keys as text, assuming a US layout.
    pub typed: Vec<String>,
    pub warnings: Vec<String>,
    /// About `units_per_degree`, for whoever hasn't given their own.
    pub calibration: Option<String>,
    pressed: HashSet<Key>,
}

impl Summary {
    pub fn presses(&self, key: Key) -> bool {
        self.pressed.contains(&key)
    }
}

pub fn summary(template: &Template) -> Result<Summary> {
    let positioned = template.positioned();
    let scale = Some(template.units_per_degree.unwrap_or(1.0));
    let recording = math::compile_with(&template.steps, scale, positioned)?;
    let presses = find_presses(&recording.events);
    let typing = typing(&presses);
    let duration_us = recording.duration_us();

    let mut warnings = Vec::new();
    if let Some(text) = typing.entered {
        warnings.push(format!(
            "it types \"{}\" and presses Enter after it, which could run or send that: read what it types before using it",
            short(&text)
        ));
    }
    warnings.extend(shortcuts(&presses));
    if positioned {
        warnings.push("it's at screen positions, which aren't scaled to other screens and can't be played on Linux yet".into());
    }
    let calibration = template.turns().then(|| match template.units_per_degree {
            Some(units) => format!("its units_per_degree, {units}, was measured on the author's setup: check it on yours, or pass --units-per-degree to use"),
            None => "it turns with no calibration, so it's shown at 1 count per degree: add units_per_degree = 6.667 above the steps, with your own value, or pass --units-per-degree to use".into(),
    });
    if duration_us == 0 {
        warnings.push("it takes no time at all, so repeating it would send input as fast as possible: add a wait".into());
    }
    Ok(Summary {
        duration_us,
        positioned,
        path: mouse_path(&recording.events),
        inputs: fold(described(&recording.events, &presses)),
        typed: fold(typing.runs),
        warnings,
        calibration,
        pressed: presses
            .iter()
            .filter_map(|press| match press.input {
                Input::Key(key) => Some(key),
                Input::Button(_) => None,
            })
            .collect(),
    })
}

struct Press {
    /// The index of its event.
    at: usize,
    input: Input,
    /// The modifiers already down.
    with: Vec<&'static str>,
    held_us: u64,
    dragged: bool,
    /// A modifier that a later key or button names in its combination.
    leads: bool,
}

fn modifier(input: Input) -> Option<&'static str> {
    match input {
        Input::Key(key) => {
            let name = key.info()?.name;
            MODIFIERS.contains(&name).then_some(name)
        }
        Input::Button(_) => None,
    }
}

fn find_presses(events: &[TimedEvent]) -> Vec<Press> {
    let mut presses: Vec<Press> = Vec::new();
    // By input, as thousands can overlap but there are only a hundred or so.
    let mut held: HashMap<Input, Vec<(usize, u64, u64)>> = HashMap::new();
    let modifiers = MODIFIERS.map(|name| (name, Key::from_name(name).map(Input::Key)));
    let mut moved = 0u64;
    for (at, e) in events.iter().enumerate() {
        let (input, down) = match e.event {
            InputEvent::Key { key, down } => (Input::Key(key), down),
            InputEvent::Button { button, down } => (Input::Button(button), down),
            event => {
                moved += u64::from(event.is_motion());
                continue;
            }
        };
        if !down {
            if let Some((press, since, moved_before)) = held.get_mut(&input).and_then(Vec::pop) {
                presses[press].held_us = e.t - since;
                presses[press].dragged = matches!(input, Input::Button(_)) && moved > moved_before;
            }
            continue;
        }
        let mut with = Vec::new();
        for (name, key) in modifiers {
            let Some(key) = key.filter(|key| *key != input) else {
                continue;
            };
            if let Some(&(press, ..)) = held.get(&key).and_then(|stack| stack.last()) {
                // Not for another modifier, or they could all hide one another.
                presses[press].leads |= modifier(input).is_none();
                with.push(name);
            }
        }
        held.entry(input)
            .or_default()
            .push((presses.len(), e.t, moved));
        presses.push(Press {
            at,
            input,
            with,
            held_us: 0,
            dragged: false,
            leads: false,
        });
    }
    presses
}

fn chord(press: &Press) -> String {
    let name = match press.input {
        Input::Key(key) => key.to_string(),
        Input::Button(button) => {
            let name = super::step::BUTTONS
                .iter()
                .find(|b| b.0 == button)
                .map_or("mouse", |b| b.1);
            format!("{name} button")
        }
    };
    let mut parts = press.with.clone();
    parts.push(&name);
    parts.join("+")
}

fn seconds(us: u64) -> String {
    format!("{:.3}s", us as f64 / 1e6)
}

/// Movement since the last other input.
#[derive(Default)]
struct Movement {
    by: (i64, i64),
    to: Option<(i32, i32)>,
    moved: bool,
}

impl Movement {
    fn describe(&mut self, out: &mut Vec<String>) {
        let done = std::mem::take(self);
        if let Some((x, y)) = done.to {
            out.push(format!("moves to {x},{y} on the screen"));
        } else if done.moved {
            out.push(match done.by {
                (0, 0) => "moves, ending where it began".into(),
                (x, y) => format!("moves by {x},{y}"),
            });
        }
    }
}

fn described(events: &[TimedEvent], presses: &[Press]) -> Vec<String> {
    let mut out = Vec::new();
    let mut movement = Movement::default();
    let mut next = presses.iter().peekable();
    for (at, e) in events.iter().enumerate() {
        match e.event {
            InputEvent::MoveRel { dx, dy } => {
                movement.by = (movement.by.0 + i64::from(dx), movement.by.1 + i64::from(dy));
                movement.moved = true;
            }
            InputEvent::MoveAbs { x, y } => movement.to = Some((x, y)),
            InputEvent::Wheel { dx, dy } if !e.event.is_end_marker() => {
                movement.describe(&mut out);
                let mut ways = Vec::new();
                for (n, more, less) in [(dy, "up", "down"), (dx, "right", "left")] {
                    if n != 0 {
                        ways.push(format!(
                            "{} {}",
                            if n > 0 { more } else { less },
                            n.unsigned_abs()
                        ));
                    }
                }
                out.push(format!("scrolls {}", ways.join(" and ")));
            }
            _ => {}
        }
        let Some(press) = next.next_if(|press| press.at == at) else {
            continue;
        };
        if press.leads && press.held_us < LONG_PRESS_US {
            continue;
        }
        movement.describe(&mut out);
        let mut line = chord(press);
        if press.dragged {
            line += &format!(" (held {} while moving)", seconds(press.held_us));
        } else if press.held_us >= LONG_PRESS_US {
            line += &format!(" (held {})", seconds(press.held_us));
        }
        out.push(line);
    }
    movement.describe(&mut out);
    out
}

fn types(key: Key, shift: bool) -> Option<char> {
    let name = key.info()?.name;
    if let Some(&(_, plain, shifted)) = TYPES.iter().find(|(typed, ..)| *typed == name) {
        return Some(if shift { shifted } else { plain });
    }
    if let Some(letter) = name.strip_prefix("Key") {
        let letter = letter.chars().next()?;
        return Some(if shift {
            letter
        } else {
            letter.to_ascii_lowercase()
        });
    }
    name.strip_prefix("Numpad")
        .filter(|digit| digit.len() == 1)
        .and_then(|digit| digit.chars().next())
}

#[derive(Default)]
struct Typing {
    runs: Vec<String>,
    /// What had been typed by the first Enter after any typing.
    entered: Option<String>,
}

fn typing(presses: &[Press]) -> Typing {
    let mut typing = Typing::default();
    let (mut run, mut last) = (String::new(), String::new());
    for press in presses {
        if modifier(press.input).is_some_and(|name| name.starts_with("Shift")) {
            continue;
        }
        let command = press.with.iter().any(|name| !name.starts_with("Shift"));
        let shift = press.with.iter().any(|name| name.starts_with("Shift"));
        let key = match press.input {
            Input::Key(key) => Some(key),
            Input::Button(_) => None,
        };
        if let Some(c) = key.filter(|_| !command).and_then(|key| types(key, shift)) {
            run.push(c);
            continue;
        }
        let enters = key
            .and_then(Key::info)
            .is_some_and(|key| matches!(key.name, "Enter" | "NumpadEnter"));
        if enters && !run.is_empty() {
            typing.runs.push(format!("\"{run}\" then Enter"));
        } else if run.chars().count() > 1 {
            typing.runs.push(format!("\"{run}\""));
        }
        if !run.is_empty() {
            last = std::mem::take(&mut run);
        }
        if enters && typing.entered.is_none() && !last.is_empty() {
            typing.entered = Some(last.clone());
        }
    }
    if run.chars().count() > 1 {
        typing.runs.push(format!("\"{run}\""));
    }
    typing
}

fn shortcuts(presses: &[Press]) -> Option<String> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for press in presses {
        let own = modifier(press.input);
        if own.is_some() && press.leads {
            // It's named by the combination it's part of.
            continue;
        }
        let meta = own.is_some_and(|name| name.starts_with("Meta"));
        if meta || press.with.iter().any(|name| !name.starts_with("Shift")) {
            let name = chord(press);
            if seen.insert(name.clone()) {
                found.push(name);
            }
        }
    }
    let more = found.len().saturating_sub(NAMED);
    let mut names = found
        .iter()
        .take(NAMED)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if more > 0 {
        names += &format!(" and {more} more");
    }
    (!found.is_empty()).then(|| format!("it presses {names}: shortcuts act on whatever has focus, and can close or change things"))
}

fn mouse_path(events: &[TimedEvent]) -> Option<MousePath> {
    let mut path: Option<MousePath> = None;
    for e in events {
        let (to, jump) = match e.event {
            InputEvent::MoveRel { dx, dy } => ((i64::from(dx), i64::from(dy)), false),
            InputEvent::MoveAbs { x, y } => ((i64::from(x), i64::from(y)), true),
            _ => continue,
        };
        let known = path.is_some();
        let path = path.get_or_insert(MousePath {
            length: 0.0,
            end: (0, 0),
        });
        let by = if jump {
            (to.0 - path.end.0, to.1 - path.end.1)
        } else {
            to
        };
        // Getting to the first screen position isn't part of the path.
        if known || !jump {
            path.length += (by.0 as f64).hypot(by.1 as f64);
        }
        path.end = (path.end.0 + by.0, path.end.1 + by.1);
    }
    path
}

/// Folds repeats of up to a few in a row, losing nothing: "KeyA ×500".
fn fold(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < items.len() {
        let (mut size, mut times) = (1, 1);
        for pattern in 1..=LONGEST_PATTERN.min(items.len() - at) {
            let first = &items[at..at + pattern];
            let mut count = 1;
            while items.get(at + count * pattern..at + (count + 1) * pattern) == Some(first) {
                count += 1;
            }
            if count > 1 && count * pattern > size * times {
                (size, times) = (pattern, count);
            }
        }
        let run = &items[at..at + size];
        out.push(match (size, times) {
            (1, 1) => run[0].clone(),
            (1, _) => format!("{} ×{times}", run[0]),
            _ => format!("({}) ×{times}", run.join(", ")),
        });
        at += size * times;
    }
    out
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let starts = if self.positioned {
            "at screen positions"
        } else {
            "starting from the pointer"
        };
        writeln!(f, "takes {}, {starts}", seconds(self.duration_us))?;
        match &self.path {
            None => writeln!(f, "doesn't move the mouse")?,
            Some(MousePath {
                length,
                end: (x, y),
            }) if self.positioned => {
                writeln!(f, "mouse path: {length:.0} pixels long, ending at {x},{y}")?
            }
            Some(MousePath {
                length,
                end: (x, y),
            }) => writeln!(
                f,
                "mouse path: {length:.0} counts long, ending {x},{y} from where it starts"
            )?,
        }
        writeln!(f, "inputs, in order:")?;
        if self.inputs.is_empty() {
            writeln!(f, "  none")?;
        }
        for line in &self.inputs {
            writeln!(f, "  {line}")?;
        }
        if !self.typed.is_empty() {
            writeln!(f, "typed, assuming a US layout:")?;
            for line in &self.typed {
                writeln!(f, "  {line}")?;
            }
        }
        Ok(())
    }
}
