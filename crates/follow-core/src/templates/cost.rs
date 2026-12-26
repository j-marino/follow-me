//! What a template would cost to compile, worked out from the steps as written
//! so that nothing is expanded to find out.

use super::format::Report;
use super::limits::{self, grouped};
use super::step::Place;
use crate::duration::parse_us;
use crate::math::{Step, MOTION_INTERVAL_US};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Cost {
    steps: u64,
    samples: u64,
    /// Events other than movement, which is counted once compiled.
    inputs: u64,
    time: u64,
}

impl Cost {
    fn then(self, next: Cost) -> Cost {
        Cost {
            steps: self.steps.saturating_add(next.steps),
            samples: self.samples.saturating_add(next.samples),
            inputs: self.inputs.saturating_add(next.inputs),
            time: self.time.saturating_add(next.time),
        }
    }

    fn times(self, count: u64) -> Cost {
        Cost {
            // An empty repeat still takes work for each time round.
            steps: self.steps.max(1).saturating_mul(count),
            samples: self.samples.saturating_mul(count),
            inputs: self.inputs.saturating_mul(count),
            time: self.time.saturating_mul(count),
        }
    }
}

fn lasts(duration: &str) -> u64 {
    parse_us(duration).unwrap_or(0)
}

pub(super) fn of(step: &Step) -> Cost {
    let one = Cost {
        steps: 1,
        ..Cost::default()
    };
    let moving = |duration: &str| Cost {
        samples: (lasts(duration) / MOTION_INTERVAL_US).max(1),
        time: lasts(duration),
        ..one
    };
    let pressing = |count: usize, duration: &str| Cost {
        inputs: count as u64 * 2,
        time: lasts(duration),
        ..one
    };
    match step {
        Step::Wait { duration } => Cost {
            time: lasts(duration),
            ..one
        },
        Step::Hold {
            keys,
            buttons,
            duration,
        } => pressing(keys.len() + buttons.len(), duration),
        Step::Tap {
            keys,
            buttons,
            hold,
        } => pressing(keys.len() + buttons.len(), hold),
        Step::Line { duration, .. }
        | Step::Circle { duration, .. }
        | Step::Curve { duration, .. }
        | Step::Turn { duration, .. } => moving(duration),
        Step::MoveTo { .. } | Step::Scroll { .. } => Cost { inputs: 1, ..one },
        Step::Together { steps } => steps.iter().map(of).fold(one, |all, child| Cost {
            time: all.time.max(child.time),
            ..all.then(child)
        }),
        Step::Repeat { count, steps } => one.then(
            steps
                .iter()
                .map(of)
                .fold(Cost::default(), Cost::then)
                .times(*count),
        ),
    }
}

/// Blames each limit on the step that takes the template past it.
pub(super) fn check(costs: &[Cost], placed_at: &[Place], report: &mut Report) {
    let mut so_far = Cost::default();
    for (cost, place) in costs.iter().zip(placed_at) {
        let before = so_far;
        so_far = so_far.then(*cost);
        let passed = |was: u64, now: u64, limit: u64| was <= limit && now > limit;
        let mut over = |what: String| {
            report.add(place.line, format!("{}: {what}", place.name));
        };
        if passed(before.steps, so_far.steps, limits::STEPS_AFTER_REPEATS) {
            let most = grouped(limits::STEPS_AFTER_REPEATS);
            over(format!("this takes it over {most} steps after repeats. Lower a count, and set the preset to repeat instead"));
        }
        if passed(before.samples, so_far.samples, limits::SAMPLES) {
            let most = grouped(limits::SAMPLES);
            over(format!("this takes it over {most} motion samples, which are one for each 8 ms moving. Shorten the movement, or lower a count"));
        }
        if passed(before.inputs, so_far.inputs, limits::EVENTS) {
            let most = grouped(limits::EVENTS);
            over(format!("this takes it over {most} events. Lower a count"));
        }
        if passed(before.time, so_far.time, limits::HOURS * 3_600_000_000) {
            let most = limits::HOURS;
            over(format!("this takes it over {most} hours, the longest a template can be. Shorten it, and set the preset to repeat instead"));
        }
    }
}

/// The step to blame for what's only known once it's compiled.
pub(super) fn heaviest<'p>(costs: &[Cost], placed_at: &'p [Place]) -> Option<&'p Place> {
    costs
        .iter()
        .zip(placed_at)
        .max_by_key(|(cost, _)| cost.samples.saturating_add(cost.inputs))
        .map(|(_, place)| place)
}
