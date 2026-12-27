//! Templates: math steps kept as files to add to presets. They come from other
//! people, so everything in one is untrusted until [`parse`] has checked it.

mod cost;
pub(crate) mod files;
mod format;
mod hints;
mod ids;
mod insert;
pub mod limits;
mod removed;
mod scan;
mod sharing;
mod starter;
mod step;
mod store;
mod summary;
#[cfg(test)]
// Tests set up files directly; only saves need to be atomic.
#[allow(clippy::disallowed_methods)]
mod tests;
mod text;

pub use files::{read_file, read_limited, replace_file};
pub use format::{parse, Problem, Problems, FORMAT};
pub use ids::Id;
pub use insert::{insert, Inserted};
pub use removed::Removed;
pub use scan::{Entry, Scan, State};
pub use sharing::{Exported, Imported, OnTaken};
pub use starter::STARTERS;
pub use store::{Added, Found, Installed, Kind, TemplateStore};
pub use summary::{summary, MousePath, Summary};
pub use text::{shown, shown_lines};

use crate::keys::KEYS;
use crate::math::{self, Step};
use crate::preset::{MouseMode, Preset};
use anyhow::{bail, Result};
use serde::Serialize;

/// The schema's example, which has every kind of thing an agent usually needs.
pub const EXAMPLE: &str = r#"format = 1
description = "Walk forward while turning right, interact, then click twice"
units_per_degree = 6.667 # for turn: measure it for each game

[[steps]]
action = "together"
steps = [
  { action = "hold", keys = ["KeyW"], duration = "1s" },
  { action = "turn", yaw = 90, duration = "1s" },
]

[[steps]]
action = "tap"
keys = ["KeyE"]

[[steps]]
action = "wait"
duration = "500ms"

[[steps]]
action = "repeat"
count = 2
steps = [
  { action = "tap", buttons = ["left"], hold = "30ms" },
  { action = "wait", duration = "200ms" },
]
"#;

#[derive(Clone, Debug, PartialEq)]
pub struct Template {
    pub description: String,
    /// A starting value for turn steps, measured on the author's setup.
    pub units_per_degree: Option<f64>,
    pub steps: Vec<Step>,
}

#[derive(Serialize)]
struct TemplateFile<'a> {
    format: u32,
    #[serde(skip_serializing_if = "str::is_empty")]
    description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    units_per_degree: Option<f64>,
    steps: &'a [Step],
}

impl Template {
    /// A preset's chosen steps, in their order. `chosen` is given each one's
    /// number, from 1.
    pub fn from_preset(preset: &Preset, chosen: impl Fn(usize) -> bool) -> Result<Template> {
        if preset.uses_chain() {
            bail!("a chain has no steps of its own to save: save one from the presets it plays");
        }
        if !preset.uses_script() {
            bail!("that preset has no math steps to save: give it some, or write the template as a file");
        }
        let steps: Vec<Step> = preset
            .steps
            .iter()
            .enumerate()
            .filter(|(i, _)| chosen(i + 1))
            .map(|(_, step)| step.clone())
            .collect();
        let turns = any_step(&steps, &|step| matches!(step, Step::Turn { .. }));
        Ok(Template {
            description: String::new(),
            units_per_degree: preset.units_per_degree.filter(|_| turns),
            steps,
        })
    }

    /// As a file. [`parse`] still has to accept it, as a preset allows more.
    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string_pretty(&TemplateFile {
            format: FORMAT,
            description: &self.description,
            units_per_degree: self.units_per_degree,
            steps: &self.steps,
        })?)
    }

    /// A preset that plays this, with everything else at its default.
    pub fn to_preset(&self, units_per_degree: Option<f64>) -> Result<Preset> {
        let units = units_per_degree.or(self.units_per_degree);
        if self.turns() {
            let Some(scale) = units else {
                bail!("this template turns and has no units_per_degree, so give one: follow-me templates use ... --units-per-degree 6.667");
            };
            let most = limits::COUNTS as f64;
            let too_far = any_step(&self.steps, &|step| {
                matches!(step, Step::Turn { yaw, pitch, .. }
                    if (yaw * scale).abs() > most || (pitch * scale).abs() > most)
            });
            if too_far {
                bail!(
                    "at {scale} counts per degree a turn comes to more than {} counts: give a smaller --units-per-degree",
                    limits::grouped(limits::COUNTS)
                );
            }
        }
        let preset = Preset {
            mouse_mode: if self.positioned() {
                MouseMode::Absolute
            } else {
                MouseMode::Relative
            },
            units_per_degree: units,
            steps: self.steps.clone(),
            ..Preset::default()
        };
        preset.validate()?;
        Ok(preset)
    }

    /// Whether it's at screen positions. Any other starts from the pointer.
    pub fn positioned(&self) -> bool {
        math::has_move_to(&self.steps)
    }

    pub fn turns(&self) -> bool {
        any_step(&self.steps, &|step| matches!(step, Step::Turn { .. }))
    }

    pub fn moves(&self) -> bool {
        any_step(&self.steps, &|step| {
            matches!(
                step,
                Step::Line { .. } | Step::Circle { .. } | Step::Curve { .. } | Step::Turn { .. }
            )
        })
    }
}

fn any_step(steps: &[Step], is: &dyn Fn(&Step) -> bool) -> bool {
    steps.iter().any(|step| {
        is(step)
            || match step {
                Step::Together { steps } | Step::Repeat { steps, .. } => any_step(steps, is),
                _ => false,
            }
    })
}

/// Everything needed to write a template, with the agent's route first.
pub fn schema() -> String {
    let keys: Vec<String> = KEYS
        .chunks(8)
        .map(|row| row.iter().map(|key| key.name).collect::<Vec<_>>().join(" "))
        .collect();
    // A checkout can have CRLF.
    include_str!("schema.md")
        .replace("\r\n", "\n")
        .replace("{{example}}", EXAMPLE.trim_end())
        .replace("{{keys}}", &keys.join("\n"))
}
