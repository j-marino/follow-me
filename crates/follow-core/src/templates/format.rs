//! The template format. A file is checked before any tree is built from it and
//! before anything in it is expanded, and each problem is blamed on its own line,
//! as serde would blame them all on the first step.

use super::cost::{self, Cost};
use super::step::Reader;
use super::text::{redirects, short, shown};
use super::{limits, Template};
use crate::math;
use crate::recording::Recording;
use crate::toml_guard::{first_fault, Dotted, Fault};
use std::fmt;
use toml::de::{DeTable, DeValue};
use toml::Spanned;

pub const FORMAT: u32 = 1;

/// Past this many, more are only counted.
const KEPT: usize = 1_000;

/// One thing wrong with a template. It's shown escaped, as it quotes the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub source: String,
    pub line: Option<usize>,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&shown(&self.source))?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
        }
        write!(f, ": {}", shown(&self.message))
    }
}

/// Everything wrong with a template, as one error.
#[derive(Debug)]
pub struct Problems(pub Vec<Problem>);

impl fmt::Display for Problems {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, problem) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("\n")?;
            }
            write!(f, "{problem}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Problems {}

/// Which line each byte is on.
pub(super) struct Lines(Vec<usize>);

impl Lines {
    fn new(text: &str) -> Self {
        Lines(text.match_indices('\n').map(|(at, _)| at).collect())
    }

    pub fn of(&self, at: usize) -> usize {
        self.0.partition_point(|&newline| newline < at) + 1
    }
}

/// The problems found so far. The first are kept and the rest counted, as a
/// file can have a hundred thousand.
pub(super) struct Report {
    source: String,
    kept: Vec<Problem>,
    count: usize,
}

impl Report {
    fn new(source: &str) -> Self {
        Report {
            source: source.to_string(),
            kept: Vec::new(),
            count: 0,
        }
    }

    pub fn add(&mut self, line: impl Into<Option<usize>>, message: impl Into<String>) {
        self.count += 1;
        if self.kept.len() < KEPT {
            self.kept.push(Problem {
                source: self.source.clone(),
                line: line.into(),
                message: message.into(),
            });
        }
    }

    fn finish(mut self) -> Vec<Problem> {
        self.kept.sort_by_key(|problem| problem.line);
        self.kept.truncate(limits::PROBLEMS);
        let unseen = self.count - self.kept.len();
        if unseen > 0 {
            self.kept.push(Problem {
                source: self.source,
                line: None,
                message: format!(
                    "{unseen} more problems aren't shown. Fix these, then check it again"
                ),
            });
        }
        self.kept
    }
}

/// Checks a template file. `source_name` is what its problems call it.
pub fn parse(source_name: &str, bytes: &[u8]) -> Result<Template, Vec<Problem>> {
    compiled(source_name, bytes).map(|(template, _)| template)
}

/// [`parse`], with the script that checking it made.
pub(super) fn compiled(
    source_name: &str,
    bytes: &[u8],
) -> Result<(Template, Recording), Vec<Problem>> {
    let mut report = Report::new(source_name);
    match read(bytes, &mut report) {
        Some(read) if report.count == 0 => Ok(read),
        _ => Err(report.finish()),
    }
}

fn read(bytes: &[u8], report: &mut Report) -> Option<(Template, Recording)> {
    let text = decode(bytes, report)?;
    let lines = Lines::new(text);
    if !safe_to_parse(text, &lines, report) {
        return None;
    }
    let table = tree(text, &lines, report)?;
    let root = table.get_ref();
    if !format_is_known(root, &lines, report) {
        return None;
    }
    let description = description(root, &lines, report);
    let units_per_degree = calibration(root, &lines, report);
    for key in root.keys() {
        let name: &str = key.get_ref();
        if !["format", "description", "units_per_degree", "steps"].contains(&name) {
            let fix = if name == "name" {
                "A template's name is its file's name, so take this out"
            } else {
                "A template only has format, description, units_per_degree and steps. A step's own settings go below its [[steps]]"
            };
            report.add(
                lines.of(key.span().start),
                format!("unknown setting `{}`. {fix}", short(name)),
            );
        }
    }
    let read = Reader::read(root, units_per_degree, &lines, report);
    let costs: Vec<Cost> = read.steps.iter().map(cost::of).collect();
    cost::check(&costs, &read.placed_at, report);
    if report.count > 0 {
        return None;
    }

    let positioned = math::has_move_to(&read.steps);
    let scale = Some(units_per_degree.unwrap_or(1.0));
    // There's at least one step, or that was a problem.
    let blamed = cost::heaviest(&costs, &read.placed_at)?;
    let recording = match math::compile_with(&read.steps, scale, positioned) {
        Ok(recording) => recording,
        Err(e) => {
            // Around the cause are the steps' numbers again, and under it can be
            // an overflow that says nothing to whoever wrote the file.
            let why = e
                .chain()
                .filter(|cause| !cause.is::<std::num::TryFromIntError>())
                .last()
                .map(ToString::to_string)
                .unwrap_or_default();
            report.add(
                blamed.line,
                format!("{}: {}. Use shorter or fewer steps", blamed.name, why),
            );
            return None;
        }
    };
    if recording.events.len() as u64 > limits::EVENTS {
        report.add(
            blamed.line,
            format!(
                "{}: the steps make {} events, over the limit of {}. Lower a count, or shorten the movement",
                blamed.name,
                limits::grouped(recording.events.len() as u64),
                limits::grouped(limits::EVENTS)
            ),
        );
        return None;
    }
    let template = Template {
        description,
        units_per_degree,
        steps: read.steps,
    };
    Some((template, recording))
}

fn decode<'a>(bytes: &'a [u8], report: &mut Report) -> Option<&'a str> {
    if bytes.len() > limits::BYTES {
        report.add(
            None,
            "this is over 1 MiB, the most a template can be. Split it into several, or use repeat for what's repeated",
        );
        return None;
    }
    // With no mark at the start, UTF-16 has a zero beside the first letter.
    let utf16 = bytes.starts_with(&[0xff, 0xfe])
        || bytes.starts_with(&[0xfe, 0xff])
        || (bytes.len() > 1 && (bytes[0] == 0) != (bytes[1] == 0));
    if utf16 {
        report.add(1, "this is UTF-16: save it as UTF-8");
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text.strip_prefix('\u{feff}').unwrap_or(text)),
        Err(e) => {
            let before = bytes[..e.valid_up_to()]
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            report.add(before + 1, "this isn't UTF-8 text: save it as UTF-8");
            None
        }
    }
}

fn safe_to_parse(text: &str, lines: &Lines, report: &mut Report) -> bool {
    // Two for each level's list and table, and one for a list of keys inside.
    let depth = limits::LEVELS * 2 + 1;
    let Some((at, fault)) = first_fault(text, depth, Dotted::Nowhere) else {
        return true;
    };
    let message = match fault {
        Fault::Dotted => {
            "dotted names can't be used. Write each setting on a line of its own, such as count = 2".to_string()
        }
        Fault::TooDeep => format!(
            "this is nested too deeply. Steps can be {} levels deep, so take some out of their together or repeat",
            limits::LEVELS
        ),
    };
    report.add(lines.of(at), message);
    false
}

fn tree<'a>(text: &'a str, lines: &Lines, report: &mut Report) -> Option<Spanned<DeTable<'a>>> {
    let (table, errors) = DeTable::parse_recoverable(text);
    if errors.is_empty() {
        return Some(table);
    }
    let mut last = None;
    for error in errors {
        // An error at the very end is on the last line, rather than after it.
        let line = error
            .span()
            .map(|span| lines.of(span.start.min(text.len().saturating_sub(1))));
        // The rest on a line follow from the first.
        if line == last && last.is_some() {
            continue;
        }
        last = line;
        let fix = match error.message() {
            "duplicate key" => {
                "Give each setting once, and start each step with its own [[steps]]"
            }
            _ => "Write settings as name = value, with text in double quotes, such as duration = \"1s\"",
        };
        report.add(
            line,
            format!("this isn't valid TOML: {}. {fix}", error.message()),
        );
    }
    None
}

/// False if there's no point reading on, as it's from a newer follow-me.
fn format_is_known(root: &DeTable, lines: &Lines, report: &mut Report) -> bool {
    let Some(value) = root.get("format") else {
        report.add(
            1,
            "`format` is missing. Put format = 1 at the top, above the first [[steps]]",
        );
        return true;
    };
    let line = lines.of(value.span().start);
    let number = match value.get_ref() {
        DeValue::Integer(n) => i128::from_str_radix(n.as_str(), n.radix()).ok(),
        _ => None,
    };
    match number {
        Some(n) if n == i128::from(FORMAT) => true,
        Some(n) if n > i128::from(FORMAT) => {
            report.add(
                line,
                format!("this needs a newer follow-me: it's format {n}, and this one reads format {FORMAT}"),
            );
            false
        }
        _ => {
            report.add(
                line,
                format!("`format` must be {FORMAT}. Write format = {FORMAT}"),
            );
            true
        }
    }
}

fn description(root: &DeTable, lines: &Lines, report: &mut Report) -> String {
    let Some(value) = root.get("description") else {
        return String::new();
    };
    let line = lines.of(value.span().start);
    let Some(text) = value.get_ref().as_str() else {
        report.add(
            line,
            "`description` must be text in double quotes, such as description = \"Walk forward\"",
        );
        return String::new();
    };
    if let Some(bad) = text.chars().find(|&c| c.is_control() || redirects(c)) {
        report.add(
            line,
            format!(
                "`description` must be one line of plain text. Take out {}",
                bad.escape_unicode()
            ),
        );
    } else if text.chars().count() > limits::DESCRIPTION_CHARS {
        report.add(
            line,
            format!(
                "`description` can be {} characters at most. Shorten it",
                limits::DESCRIPTION_CHARS
            ),
        );
    } else {
        return text.to_string();
    }
    String::new()
}

fn calibration(root: &DeTable, lines: &Lines, report: &mut Report) -> Option<f64> {
    let value = root.get("units_per_degree")?;
    let units = super::step::number(value.get_ref()).filter(|n| n.is_finite() && *n > 0.0);
    if units.is_none() {
        report.add(
            lines.of(value.span().start),
            "`units_per_degree` must be a number above 0, such as units_per_degree = 6.667",
        );
    }
    units
}
