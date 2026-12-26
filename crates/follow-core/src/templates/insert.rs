//! Adding a template's steps to a preset. Steps are copies, so changing or
//! removing the template later never changes the preset.

use super::Template;
use crate::preset::{MouseMode, Preset};
use anyhow::{bail, Result};

/// A preset with a template added, and anything to say about it.
#[derive(Debug)]
pub struct Inserted {
    pub preset: Preset,
    pub note: Option<String>,
}

/// Adds `template`'s steps to the end of `target`'s. `has_recording` says
/// whether the preset plays a recording now, which steps would take over from.
/// `units` is the calibration to use for turns where the preset has none. A
/// refusal says why; "Use as new preset" is always the way round it.
pub fn insert(
    target: &Preset,
    has_recording: bool,
    template: &Template,
    units: Option<f64>,
) -> Result<Inserted> {
    if target.uses_chain() {
        bail!("this preset is a chain, which plays other presets instead of steps");
    }
    let positioned = template.positioned();
    let has_steps = target.uses_script();
    let mut preset = target.clone();
    let mut note = None;
    let takes_over =
        "It now plays steps instead of its recording. Clear steps goes back to the recording.";
    match (has_steps, has_recording, target.mouse_mode) {
        // Nothing in it, so it takes the template's mode.
        (false, false, _) => {
            preset.mouse_mode = if positioned {
                MouseMode::Absolute
            } else {
                MouseMode::Relative
            };
        }
        (_, _, MouseMode::Relative) if positioned => bail!(
            "this template is at screen positions, and this preset moves from wherever the pointer is, so there's nothing to place it by"
        ),
        (true, _, _) => {}
        (false, true, MouseMode::Relative) => note = Some(takes_over.to_string()),
        (false, true, MouseMode::Absolute) => {
            if !positioned && template.moves() {
                bail!(
                    "this template moves from wherever the pointer is, and this preset plays screen positions"
                );
            }
            note = Some(takes_over.to_string());
        }
    }
    if template.turns() && preset.units_per_degree.is_none() {
        match units.or(template.units_per_degree) {
            Some(u) => preset.units_per_degree = Some(u),
            None => bail!(
                "this template turns, so it needs the mouse counts per degree for your game: give a value"
            ),
        }
    }
    preset.steps.extend(template.steps.iter().cloned());
    // Compiling it all checks it, as steps continue from where the last left off.
    preset.validate()?;
    Ok(Inserted { preset, note })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Step;

    fn line() -> Template {
        Template {
            description: String::new(),
            units_per_degree: None,
            steps: vec![Step::Line {
                dx: 10.0,
                dy: 0.0,
                duration: "100ms".into(),
            }],
        }
    }

    fn placed() -> Template {
        Template {
            steps: [vec![Step::MoveTo { x: 5, y: 5 }], line().steps].concat(),
            ..line()
        }
    }

    fn wait() -> Template {
        Template {
            steps: vec![Step::Wait {
                duration: "1s".into(),
            }],
            ..line()
        }
    }

    fn turn(units: Option<f64>) -> Template {
        Template {
            units_per_degree: units,
            steps: vec![Step::Turn {
                yaw: 90.0,
                pitch: 0.0,
                duration: "1s".into(),
            }],
            ..line()
        }
    }

    fn with(mode: MouseMode, steps: Vec<Step>) -> Preset {
        Preset {
            mouse_mode: mode,
            steps,
            ..Preset::default()
        }
    }

    #[test]
    fn an_empty_preset_takes_the_templates_mode() {
        let empty = Preset::default();
        let a = insert(&empty, false, &line(), None).unwrap().preset;
        assert_eq!(a.mouse_mode, MouseMode::Relative);
        let b = insert(&empty, false, &placed(), None).unwrap().preset;
        assert_eq!(b.mouse_mode, MouseMode::Absolute);
        assert_eq!(b.steps, placed().steps);
    }

    #[test]
    fn relative_steps_take_more_from_the_pointer_but_not_positions() {
        let p = with(MouseMode::Relative, line().steps);
        let out = insert(&p, false, &line(), None).unwrap().preset;
        assert_eq!(out.steps.len(), 2);
        assert!(insert(&p, false, &placed(), None).is_err());
    }

    #[test]
    fn absolute_steps_continue_from_the_last_position() {
        let p = with(MouseMode::Absolute, placed().steps);
        assert!(insert(&p, false, &line(), None).is_ok());
        assert!(insert(&p, false, &placed(), None).is_ok());
        // Nothing placed yet to move from.
        let nowhere = with(MouseMode::Absolute, wait().steps);
        assert!(insert(&nowhere, false, &line(), None).is_err());
    }

    #[test]
    fn a_recording_is_taken_over_only_where_it_can_play() {
        let rel = with(MouseMode::Relative, Vec::new());
        let out = insert(&rel, true, &line(), None).unwrap();
        assert!(out.note.is_some());
        assert_eq!(
            out.preset.mouse_mode,
            MouseMode::Relative,
            "never changes under a recording"
        );
        assert!(insert(&rel, true, &placed(), None).is_err());

        let abs = with(MouseMode::Absolute, Vec::new());
        assert!(insert(&abs, true, &line(), None).is_err());
        assert!(insert(&abs, true, &wait(), None).unwrap().note.is_some());
        assert!(insert(&abs, true, &placed(), None).is_ok());
    }

    #[test]
    fn a_chain_is_refused() {
        let mut chain = Preset::default();
        chain.chain.push(crate::preset::ChainItem {
            preset: "x".into(),
            count: 1,
            gap_ms: 0,
        });
        assert!(insert(&chain, false, &line(), None).is_err());
    }

    #[test]
    fn turns_use_the_presets_calibration_then_the_given_then_the_templates() {
        let own = Preset {
            units_per_degree: Some(2.0),
            ..Preset::default()
        };
        let out = insert(&own, false, &turn(Some(9.0)), Some(5.0))
            .unwrap()
            .preset;
        assert_eq!(out.units_per_degree, Some(2.0), "never overwritten");
        let out = insert(&Preset::default(), false, &turn(Some(9.0)), Some(5.0))
            .unwrap()
            .preset;
        assert_eq!(out.units_per_degree, Some(5.0));
        let out = insert(&Preset::default(), false, &turn(Some(9.0)), None)
            .unwrap()
            .preset;
        assert_eq!(out.units_per_degree, Some(9.0));
        assert!(insert(&Preset::default(), false, &turn(None), None).is_err());
    }

    #[test]
    fn a_refusal_changes_nothing() {
        let p = with(MouseMode::Relative, line().steps);
        let before = p.clone();
        let _ = insert(&p, false, &placed(), None);
        assert_eq!(p, before);
    }
}
