//! Reading a template's steps one at a time, so each problem has its own line.

use super::format::{Lines, Report};
use super::text::short;
use super::{hints, limits};
use crate::event::MouseButton;
use crate::keys::Key;
use crate::math::{self, Step};
use std::ops::RangeInclusive;
use toml::de::{DeTable, DeValue};
use toml::Spanned;

pub(super) const ACTIONS: [&str; 11] = [
    "wait", "hold", "tap", "line", "circle", "curve", "move_to", "turn", "scroll", "together",
    "repeat",
];

pub(super) const BUTTONS: [(MouseButton, &str); 5] = [
    (MouseButton::Left, "left"),
    (MouseButton::Right, "right"),
    (MouseButton::Middle, "middle"),
    (MouseButton::Back, "back"),
    (MouseButton::Forward, "forward"),
];

/// Where a step is written, for blaming it.
#[derive(Clone)]
pub(super) struct Place {
    pub line: usize,
    /// Such as "step 2 (tap)", or "step 3.1 (wait)" for the first inside step 3.
    pub name: String,
}

pub(super) struct Steps {
    pub steps: Vec<Step>,
    /// Where each of `steps` is written.
    pub placed_at: Vec<Place>,
}

pub(super) fn number(value: &DeValue) -> Option<f64> {
    match value {
        DeValue::Float(f) => f.as_str().parse().ok(),
        DeValue::Integer(n) => i128::from_str_radix(n.as_str(), n.radix())
            .ok()
            .map(|n| n as f64),
        _ => None,
    }
}

pub(super) struct Reader<'r> {
    lines: &'r Lines,
    report: &'r mut Report,
    /// 1 where the template has none, as what's limited is after calibration.
    scale: f64,
    written: usize,
    /// Whether a `move_to` has been written yet.
    placed: bool,
    unplaced_motion: Option<Place>,
}

impl<'r> Reader<'r> {
    pub fn read(
        root: &DeTable,
        units_per_degree: Option<f64>,
        lines: &'r Lines,
        report: &'r mut Report,
    ) -> Steps {
        let mut reader = Reader {
            lines,
            report,
            scale: units_per_degree.unwrap_or(1.0),
            written: 0,
            placed: false,
            unplaced_motion: None,
        };
        let mut found = Steps {
            steps: Vec::new(),
            placed_at: Vec::new(),
        };
        match root.get("steps").map(|value| (value.get_ref(), value.span())) {
            Some((DeValue::Array(list), _)) if list.iter().next().is_some() => {
                for (i, item) in list.iter().enumerate() {
                    if let Some((step, place)) = reader.step(item, &(i + 1).to_string()) {
                        found.steps.push(step);
                        found.placed_at.push(place);
                    }
                }
            }
            Some((DeValue::Array(_), span)) => reader.report.add(
                lines.of(span.start),
                "a template needs at least one step. Start each with [[steps]]",
            ),
            Some((_, span)) => reader.report.add(
                lines.of(span.start),
                "`steps` must be a list. Start each step with [[steps]], in two brackets",
            ),
            None => reader.report.add(
                1,
                "a template needs at least one step. Add [[steps]], then action = \"tap\" and keys = [\"KeyE\"] below it",
            ),
        }
        if let (true, Some(place)) = (reader.placed, reader.unplaced_motion) {
            reader.report.add(
                place.line,
                format!(
                    "{}: movement before the first move_to. Put a move_to above it, or use none to start from the pointer",
                    place.name
                ),
            );
        }
        found
    }

    fn step(&mut self, item: &Spanned<DeValue>, number: &str) -> Option<(Step, Place)> {
        self.written += 1;
        if self.written > limits::WRITTEN_STEPS {
            if self.written == limits::WRITTEN_STEPS + 1 {
                self.report.add(
                    self.lines.of(item.span().start),
                    format!(
                        "step {number}: a template can have {} written steps at most. Use repeat for what's repeated",
                        limits::grouped(limits::WRITTEN_STEPS as u64)
                    ),
                );
            }
            return None;
        }
        let line = self.lines.of(item.span().start);
        let DeValue::Table(table) = item.get_ref() else {
            self.report.add(
                line,
                format!("step {number}: a step must be a table, such as {{ action = \"wait\", duration = \"1s\" }}"),
            );
            return None;
        };
        let action = self.action(table, number, line)?;
        let place = Place {
            line,
            name: format!("step {number} ({action})"),
        };
        let mut fields = Fields {
            reader: self,
            table,
            number,
            action,
            place: &place,
            known: vec!["action"],
        };
        let step = fields.step();
        fields.refuse_the_rest();
        Some((step, place))
    }

    fn action(&mut self, table: &DeTable, number: &str, line: usize) -> Option<&'static str> {
        let all = ACTIONS.join(", ");
        let Some(value) = table.get("action") else {
            self.report.add(
                line,
                format!(
                    "step {number}: `action` is missing. Add action = \"...\", with one of {all}"
                ),
            );
            return None;
        };
        let line = self.lines.of(value.span().start);
        let Some(text) = value.get_ref().as_str() else {
            self.report.add(
                line,
                format!("step {number}: `action` must be in double quotes, and one of {all}"),
            );
            return None;
        };
        let action = ACTIONS.into_iter().find(|action| *action == text);
        if action.is_none() {
            let fix = match ACTIONS
                .iter()
                .find(|action| action.eq_ignore_ascii_case(text))
            {
                Some(action) => format!("Did you mean \"{action}\"?"),
                None => format!("It's one of {all}"),
            };
            self.report.add(
                line,
                format!("step {number}: unknown action \"{}\". {fix}", short(text)),
            );
        }
        action
    }
}

/// One step's settings. Each that's read is known, and any other is refused.
struct Fields<'s, 'r, 't, 'i> {
    reader: &'s mut Reader<'r>,
    table: &'t DeTable<'i>,
    number: &'s str,
    action: &'static str,
    place: &'s Place,
    known: Vec<&'static str>,
}

impl<'t, 'i> Fields<'_, '_, 't, 'i> {
    fn step(&mut self) -> Step {
        match self.action {
            "wait" => Step::Wait {
                duration: self.duration("duration", None),
            },
            "hold" => {
                let (keys, buttons) = self.inputs();
                let duration = self.duration("duration", None);
                Step::Hold {
                    keys,
                    buttons,
                    duration,
                }
            }
            "tap" => {
                let (keys, buttons) = self.inputs();
                let hold = self.duration("hold", Some(math::default_tap()));
                Step::Tap {
                    keys,
                    buttons,
                    hold,
                }
            }
            "line" => {
                self.moves();
                Step::Line {
                    dx: self.counts("dx"),
                    dy: self.counts("dy"),
                    duration: self.moving_for(),
                }
            }
            "circle" => self.circle(),
            "curve" => {
                self.moves();
                Step::Curve {
                    dx: self.counts("dx"),
                    dy: self.counts("dy"),
                    c1x: self.counts("c1x"),
                    c1y: self.counts("c1y"),
                    c2x: self.counts("c2x"),
                    c2y: self.counts("c2y"),
                    duration: self.moving_for(),
                }
            }
            "move_to" => {
                self.reader.placed = true;
                let range = -(limits::PIXELS as i64)..=limits::PIXELS as i64;
                Step::MoveTo {
                    x: self.whole("x", None, range.clone()) as i32,
                    y: self.whole("y", None, range) as i32,
                }
            }
            "turn" => self.turn(),
            "scroll" => {
                let range = -(limits::NOTCHES as i64)..=limits::NOTCHES as i64;
                Step::Scroll {
                    dx: self.whole("dx", Some(0), range.clone()) as i32,
                    dy: self.whole("dy", Some(0), range) as i32,
                }
            }
            "together" => Step::Together {
                steps: self.steps(),
            },
            // The only other action.
            _ => Step::Repeat {
                count: self.whole("count", None, 1..=limits::STEPS_AFTER_REPEATS as i64) as u64,
                steps: self.steps(),
            },
        }
    }

    fn circle(&mut self) -> Step {
        self.moves();
        let radius = self.number("radius", None);
        // Its far side is two radii away.
        let most = limits::COUNTS / 2;
        if let Some(radius) = radius {
            if radius <= 0.0 {
                self.wrong(
                    "radius",
                    "`radius` must be more than 0, such as radius = 100",
                );
            } else if radius > most as f64 {
                let most = limits::grouped(most);
                self.wrong("radius", format!("`radius` can be {most} at most, as the far side is twice as far. Make it smaller"));
            }
        }
        let turns = self.number("turns", Some(math::default_turns()));
        let start = self.number("start_degrees", Some(0.0));
        if let (Some(turns), Some(start)) = (turns, start) {
            if turns <= 0.0 {
                self.wrong(
                    "turns",
                    "`turns` must be more than 0. Set clockwise = false to go the other way",
                );
            } else if !(turns * std::f64::consts::TAU + start.to_radians().abs()).is_finite() {
                self.wrong("turns", "`turns` is too big. Use fewer turns");
            }
        }
        Step::Circle {
            radius: radius.unwrap_or(1.0),
            turns: turns.unwrap_or(1.0),
            start_degrees: start.unwrap_or(0.0),
            clockwise: self.boolean("clockwise", math::default_true()),
            duration: self.moving_for(),
        }
    }

    fn turn(&mut self) -> Step {
        self.moves();
        let [yaw, pitch] = ["yaw", "pitch"].map(|name| {
            let degrees = self.number(name, Some(0.0)).unwrap_or(0.0);
            let scale = self.reader.scale;
            if (degrees * scale).abs() > limits::COUNTS as f64 {
                let most = limits::grouped(limits::COUNTS);
                self.wrong(name, format!("`{name}` comes to more than {most} counts at {scale} per degree. Use a smaller angle, or split the turn"));
            }
            degrees
        });
        Step::Turn {
            yaw,
            pitch,
            duration: self.moving_for(),
        }
    }

    /// Notes movement, which in a positioned template needs a `move_to` first.
    fn moves(&mut self) {
        if !self.reader.placed {
            self.reader
                .unplaced_motion
                .get_or_insert_with(|| self.place.clone());
        }
    }

    fn take(&mut self, name: &'static str) -> Option<&'t Spanned<DeValue<'i>>> {
        self.known.push(name);
        self.table.get(name)
    }

    fn problem_at(&mut self, at: usize, message: impl std::fmt::Display) {
        let line = self.reader.lines.of(at);
        self.reader
            .report
            .add(line, format!("{}: {message}", self.place.name));
    }

    /// Blames a setting's value, or the step if it isn't written.
    fn wrong(&mut self, name: &str, message: impl std::fmt::Display) {
        match self.table.get(name) {
            Some(value) => self.problem_at(value.span().start, message),
            None => self.about_step(message),
        }
    }

    fn about_step(&mut self, message: impl std::fmt::Display) {
        self.reader
            .report
            .add(self.place.line, format!("{}: {message}", self.place.name));
    }

    fn missing(&mut self, name: &'static str, example: &str) {
        self.wrong(name, format!("`{name}` is missing. Add {name} = {example}"));
    }

    fn number(&mut self, name: &'static str, default: Option<f64>) -> Option<f64> {
        let Some(value) = self.take(name) else {
            if default.is_none() {
                self.missing(name, if name.ends_with('y') { "0" } else { "100" });
            }
            return default;
        };
        let found = number(value.get_ref()).filter(|n| n.is_finite());
        if found.is_none() {
            self.wrong(
                name,
                format!("`{name}` must be an ordinary number without quotes, such as {name} = 100"),
            );
        }
        found
    }

    fn counts(&mut self, name: &'static str) -> f64 {
        let counts = self.number(name, None).unwrap_or(0.0);
        if counts.abs() > limits::COUNTS as f64 {
            let most = limits::grouped(limits::COUNTS);
            self.wrong(
                name,
                format!("`{name}` can be {most} at most, either way. Split it into shorter steps"),
            );
        }
        counts
    }

    fn whole(
        &mut self,
        name: &'static str,
        default: Option<i64>,
        range: RangeInclusive<i64>,
    ) -> i64 {
        let fallback = default.unwrap_or(*range.start());
        let Some(value) = self.take(name) else {
            if default.is_none() {
                self.missing(name, if name == "count" { "2" } else { "100" });
            }
            return fallback;
        };
        let found = match value.get_ref() {
            DeValue::Integer(n) => i64::from_str_radix(n.as_str(), n.radix())
                .ok()
                .filter(|n| range.contains(n)),
            _ => None,
        };
        found.unwrap_or_else(|| {
            let end = |n: i64| {
                let sign = if n < 0 { "-" } else { "" };
                format!("{sign}{}", limits::grouped(n.unsigned_abs()))
            };
            let (from, to) = (end(*range.start()), end(*range.end()));
            self.wrong(
                name,
                format!("`{name}` must be a whole number from {from} to {to}, without quotes"),
            );
            fallback
        })
    }

    fn boolean(&mut self, name: &'static str, default: bool) -> bool {
        let Some(value) = self.take(name) else {
            return default;
        };
        value.get_ref().as_bool().unwrap_or_else(|| {
            self.wrong(
                name,
                format!("`{name}` must be true or false, without quotes"),
            );
            default
        })
    }

    fn duration(&mut self, name: &'static str, default: Option<String>) -> String {
        let Some(value) = self.take(name) else {
            return default.unwrap_or_else(|| {
                self.missing(name, "\"1s\"");
                String::new()
            });
        };
        let Some(text) = value.get_ref().as_str() else {
            self.wrong(
                name,
                format!(
                    "`{name}` must be in double quotes with a unit, such as {name} = \"250ms\""
                ),
            );
            return String::new();
        };
        match hints::duration(text) {
            Ok(_) => text.to_string(),
            Err(why) => {
                self.wrong(name, format!("`{name}` {why}"));
                String::new()
            }
        }
    }

    fn moving_for(&mut self) -> String {
        let text = self.duration("duration", None);
        if hints::duration(&text) == Ok(0) {
            self.wrong(
                "duration",
                "movement can't take zero time. Use a duration such as \"100ms\"",
            );
        }
        text
    }

    /// A list's items, or none if it isn't a list.
    fn list(&mut self, name: &'static str, example: &str) -> Vec<&'t Spanned<DeValue<'i>>> {
        let Some(value) = self.take(name) else {
            return Vec::new();
        };
        match value.get_ref() {
            DeValue::Array(list) => list.iter().collect(),
            _ => {
                self.wrong(
                    name,
                    format!(
                        "`{name}` must be a list in square brackets, such as {name} = {example}"
                    ),
                );
                Vec::new()
            }
        }
    }

    fn inputs(&mut self) -> (Vec<Key>, Vec<MouseButton>) {
        let keys = self.list("keys", "[\"KeyW\"]");
        let buttons = self.list("buttons", "[\"left\"]");
        let both = [&keys[..], &buttons[..]].concat();
        if both.is_empty() {
            self.about_step(format!(
                "a {} needs a key or button. Add keys = [\"KeyE\"] or buttons = [\"left\"]",
                self.action
            ));
        } else if both.len() > limits::INPUTS {
            let most = limits::INPUTS;
            self.problem_at(
                both[most].span().start,
                format!(
                    "a step can have {most} keys and buttons at most. Put the rest in another step"
                ),
            );
            return (Vec::new(), Vec::new());
        }
        let keys = self.named(&keys, "key", Key::from_name, hints::key);
        let find = |text: &str| BUTTONS.iter().find(|b| b.1 == text).map(|b| b.0);
        let buttons = self.named(&buttons, "button", find, hints::button);
        (keys, buttons)
    }

    fn named<T: Copy + PartialEq>(
        &mut self,
        items: &[&Spanned<DeValue>],
        what: &str,
        find: impl Fn(&str) -> Option<T>,
        hint: fn(&str) -> String,
    ) -> Vec<T> {
        let mut found = Vec::new();
        for item in items {
            let at = item.span().start;
            let Some(text) = item.get_ref().as_str() else {
                self.problem_at(at, format!("each {what} must be a name in double quotes"));
                continue;
            };
            match find(text) {
                None => self.problem_at(
                    at,
                    format!("unknown {what} \"{}\". {}", short(text), hint(text)),
                ),
                Some(named) if found.contains(&named) => self.problem_at(
                    at,
                    format!("\"{}\" is listed twice. Take one out", short(text)),
                ),
                Some(named) => found.push(named),
            }
        }
        found
    }

    fn steps(&mut self) -> Vec<Step> {
        let example = "[{ action = \"wait\", duration = \"1s\" }]";
        if !self.table.contains_key("steps") {
            self.known.push("steps");
            self.missing("steps", example);
            return Vec::new();
        }
        let items = self.list("steps", example);
        items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let number = format!("{}.{}", self.number, i + 1);
                self.reader.step(item, &number).map(|(step, _)| step)
            })
            .collect()
    }

    fn refuse_the_rest(&mut self) {
        for key in self.table.keys() {
            let name: &str = key.get_ref();
            if self.known.contains(&name) {
                continue;
            }
            let fix = if ["format", "description", "units_per_degree"].contains(&name) {
                "File settings go above the first [[steps]]".to_string()
            } else {
                format!("A {} takes only {}", self.action, self.known.join(", "))
            };
            self.problem_at(
                key.span().start,
                format!("unknown setting `{}`. {fix}", short(name)),
            );
        }
    }
}
