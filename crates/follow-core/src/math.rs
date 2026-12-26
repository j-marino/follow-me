//! "Math mode": input described exactly rather than performed by hand.
//!
//! A script is a list of [`Step`]s compiled into an ordinary [`Recording`], so
//! the player treats it like any other. Motion uses cumulative rounding, so a
//! line's deltas add up to exactly its length and a full circle to exactly
//! zero. Repeating them can't build up drift the way hand-made turns do.

use crate::duration::parse_us;
use crate::event::{InputEvent, MouseButton, TimedEvent};
use crate::keys::{Key, KEYS};
use crate::recording::{Header, Recording};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Time between motion updates (125 Hz), a common mouse polling rate.
pub const MOTION_INTERVAL_US: u64 = 8_000;
/// Stops a mistake like a huge repeat count from exhausting memory.
const MAX_EVENTS: usize = 2_000_000;
/// Limits preparation work too, as a repeat of waits makes no events at all.
const MAX_WORK: u64 = 2_000_000;
/// Motion worked out and inputs sorted over a whole script, even if they end up
/// making no events, as a file can hide hours of that in a few lines.
const MAX_SAMPLES: u64 = 20_000_000;
/// The furthest one step can move, leaving room for any difference within `i32`.
const MAX_COUNTS: f64 = 1e9;
/// Closer than this to a whole count is whole, apart from floating point error.
const WHOLE: f64 = 1e-6;

pub(crate) fn default_tap() -> String {
    "50ms".into()
}
pub(crate) fn default_turns() -> f64 {
    1.0
}
pub(crate) fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    /// Do nothing for a while.
    Wait { duration: String },
    /// Hold keys and buttons down together for a while.
    Hold {
        #[serde(default)]
        keys: Vec<Key>,
        #[serde(default)]
        buttons: Vec<MouseButton>,
        duration: String,
    },
    /// Press and release, such as a key combination.
    Tap {
        #[serde(default)]
        keys: Vec<Key>,
        #[serde(default)]
        buttons: Vec<MouseButton>,
        #[serde(default = "default_tap")]
        hold: String,
    },
    /// Move the mouse in a perfectly straight line, in mouse counts.
    Line { dx: f64, dy: f64, duration: String },
    /// Move the mouse around a circle, starting from wherever it is. One whole
    /// turn returns exactly to the start.
    Circle {
        radius: f64,
        #[serde(default = "default_turns")]
        turns: f64,
        /// Where on the circle the pointer starts; 0 is the right-hand side.
        #[serde(default)]
        start_degrees: f64,
        #[serde(default = "default_true")]
        clockwise: bool,
        duration: String,
    },
    /// Move along a smooth curve to an end point. The control points shape it, and
    /// like the end point, they're relative to where the curve starts.
    Curve {
        dx: f64,
        dy: f64,
        c1x: f64,
        c1y: f64,
        c2x: f64,
        c2y: f64,
        duration: String,
    },
    /// Jump to a screen position. Only for presets in absolute mouse mode.
    MoveTo { x: i32, y: i32 },
    /// Turn by an angle, using the preset's `units_per_degree` calibration.
    Turn {
        #[serde(default)]
        yaw: f64,
        #[serde(default)]
        pitch: f64,
        duration: String,
    },
    /// Scroll by whole wheel detents; positive is up or right.
    Scroll {
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
    },
    /// Run steps at the same time, such as walking while turning.
    Together { steps: Vec<Step> },
    /// Run steps several times in a row.
    Repeat { count: u64, steps: Vec<Step> },
}

/// What to do about the mouse in a recording, as it plays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseCorrection {
    #[default]
    None,
    /// Adjust motion so each loop ends facing where it started.
    CloseLoop,
    /// Remove mouse motion, keeping keys and buttons.
    Remove,
}

fn duration_of(text: &str) -> Result<u64> {
    parse_us(text).with_context(|| format!("duration {text:?}"))
}

fn positive_duration(text: &str) -> Result<u64> {
    let d = duration_of(text)?;
    if d == 0 {
        bail!("duration must be longer than zero");
    }
    Ok(d)
}

fn finite(name: &str, value: f64) -> Result<f64> {
    if !value.is_finite() {
        bail!("{name} must be a number");
    }
    Ok(value)
}

/// State that carries through a whole script.
struct Ctx {
    units_per_degree: Option<f64>,
    absolute: bool,
    /// The first `move_to` written, for absolute motion. Motion needs one
    /// written before it, and any that plays before it starts from there.
    placed: Option<(i64, i64)>,
    /// The part of a count that rounding has held back, carried to the next step
    /// so that fractional steps add up exactly.
    carry: (f64, f64),
    work: u64,
    samples: u64,
}

impl Ctx {
    fn sample(&mut self, count: u64) -> Result<()> {
        self.samples = self.samples.saturating_add(count);
        if self.samples > MAX_SAMPLES {
            bail!("this script is too much work to prepare; shorten it, or loop it with [repeat]");
        }
        Ok(())
    }
}

fn known_keys(keys: &[Key]) -> Result<()> {
    match keys.iter().find(|key| !KEYS.iter().any(|k| k.hid == key.0)) {
        Some(key) => bail!("{key} isn't a key that can be played"),
        None => Ok(()),
    }
}

/// Emits motion along `path`, which maps progress (0 to 1) to an offset from
/// the start. Rounds the running total, not each delta, so error can't build up.
/// It's always relative here, and [`place`] turns it into positions.
fn motion(
    out: &mut Vec<TimedEvent>,
    ctx: &mut Ctx,
    start: u64,
    duration: u64,
    path: impl Fn(f64) -> (f64, f64),
) -> Result<()> {
    let steps = (duration / MOTION_INTERVAL_US).max(1);
    if steps > MAX_WORK {
        bail!("motion lasting this long is too large to prepare; shorten it and loop it with [repeat]");
    }
    ctx.sample(steps)?;
    if ctx.absolute && ctx.placed.is_none() {
        bail!("in absolute mouse mode, motion needs a move_to step before it");
    }
    let (mut sent_x, mut sent_y) = (0i64, 0i64);
    let mut at = ctx.carry;
    for i in 1..=steps {
        let (x, y) = path(i as f64 / steps as f64);
        if !(x.abs() <= MAX_COUNTS && y.abs() <= MAX_COUNTS) {
            bail!("that's too far to move in one step");
        }
        at = (ctx.carry.0 + x, ctx.carry.1 + y);
        let (target_x, target_y) = (at.0.round() as i64, at.1.round() as i64);
        let (dx, dy) = (target_x - sent_x, target_y - sent_y);
        if dx != 0 || dy != 0 {
            sent_x = target_x;
            sent_y = target_y;
            out.push(TimedEvent {
                // Exact fraction, and can't overflow as a wider type.
                t: start.saturating_add(
                    (u128::from(duration) * u128::from(i) / u128::from(steps)) as u64,
                ),
                event: InputEvent::MoveRel {
                    dx: i32::try_from(dx).context("that's too far to move at once")?,
                    dy: i32::try_from(dy).context("that's too far to move at once")?,
                },
            });
        }
    }
    let left = |at: f64, sent: i64| {
        let left = at - sent as f64;
        if left.abs() < WHOLE {
            0.0
        } else {
            left
        }
    };
    ctx.carry = (left(at.0, sent_x), left(at.1, sent_y));
    Ok(())
}

/// Turns an absolute script's motion into screen positions, in the order it
/// plays, so that movement at the same time combines.
fn place(events: &mut [TimedEvent], from: Option<(i64, i64)>) -> Result<()> {
    let mut cursor = from;
    for e in events {
        match e.event {
            InputEvent::MoveAbs { x, y } => cursor = Some((x.into(), y.into())),
            InputEvent::MoveRel { dx, dy } => {
                let Some((x, y)) = cursor else {
                    bail!("in absolute mouse mode, motion needs a move_to step before it");
                };
                let (x, y) = (x + i64::from(dx), y + i64::from(dy));
                cursor = Some((x, y));
                e.event = InputEvent::MoveAbs {
                    x: i32::try_from(x).context("that moves too far off the screen")?,
                    y: i32::try_from(y).context("that moves too far off the screen")?,
                };
            }
            _ => {}
        }
    }
    Ok(())
}

fn press(out: &mut Vec<TimedEvent>, t: u64, keys: &[Key], buttons: &[MouseButton], down: bool) {
    let keys = keys.iter().map(|&key| InputEvent::Key { key, down });
    let buttons = buttons
        .iter()
        .map(|&button| InputEvent::Button { button, down });
    let mut events: Vec<InputEvent> = keys.chain(buttons).collect();
    if !down {
        // Release in reverse, so modifiers come up last.
        events.reverse();
    }
    out.extend(events.into_iter().map(|event| TimedEvent { t, event }));
}

fn compile_step(step: &Step, start: u64, ctx: &mut Ctx, out: &mut Vec<TimedEvent>) -> Result<u64> {
    ctx.work += 1;
    if out.len() > MAX_EVENTS || ctx.work > MAX_WORK {
        bail!("this script is too large for one loop; use fewer repeats, or loop it with [repeat]");
    }
    Ok(match step {
        Step::Wait { duration } => start.saturating_add(duration_of(duration)?),
        Step::Hold {
            keys,
            buttons,
            duration,
        } => {
            if keys.is_empty() && buttons.is_empty() {
                bail!("hold needs at least one key or button");
            }
            known_keys(keys)?;
            ctx.sample((keys.len() + buttons.len()) as u64)?;
            let end = start.saturating_add(duration_of(duration)?);
            press(out, start, keys, buttons, true);
            press(out, end, keys, buttons, false);
            end
        }
        Step::Tap {
            keys,
            buttons,
            hold,
        } => {
            if keys.is_empty() && buttons.is_empty() {
                bail!("tap needs at least one key or button");
            }
            known_keys(keys)?;
            ctx.sample((keys.len() + buttons.len()) as u64)?;
            let end = start.saturating_add(duration_of(hold)?);
            press(out, start, keys, buttons, true);
            press(out, end, keys, buttons, false);
            end
        }
        Step::Line { dx, dy, duration } => {
            let (dx, dy) = (finite("dx", *dx)?, finite("dy", *dy)?);
            let d = positive_duration(duration)?;
            motion(out, ctx, start, d, |p| (dx * p, dy * p))?;
            start.saturating_add(d)
        }
        Step::Circle {
            radius,
            turns,
            start_degrees,
            clockwise,
            duration,
        } => {
            let r = finite("radius", *radius)?;
            if r <= 0.0 {
                bail!("radius must be greater than 0");
            }
            let turns = finite("turns", *turns)?;
            if turns <= 0.0 {
                bail!("turns must be greater than 0");
            }
            let a0 = finite("start_degrees", *start_degrees)?.to_radians();
            let d = positive_duration(duration)?;
            // Screen y points down, so increasing angle is already clockwise.
            let direction = if *clockwise { 1.0 } else { -1.0 };
            let sweep = turns * std::f64::consts::TAU * direction;
            motion(out, ctx, start, d, |p| {
                let a = a0 + sweep * p;
                (r * (a.cos() - a0.cos()), r * (a.sin() - a0.sin()))
            })?;
            start.saturating_add(d)
        }
        Step::Curve {
            dx,
            dy,
            c1x,
            c1y,
            c2x,
            c2y,
            duration,
        } => {
            let e = (finite("dx", *dx)?, finite("dy", *dy)?);
            let c1 = (finite("c1x", *c1x)?, finite("c1y", *c1y)?);
            let c2 = (finite("c2x", *c2x)?, finite("c2y", *c2y)?);
            let d = positive_duration(duration)?;
            motion(out, ctx, start, d, |p| {
                let q = 1.0 - p;
                let (a, b, c) = (3.0 * q * q * p, 3.0 * q * p * p, p * p * p);
                (a * c1.0 + b * c2.0 + c * e.0, a * c1.1 + b * c2.1 + c * e.1)
            })?;
            start.saturating_add(d)
        }
        Step::MoveTo { x, y } => {
            if !ctx.absolute {
                bail!("move_to needs the preset's mouse mode to be absolute");
            }
            ctx.placed.get_or_insert((i64::from(*x), i64::from(*y)));
            ctx.carry = (0.0, 0.0);
            out.push(TimedEvent {
                t: start,
                event: InputEvent::MoveAbs { x: *x, y: *y },
            });
            start
        }
        Step::Turn {
            yaw,
            pitch,
            duration,
        } => {
            let Some(scale) = ctx.units_per_degree else {
                bail!("turn needs `units_per_degree` in the preset; see the README for how to measure it");
            };
            let (dx, dy) = (
                finite("yaw", *yaw)? * scale,
                finite("pitch", *pitch)? * scale,
            );
            let d = positive_duration(duration)?;
            motion(out, ctx, start, d, |p| (dx * p, dy * p))?;
            start.saturating_add(d)
        }
        Step::Scroll { dx, dy } => {
            out.push(TimedEvent {
                t: start,
                event: InputEvent::Wheel { dx: *dx, dy: *dy },
            });
            start
        }
        Step::Together { steps } => {
            let mut end = start;
            let from = out.len();
            let mut ranked = Vec::new();
            for s in steps {
                let child = out.len();
                end = end.max(compile_step(s, start, ctx, out)?);
                // At equal times, motion goes first between the steps, but never
                // before an input its own step put ahead of it: a click and then a
                // move_to mustn't become a drag.
                let (mut at, mut after_input) = (None, false);
                for e in &out[child..] {
                    if at != Some(e.t) {
                        (at, after_input) = (Some(e.t), false);
                    }
                    after_input |= !e.event.is_motion();
                    ranked.push((e.t, after_input, *e));
                }
            }
            ctx.sample(ranked.len() as u64)?;
            // Stable, so keys at the same time stay in the order they were written.
            // A button released at the end of a line mustn't miss its last step, and
            // one pressed at the end of a line should press where the line ends.
            ranked.sort_by_key(|(t, after_input, _)| (*t, *after_input));
            out.truncate(from);
            out.extend(ranked.into_iter().map(|(.., e)| e));
            end
        }
        Step::Repeat { count, steps } => {
            if *count == 0 {
                bail!("repeat count must be at least 1");
            }
            let mut t = start;
            for _ in 0..*count {
                ctx.work += 1;
                if ctx.work > MAX_WORK {
                    bail!("this script is too large for one loop; use fewer repeats, or loop it with [repeat]");
                }
                for s in steps {
                    t = compile_step(s, t, ctx, out)?;
                }
            }
            t
        }
    })
}

/// Builds the events for a script. Running this also validates it.
pub fn compile(steps: &[Step], units_per_degree: Option<f64>) -> Result<Recording> {
    compile_with(steps, units_per_degree, false)
}

/// Like [`compile`], for a preset in absolute mouse mode when `absolute` is set.
pub fn compile_with(
    steps: &[Step],
    units_per_degree: Option<f64>,
    absolute: bool,
) -> Result<Recording> {
    if let Some(u) = units_per_degree {
        if !(u.is_finite() && u > 0.0) {
            bail!("`units_per_degree` must be greater than 0");
        }
    }
    let mut ctx = Ctx {
        units_per_degree,
        absolute,
        placed: None,
        carry: (0.0, 0.0),
        work: 0,
        samples: 0,
    };
    let mut events = Vec::new();
    let mut t = 0;
    for (i, step) in steps.iter().enumerate() {
        t = compile_step(step, t, &mut ctx, &mut events)
            .with_context(|| format!("step {}", i + 1))?;
    }
    if absolute {
        place(&mut events, ctx.placed)?;
    }
    // The player takes a loop's length from its last event. This keeps a trailing
    // wait, which would otherwise be lost.
    if events.last().is_none_or(|e| e.t < t) {
        events.push(TimedEvent {
            t,
            event: InputEvent::END_MARKER,
        });
    }
    Ok(Recording {
        header: Header::new(false),
        events,
    })
}

/// Whether any step jumps to a screen position.
pub fn has_move_to(steps: &[Step]) -> bool {
    steps.iter().any(|step| match step {
        Step::MoveTo { .. } => true,
        Step::Together { steps } | Step::Repeat { steps, .. } => has_move_to(steps),
        _ => false,
    })
}

/// Applies a correction to a recording's relative motion.
pub fn correct(recording: &Recording, correction: MouseCorrection) -> Recording {
    let mut out = recording.clone();
    match correction {
        MouseCorrection::None => {}
        MouseCorrection::Remove => {
            // Older versions marked a trailing wait with a move of nothing.
            let end = out
                .events
                .last()
                .filter(|e| matches!(e.event, InputEvent::MoveRel { dx: 0, dy: 0 }))
                .map(|e| e.t);
            out.events
                .retain(|e| !matches!(e.event, InputEvent::MoveRel { .. }));
            if let Some(t) = end {
                out.events.push(TimedEvent {
                    t,
                    event: InputEvent::END_MARKER,
                });
            }
        }
        MouseCorrection::CloseLoop => close_loop(&mut out.events),
    }
    out
}

/// Spreads the opposite of the net motion across every move, in proportion to
/// time, so the correction is too gradual to notice and the total is exactly 0.
fn close_loop(events: &mut [TimedEvent]) {
    let mut net = (0i64, 0i64);
    let mut moves = 0u64;
    for e in events.iter() {
        if let InputEvent::MoveRel { dx, dy } = e.event {
            net.0 += i64::from(dx);
            net.1 += i64::from(dy);
            moves += 1;
        }
    }
    if moves == 0 || net == (0, 0) {
        return;
    }
    let mut seen = 0u64;
    let mut applied = (0i64, 0i64);
    for e in events.iter_mut() {
        if let InputEvent::MoveRel { dx, dy } = &mut e.event {
            seen += 1;
            let share = |total: i64| -> i64 {
                (-(total as i128) * i128::from(seen) / i128::from(moves)) as i64
            };
            let want = (share(net.0), share(net.1));
            *dx += (want.0 - applied.0) as i32;
            *dy += (want.1 - applied.1) as i32;
            applied = want;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(name: &str) -> Key {
        Key::from_name(name).unwrap()
    }
    fn net(r: &Recording) -> (i64, i64) {
        r.events.iter().fold((0, 0), |acc, e| match e.event {
            InputEvent::MoveRel { dx, dy } => (acc.0 + i64::from(dx), acc.1 + i64::from(dy)),
            _ => acc,
        })
    }
    fn positions(r: &Recording) -> Vec<(i64, i64)> {
        let mut p = (0, 0);
        r.events
            .iter()
            .filter_map(|e| match e.event {
                InputEvent::MoveRel { dx, dy } => {
                    p = (p.0 + i64::from(dx), p.1 + i64::from(dy));
                    Some(p)
                }
                _ => None,
            })
            .collect()
    }
    fn line(dx: f64, dy: f64, duration: &str) -> Step {
        Step::Line {
            dx,
            dy,
            duration: duration.into(),
        }
    }

    #[test]
    fn line_total_is_exact_and_stays_on_the_line() {
        for (dx, dy, ms) in [
            (1000.0, 0.0, 500),
            (333.0, 77.0, 700),
            (-7.0, 3.0, 1000),
            (1.0, 0.0, 900),
        ] {
            let r = compile(&[line(dx, dy, &format!("{ms}ms"))], None).unwrap();
            assert_eq!(net(&r), (dx as i64, dy as i64));
            for (x, y) in positions(&r) {
                let dist = (x as f64 * dy - y as f64 * dx).abs() / dx.hypot(dy);
                assert!(dist < 1.0, "({x},{y}) is {dist} from the line");
            }
        }
    }

    #[test]
    fn horizontal_line_never_moves_vertically() {
        let r = compile(&[line(500.0, 0.0, "2s")], None).unwrap();
        assert!(positions(&r).iter().all(|p| p.1 == 0));
    }

    #[test]
    fn whole_circles_close_exactly_and_stay_round() {
        let r = 250.0;
        for (turns, start) in [(1.0, 0.0), (3.0, 90.0), (2.0, 33.0)] {
            let c = Step::Circle {
                radius: r,
                turns,
                start_degrees: start,
                clockwise: true,
                duration: "2s".into(),
            };
            let compiled = compile(&[c], None).unwrap();
            assert_eq!(net(&compiled), (0, 0));
            let a0: f64 = f64::to_radians(start);
            let centre = (-r * a0.cos(), -r * a0.sin());
            for (x, y) in positions(&compiled) {
                let d = (x as f64 - centre.0).hypot(y as f64 - centre.1);
                assert!((d - r).abs() < 1.5, "point is {d} from the centre");
            }
        }
    }

    #[test]
    fn circle_direction() {
        let at_quarter = |clockwise| {
            let c = Step::Circle {
                radius: 100.0,
                turns: 0.25,
                start_degrees: 0.0,
                clockwise,
                duration: "1s".into(),
            };
            net(&compile(&[c], None).unwrap())
        };
        // Starting at the right-hand side, clockwise on screen goes down.
        assert_eq!(at_quarter(true), (-100, 100));
        assert_eq!(at_quarter(false), (-100, -100));
    }

    #[test]
    fn repeating_a_script_does_not_drift() {
        let r = compile(
            &[Step::Repeat {
                count: 500,
                steps: vec![line(33.0, 7.0, "100ms"), line(-33.0, -7.0, "100ms")],
            }],
            None,
        )
        .unwrap();
        assert_eq!(net(&r), (0, 0));
    }

    #[test]
    fn hold_presses_together_and_releases_in_reverse() {
        let r = compile(
            &[Step::Hold {
                keys: vec![k("KeyW")],
                buttons: vec![MouseButton::Left],
                duration: "60s".into(),
            }],
            None,
        )
        .unwrap();
        assert_eq!(
            r.events,
            vec![
                TimedEvent {
                    t: 0,
                    event: InputEvent::Key {
                        key: k("KeyW"),
                        down: true
                    }
                },
                TimedEvent {
                    t: 0,
                    event: InputEvent::Button {
                        button: MouseButton::Left,
                        down: true
                    }
                },
                TimedEvent {
                    t: 60_000_000,
                    event: InputEvent::Button {
                        button: MouseButton::Left,
                        down: false
                    }
                },
                TimedEvent {
                    t: 60_000_000,
                    event: InputEvent::Key {
                        key: k("KeyW"),
                        down: false
                    }
                },
            ]
        );
    }

    #[test]
    fn together_overlaps_and_lasts_as_long_as_the_longest() {
        let r = compile(
            &[
                Step::Together {
                    steps: vec![
                        Step::Hold {
                            keys: vec![k("KeyW")],
                            buttons: vec![],
                            duration: "1s".into(),
                        },
                        line(100.0, 0.0, "200ms"),
                    ],
                },
                Step::Tap {
                    keys: vec![k("KeyE")],
                    buttons: vec![],
                    hold: "10ms".into(),
                },
            ],
            None,
        )
        .unwrap();
        assert!(
            r.events.windows(2).all(|w| w[0].t <= w[1].t),
            "must be in time order"
        );
        let tap = r
            .events
            .iter()
            .find(|e| {
                e.event
                    == InputEvent::Key {
                        key: k("KeyE"),
                        down: true,
                    }
            })
            .unwrap();
        assert_eq!(tap.t, 1_000_000);
    }

    #[test]
    fn a_button_held_alongside_motion_stays_down_for_all_of_it() {
        let circle = Step::Circle {
            radius: 110.0,
            turns: 1.0,
            start_degrees: 0.0,
            clockwise: true,
            duration: "2s".into(),
        };
        let hold = Step::Hold {
            keys: vec![],
            buttons: vec![MouseButton::Left],
            duration: "2s".into(),
        };
        // Whichever way round they're written.
        for steps in [vec![hold.clone(), circle.clone()], vec![circle, hold]] {
            let r = compile(&[Step::Together { steps }], None).unwrap();
            let up = r
                .events
                .iter()
                .position(|e| matches!(e.event, InputEvent::Button { down: false, .. }))
                .unwrap();
            assert_eq!(
                up,
                r.events.len() - 1,
                "the release comes after the last move"
            );
            let before: Recording = Recording {
                header: r.header.clone(),
                events: r.events[..up].to_vec(),
            };
            assert_eq!(
                net(&before),
                (0, 0),
                "the shape closes before the button lifts"
            );
        }
    }

    #[test]
    fn key_released_and_pressed_at_the_same_time_keeps_that_order() {
        let hold = Step::Hold {
            keys: vec![k("KeyW")],
            buttons: vec![],
            duration: "1s".into(),
        };
        let r = compile(&[hold.clone(), hold], None).unwrap();
        let downs: Vec<bool> = r
            .events
            .iter()
            .filter_map(|e| match e.event {
                InputEvent::Key { down, .. } => Some(down),
                _ => None,
            })
            .collect();
        assert_eq!(downs, vec![true, false, true, false]);
    }

    #[test]
    fn trailing_wait_is_kept() {
        let r = compile(
            &[
                Step::Tap {
                    keys: vec![k("KeyE")],
                    buttons: vec![],
                    hold: "10ms".into(),
                },
                Step::Wait {
                    duration: "5s".into(),
                },
            ],
            None,
        )
        .unwrap();
        assert_eq!(r.duration_us(), 5_010_000);
        assert_eq!(net(&r), (0, 0));
    }

    #[test]
    fn turn_uses_calibration() {
        let turn = Step::Turn {
            yaw: 90.0,
            pitch: -10.0,
            duration: "500ms".into(),
        };
        assert!(compile(std::slice::from_ref(&turn), None).is_err());
        let r = compile(&[turn], Some(6.667)).unwrap();
        assert_eq!(net(&r), (600, -67));
    }

    #[test]
    fn rejects_bad_scripts_with_the_step_number() {
        let bad = [
            line(f64::NAN, 0.0, "1s"),
            line(1.0, 0.0, "0s"),
            line(1.0, 0.0, "soon"),
            Step::Circle {
                radius: 0.0,
                turns: 1.0,
                start_degrees: 0.0,
                clockwise: true,
                duration: "1s".into(),
            },
            Step::Circle {
                radius: 5.0,
                turns: -1.0,
                start_degrees: 0.0,
                clockwise: true,
                duration: "1s".into(),
            },
            Step::Hold {
                keys: vec![],
                buttons: vec![],
                duration: "1s".into(),
            },
            Step::Repeat {
                count: 0,
                steps: vec![],
            },
        ];
        for step in bad {
            let err = compile(
                &[
                    Step::Wait {
                        duration: "1s".into(),
                    },
                    step.clone(),
                ],
                None,
            )
            .unwrap_err();
            assert!(format!("{err:#}").contains("step 2"), "{step:?}: {err:#}");
        }
        for huge in [
            Step::Repeat {
                count: u64::MAX,
                steps: vec![line(5.0, 0.0, "1s")],
            },
            Step::Repeat {
                count: u64::MAX,
                steps: vec![Step::Wait {
                    duration: "1s".into(),
                }],
            },
            Step::Repeat {
                count: u64::MAX,
                steps: vec![],
            },
            Step::Repeat {
                count: u64::MAX,
                steps: vec![Step::Repeat {
                    count: u64::MAX,
                    steps: vec![],
                }],
            },
            line(1.0, 0.0, "1000000h"),
        ] {
            assert!(compile(&[huge], None).is_err());
        }
    }

    fn wobbly() -> Recording {
        let moves = [(10, 3), (12, -1), (-4, 2), (7, 1), (3, 0), (-9, 4), (2, 2)];
        Recording {
            header: Header::new(false),
            events: moves
                .iter()
                .enumerate()
                .map(|(i, &(dx, dy))| TimedEvent {
                    t: i as u64 * 1000,
                    event: InputEvent::MoveRel { dx, dy },
                })
                .chain([TimedEvent {
                    t: 9000,
                    event: InputEvent::Key {
                        key: k("KeyW"),
                        down: true,
                    },
                }])
                .collect(),
        }
    }

    #[test]
    fn close_loop_cancels_net_motion_and_changes_little() {
        let before = wobbly();
        assert_ne!(net(&before), (0, 0));
        let after = correct(&before, MouseCorrection::CloseLoop);
        assert_eq!(net(&after), (0, 0));
        assert_eq!(after.events.len(), before.events.len());
        assert_eq!(
            after.events.last(),
            before.events.last(),
            "keys are untouched"
        );
        // Repeating it many times can't veer: the sum of any number of whole
        // loops is zero.
        let once = correct(&after, MouseCorrection::CloseLoop);
        assert_eq!(once, after, "already closed, so nothing changes");
    }

    #[test]
    fn close_loop_with_large_values_does_not_overflow() {
        let r = Recording {
            header: Header::new(false),
            events: (0..4)
                .map(|i| TimedEvent {
                    t: i,
                    event: InputEvent::MoveRel {
                        dx: 1_000_000,
                        dy: -1_000_000,
                    },
                })
                .collect(),
        };
        assert_eq!(net(&correct(&r, MouseCorrection::CloseLoop)), (0, 0));
    }

    #[test]
    fn remove_strips_only_relative_motion() {
        let after = correct(&wobbly(), MouseCorrection::Remove);
        assert_eq!(after.events.len(), 1);
        assert!(matches!(after.events[0].event, InputEvent::Key { .. }));
    }

    #[test]
    fn steps_round_trip_through_toml() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct Doc {
            steps: Vec<Step>,
        }
        let doc = Doc {
            steps: vec![
                Step::Hold {
                    keys: vec![k("KeyW")],
                    buttons: vec![MouseButton::Left],
                    duration: "60s".into(),
                },
                Step::Together {
                    steps: vec![line(5.5, 0.0, "1s"), Step::Scroll { dx: 0, dy: 1 }],
                },
            ],
        };
        let text = toml::to_string_pretty(&doc).unwrap();
        assert_eq!(toml::from_str::<Doc>(&text).unwrap(), doc, "{text}");
    }

    #[test]
    fn curves_land_exactly_and_bend_towards_their_controls() {
        let c = Step::Curve {
            dx: 300.0,
            dy: 0.0,
            c1x: 100.0,
            c1y: 200.0,
            c2x: 200.0,
            c2y: 200.0,
            duration: "1s".into(),
        };
        let r = compile(&[c], None).unwrap();
        assert_eq!(net(&r), (300, 0));
        let top = positions(&r).iter().map(|p| p.1).max().unwrap();
        assert_eq!(top, 150, "peak of this curve is 3/4 of its control height");
    }

    #[test]
    fn absolute_scripts_move_on_the_screen_and_need_a_start() {
        let steps = vec![Step::MoveTo { x: 100, y: 50 }, line(10.0, 0.0, "100ms")];
        let r = compile_with(&steps, None, true).unwrap();
        assert_eq!(r.events[0].event, InputEvent::MoveAbs { x: 100, y: 50 });
        assert_eq!(
            r.events.last().unwrap().event,
            InputEvent::MoveAbs { x: 110, y: 50 }
        );
        assert!(!r
            .events
            .iter()
            .any(|e| matches!(e.event, InputEvent::MoveRel { .. })));

        assert!(
            compile_with(&[line(1.0, 0.0, "1s")], None, true).is_err(),
            "no start position"
        );
        assert!(
            compile(&[Step::MoveTo { x: 0, y: 0 }], None).is_err(),
            "needs absolute mode"
        );

        let wait = Step::Wait {
            duration: "1s".into(),
        };
        let trailing =
            compile_with(&[Step::MoveTo { x: 7, y: 8 }, wait.clone()], None, true).unwrap();
        assert_eq!(trailing.duration_us(), 1_000_000);
        assert_eq!(trailing.events[1].event, InputEvent::END_MARKER);
        assert_eq!(
            compile_with(&[wait], None, true).unwrap().duration_us(),
            1_000_000
        );
    }

    fn tap_left(hold: &str) -> Step {
        Step::Tap {
            keys: vec![],
            buttons: vec![MouseButton::Left],
            hold: hold.into(),
        }
    }

    #[test]
    fn inputs_then_a_move_to_keep_the_order_written() {
        let left = |down| InputEvent::Button {
            button: MouseButton::Left,
            down,
        };
        let at = |x| InputEvent::MoveAbs { x, y: x };
        let click = [
            Step::MoveTo { x: 10, y: 10 },
            tap_left("30ms"),
            Step::MoveTo { x: 500, y: 500 },
        ];
        let played: Vec<InputEvent> = compile_with(&click, None, true)
            .unwrap()
            .events
            .iter()
            .map(|e| e.event)
            .collect();
        assert_eq!(
            played,
            [at(10), left(true), left(false), at(500)],
            "not a drag"
        );

        let scroll = [
            Step::MoveTo { x: 10, y: 10 },
            Step::Scroll { dx: 0, dy: 1 },
            Step::MoveTo { x: 500, y: 500 },
        ];
        let r = compile_with(&scroll, None, true).unwrap();
        assert_eq!(r.events[1].event, InputEvent::Wheel { dx: 0, dy: 1 });
    }

    #[test]
    fn fractional_steps_add_up_exactly() {
        let many = Step::Repeat {
            count: 500,
            steps: vec![line(33.3, 0.0, "8ms")],
        };
        assert_eq!(net(&compile(&[many], None).unwrap()), (16_650, 0));
        let closed = [
            line(33.4, 0.0, "80ms"),
            line(33.4, 0.0, "80ms"),
            line(-66.8, 0.0, "80ms"),
        ];
        assert_eq!(net(&compile(&closed, None).unwrap()), (0, 0));
    }

    #[test]
    fn movement_together_combines_in_absolute_mode_too() {
        let steps = [
            Step::MoveTo { x: 0, y: 0 },
            Step::Together {
                steps: vec![line(100.0, 0.0, "80ms"), line(0.0, 100.0, "80ms")],
            },
        ];
        let r = compile_with(&steps, None, true).unwrap();
        let last = r.events.last().unwrap().event;
        assert_eq!(last, InputEvent::MoveAbs { x: 100, y: 100 });
        for e in r.events.iter().filter(|e| e.t % 8000 == 0) {
            let after = r.events.iter().rfind(|o| o.t == e.t).unwrap();
            if let InputEvent::MoveAbs { x, y } = after.event {
                assert_eq!(x, y, "diagonal at {}", e.t);
            }
        }
    }

    #[test]
    fn movement_too_far_is_refused() {
        for far in [1e10, -1e10, 1e300] {
            assert!(compile(&[line(far, 0.0, "8ms")], None).is_err(), "{far}");
        }
        let off_the_edge = [Step::MoveTo { x: i32::MAX, y: 0 }, line(100.0, 0.0, "80ms")];
        assert!(compile_with(&off_the_edge, None, true).is_err());
    }

    #[test]
    fn keys_that_dont_exist_are_refused() {
        let bad = Step::Tap {
            keys: vec![Key(65535)],
            buttons: vec![],
            hold: "1ms".into(),
        };
        assert!(compile(&[bad], None).is_err());
    }

    #[test]
    fn a_tiny_script_cant_take_hours_to_check() {
        let steps = [Step::Repeat {
            count: 60,
            steps: vec![line(0.0, 0.0, "16000s")],
        }];
        assert!(compile(&steps, None).is_err());
        assert!(compile(&[line(1.0, 0.0, &("0".repeat(300_000) + "8ms"))], None).is_err());
    }

    #[test]
    fn trailing_waits_survive_removing_mouse_movement() {
        let steps = [
            tap_left("30ms"),
            Step::Wait {
                duration: "3s".into(),
            },
        ];
        let r = compile(&steps, None).unwrap();
        let removed = correct(&r, MouseCorrection::Remove);
        assert_eq!(removed.duration_us(), 3_030_000);

        // As saved by versions before end markers.
        let old = Recording {
            header: Header::new(false),
            events: vec![TimedEvent {
                t: 2_000_000,
                event: InputEvent::MoveRel { dx: 0, dy: 0 },
            }],
        };
        let removed = correct(&old, MouseCorrection::Remove);
        assert_eq!(removed.duration_us(), 2_000_000);
    }

    #[test]
    fn movement_before_a_later_move_to_still_compiles() {
        let steps = [Step::Together {
            steps: vec![
                Step::Repeat {
                    count: 1,
                    steps: vec![
                        Step::Wait {
                            duration: "1s".into(),
                        },
                        Step::MoveTo { x: 500, y: 400 },
                    ],
                },
                line(300.0, 0.0, "3s"),
            ],
        }];
        compile_with(&steps, None, true).unwrap();
    }
}
