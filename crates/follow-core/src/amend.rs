//! Edits to a recording, as used by the visual amend view. Every function
//! returns a new recording, so callers can keep the old one for undo.

use crate::event::{InputEvent, MouseButton, TimedEvent};
use crate::keys::Key;
use crate::math::MOTION_INTERVAL_US;
use crate::preset::MouseMode;
use crate::recording::Recording;
use anyhow::{bail, Result};

/// One point on the mouse's path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathPoint {
    pub t: u64,
    pub x: f64,
    pub y: f64,
    /// The event that put the mouse here. `None` for the start of a relative
    /// path, which isn't an event and can't be moved.
    pub event: Option<usize>,
}

/// A key or button that goes down and up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input {
    Key(Key),
    Button(MouseButton),
}

impl Input {
    fn of(event: &InputEvent) -> Option<(Input, bool)> {
        match *event {
            InputEvent::Key { key, down } => Some((Input::Key(key), down)),
            InputEvent::Button { button, down } => Some((Input::Button(button), down)),
            _ => None,
        }
    }

    fn event(self, down: bool) -> InputEvent {
        match self {
            Input::Key(key) => InputEvent::Key { key, down },
            Input::Button(button) => InputEvent::Button { button, down },
        }
    }
}

impl std::fmt::Display for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Input::Key(k) => write!(f, "{k}"),
            Input::Button(MouseButton::Left) => f.write_str("Mouse left"),
            Input::Button(MouseButton::Right) => f.write_str("Mouse right"),
            Input::Button(MouseButton::Middle) => f.write_str("Mouse middle"),
            Input::Button(MouseButton::Back) => f.write_str("Mouse back"),
            Input::Button(MouseButton::Forward) => f.write_str("Mouse forward"),
        }
    }
}

/// One press: when an input goes down, and when it comes back up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub input: Input,
    pub down: usize,
    /// `None` if the recording ends with it still held.
    pub up: Option<usize>,
    pub down_t: u64,
    pub up_t: u64,
}

/// Which kind of mouse event a preset actually plays from this recording.
/// Recordings made on Windows hold both.
pub fn uses_absolute(recording: &Recording, mode: MouseMode) -> bool {
    mode == MouseMode::Absolute
        && recording
            .events
            .iter()
            .any(|e| matches!(e.event, InputEvent::MoveAbs { .. }))
}

pub fn path(recording: &Recording, absolute: bool) -> Vec<PathPoint> {
    let mut points = Vec::new();
    if absolute {
        for (i, e) in recording.events.iter().enumerate() {
            if let InputEvent::MoveAbs { x, y } = e.event {
                points.push(PathPoint {
                    t: e.t,
                    x: f64::from(x),
                    y: f64::from(y),
                    event: Some(i),
                });
            }
        }
    } else {
        points.push(PathPoint {
            t: 0,
            x: 0.0,
            y: 0.0,
            event: None,
        });
        let (mut x, mut y) = (0i64, 0i64);
        for (i, e) in recording.events.iter().enumerate() {
            if let InputEvent::MoveRel { dx, dy } = e.event {
                if dx != 0 || dy != 0 {
                    x += i64::from(dx);
                    y += i64::from(dy);
                    points.push(PathPoint {
                        t: e.t,
                        x: x as f64,
                        y: y as f64,
                        event: Some(i),
                    });
                }
            }
        }
    }
    points
}

/// Where the mouse is at a moment in time, between recorded points.
pub fn position_at(points: &[PathPoint], t: u64) -> (f64, f64) {
    let Some(first) = points.first() else {
        return (0.0, 0.0);
    };
    let after = points.partition_point(|p| p.t <= t);
    if after == 0 {
        return (first.x, first.y);
    }
    let a = points[after - 1];
    let Some(b) = points.get(after) else {
        return (a.x, a.y);
    };
    let span = (b.t - a.t).max(1) as f64;
    let f = (t - a.t) as f64 / span;
    (a.x + (b.x - a.x) * f, a.y + (b.y - a.y) * f)
}

/// Where the pointer really is at a moment in time: it stays at the last event
/// until the next arrives. This is where a click made then lands, while
/// [`position_at`] is smoother for showing movement.
pub fn exact_position_at(points: &[PathPoint], t: u64) -> (f64, f64) {
    let Some(first) = points.first() else {
        return (0.0, 0.0);
    };
    let after = points.partition_point(|p| p.t <= t);
    if after == 0 {
        return (first.x, first.y);
    }
    (points[after - 1].x, points[after - 1].y)
}

pub fn presses(recording: &Recording) -> Vec<Press> {
    let end = recording.duration_us();
    let mut out = Vec::new();
    let mut open: Vec<(Input, usize, u64)> = Vec::new();
    for (i, e) in recording.events.iter().enumerate() {
        let Some((input, down)) = Input::of(&e.event) else {
            continue;
        };
        if down {
            if !open.iter().any(|(o, ..)| *o == input) {
                open.push((input, i, e.t));
            }
        } else if let Some(pos) = open.iter().position(|(o, ..)| *o == input) {
            let (input, down_index, down_t) = open.remove(pos);
            out.push(Press {
                input,
                down: down_index,
                up: Some(i),
                down_t,
                up_t: e.t,
            });
        }
    }
    out.extend(open.into_iter().map(|(input, down, down_t)| Press {
        input,
        down,
        up: None,
        down_t,
        up_t: end,
    }));
    out.sort_by_key(|p| p.down);
    out
}

/// Inputs held at a moment in time.
pub fn held_at(presses: &[Press], t: u64) -> Vec<Input> {
    presses
        .iter()
        .filter(|p| p.down_t <= t && t < p.up_t)
        .map(|p| p.input)
        .collect()
}

/// Moves a path point and bends its neighbours smoothly with it. `reach` is how
/// many points each side are affected. Points outside it stay exactly where they
/// were, so the rest of the script isn't disturbed.
pub fn drag_path(
    recording: &Recording,
    absolute: bool,
    point: usize,
    dx: f64,
    dy: f64,
    reach: usize,
) -> Recording {
    let points = path(recording, absolute);
    let Some(target) = points.get(point) else {
        return recording.clone();
    };
    if target.event.is_none() {
        return recording.clone();
    }
    let reach = reach.max(1) as f64;
    let moved: Vec<(f64, f64)> = points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let distance = i.abs_diff(point) as f64;
            if distance >= reach {
                return (p.x, p.y);
            }
            let weight = 0.5 * (1.0 + (std::f64::consts::PI * distance / reach).cos());
            (p.x + dx * weight, p.y + dy * weight)
        })
        .collect();

    rewrite_path(recording, absolute, &points, &moved)
}

/// Writes changed positions back into a recording's motion events, and removes
/// the other kind of motion, which would no longer match what was edited.
fn rewrite_path(
    recording: &Recording,
    absolute: bool,
    points: &[PathPoint],
    moved: &[(f64, f64)],
) -> Recording {
    let mut out = recording.clone();
    for (i, p) in points.iter().enumerate() {
        let Some(event) = p.event else {
            continue;
        };
        let (x, y) = (moved[i].0.round() as i64, moved[i].1.round() as i64);
        out.events[event].event = if absolute {
            InputEvent::MoveAbs {
                x: x as i32,
                y: y as i32,
            }
        } else {
            let (px, py) = (moved[i - 1].0.round() as i64, moved[i - 1].1.round() as i64);
            InputEvent::MoveRel {
                dx: (x - px) as i32,
                dy: (y - py) as i32,
            }
        };
    }
    retain_stream(&mut out, absolute);
    out
}

/// Removes the kind of motion that isn't being edited.
fn retain_stream(recording: &mut Recording, absolute: bool) {
    recording.events.retain(|e| {
        !matches!(
            (e.event, absolute),
            (InputEvent::MoveAbs { .. }, false) | (InputEvent::MoveRel { .. }, true)
        )
    });
}

/// How strongly [`remove_jitter`] smooths a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Smoothing {
    Light,
    Medium,
    Strong,
}

impl Smoothing {
    /// How far in time each point's neighbours are averaged.
    fn sigma_us(self) -> f64 {
        match self {
            Smoothing::Light => 25_000.0,
            Smoothing::Medium => 60_000.0,
            Smoothing::Strong => 140_000.0,
        }
    }
}

/// Removes hand shake from a path. Averages each point with its neighbours in
/// time, so fast intended movement survives better than tiny rapid wobbles. Where
/// a key or button is pressed or released stays exactly where it was, as do the
/// start and end of the path, and no timing changes.
pub fn remove_jitter(recording: &Recording, absolute: bool, strength: Smoothing) -> Recording {
    let points = path(recording, absolute);
    if points.len() < 3 {
        return recording.clone();
    }
    // Anchors: first and last, and the point at each press and release.
    let mut anchors = vec![0, points.len() - 1];
    for p in presses(recording) {
        for t in [p.down_t, p.up_t] {
            let after = points.partition_point(|q| q.t <= t);
            anchors.push(after.saturating_sub(1));
        }
    }
    anchors.sort_unstable();
    anchors.dedup();

    let sigma = strength.sigma_us();
    let limit = sigma * 3.0;
    let mut moved: Vec<(f64, f64)> = points.iter().map(|p| (p.x, p.y)).collect();
    for pair in anchors.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b <= a + 1 {
            continue;
        }
        let section = &points[a..=b];
        // Only inside this section, so shake isn't averaged across a click.
        let mut low = 0;
        let smooth: Vec<(f64, f64)> = section
            .iter()
            .map(|p| {
                while (p.t as f64 - section[low].t as f64) > limit {
                    low += 1;
                }
                let (mut sx, mut sy, mut total) = (0.0, 0.0, 0.0);
                for q in &section[low..] {
                    let d = q.t as f64 - p.t as f64;
                    if d > limit {
                        break;
                    }
                    let w = (-(d * d) / (2.0 * sigma * sigma)).exp();
                    sx += q.x * w;
                    sy += q.y * w;
                    total += w;
                }
                (sx / total, sy / total)
            })
            .collect();
        // Averaging pulls the ends inward. Shift them back, fading out quickly so
        // the middle of the section keeps its shape.
        let (first, last) = (smooth[0], smooth[smooth.len() - 1]);
        let (start, end) = (section[0], section[section.len() - 1]);
        for (i, p) in section.iter().enumerate().skip(1).take(section.len() - 2) {
            let near_start = (-((p.t - start.t) as f64) / sigma).exp();
            let near_end = (-((end.t - p.t) as f64) / sigma).exp();
            moved[a + i] = (
                smooth[i].0 + (start.x - first.0) * near_start + (end.x - last.0) * near_end,
                smooth[i].1 + (start.y - first.1) * near_start + (end.y - last.1) * near_end,
            );
        }
    }
    rewrite_path(recording, absolute, &points, &moved)
}

/// Erases part of a line, like a rubber on paper. The mouse still has to get
/// across the gap, so it moves straight there in the same time, with any mouse
/// button lifted. Presses wholly inside the erased part are removed, and points
/// outside it don't move.
pub fn erase_range(recording: &Recording, absolute: bool, from: usize, to: usize) -> Recording {
    let points = path(recording, absolute);
    if points.len() < 2 {
        return recording.clone();
    }
    let (a, b) = (from.min(points.len() - 1), to.min(points.len() - 1));
    let (a, b) = (a.min(b), a.max(b));
    let (start, end) = (points[a], points[b]);
    let span = (end.t - start.t).max(1) as f64;
    let moved: Vec<(f64, f64)> = points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if i > a && i < b {
                let f = (p.t - start.t) as f64 / span;
                (
                    start.x + (end.x - start.x) * f,
                    start.y + (end.y - start.y) * f,
                )
            } else {
                (p.x, p.y)
            }
        })
        .collect();
    let mut out = rewrite_path(recording, absolute, &points, &moved);

    // Lift mouse buttons across the gap.
    for press in presses(&out).into_iter().rev() {
        if !matches!(press.input, Input::Button(_)) {
            continue;
        }
        let (down, up) = (press.down_t, press.up_t);
        if down >= end.t || up <= start.t {
            continue;
        }
        let covers_start = down < start.t;
        let covers_end = up > end.t && press.up.is_some();
        let mut doomed = Vec::new();
        if !covers_start {
            doomed.push(press.down);
        }
        if !covers_end {
            doomed.extend(press.up);
        }
        doomed.sort_unstable();
        for i in doomed.into_iter().rev() {
            out.events.remove(i);
        }
        let mut insert = |t: u64, down: bool| {
            let at = out.events.partition_point(|e| e.t <= t);
            out.events.insert(
                at,
                TimedEvent {
                    t,
                    event: press.input.event(down),
                },
            );
        };
        if covers_start {
            insert(start.t, false);
        }
        if covers_end {
            insert(end.t, true);
        }
    }
    out
}

/// Builds motion at a steady speed, for pen strokes added to a script.
struct Pen {
    t: u64,
    sent: (i64, i64),
    speed: f64,
    absolute: bool,
}

impl Pen {
    fn travel(&mut self, out: &mut Recording, from: (f64, f64), to: (f64, f64)) {
        let interval = MOTION_INTERVAL_US as f64 / 1e6;
        let length = (to.0 - from.0).hypot(to.1 - from.1);
        let steps = (length / (self.speed * interval)).ceil().max(1.0) as u64;
        for i in 1..=steps {
            let f = i as f64 / steps as f64;
            let target = (
                (from.0 + (to.0 - from.0) * f).round() as i64,
                (from.1 + (to.1 - from.1) * f).round() as i64,
            );
            self.t += MOTION_INTERVAL_US;
            if target == self.sent {
                continue;
            }
            let event = if self.absolute {
                InputEvent::MoveAbs {
                    x: target.0 as i32,
                    y: target.1 as i32,
                }
            } else {
                InputEvent::MoveRel {
                    dx: (target.0 - self.sent.0) as i32,
                    dy: (target.1 - self.sent.1) as i32,
                }
            };
            self.sent = target;
            out.events.push(TimedEvent { t: self.t, event });
        }
    }
}

/// Draws a new line at the end of a script, as with a pen: the mouse travels to
/// the line's start, then follows it at `speed`, holding `button` if given.
/// Points use the same coordinates as [`path`].
pub fn append_stroke(
    recording: &Recording,
    absolute: bool,
    stroke: &[(f64, f64)],
    speed: f64,
    button: Option<MouseButton>,
) -> Recording {
    let mut out = recording.clone();
    let Some(&first) = stroke.first() else {
        return out;
    };
    retain_stream(&mut out, absolute);
    let at = path(&out, absolute).last().map(|p| (p.x, p.y)).filter(|_| {
        !absolute
            || out
                .events
                .iter()
                .any(|e| matches!(e.event, InputEvent::MoveAbs { .. }))
    });
    let mut pen = Pen {
        t: recording.duration_us(),
        sent: at.map_or((first.0.round() as i64, first.1.round() as i64), |p| {
            (p.0.round() as i64, p.1.round() as i64)
        }),
        speed: speed.max(1.0),
        absolute,
    };
    match at {
        Some(at) => pen.travel(&mut out, at, first),
        // An absolute script with no motion yet begins by going to the line.
        None => out.events.push(TimedEvent {
            t: pen.t,
            event: InputEvent::MoveAbs {
                x: first.0.round() as i32,
                y: first.1.round() as i32,
            },
        }),
    }
    if let Some(button) = button {
        pen.t += MOTION_INTERVAL_US;
        out.events.push(TimedEvent {
            t: pen.t,
            event: InputEvent::Button { button, down: true },
        });
    }
    for w in stroke.windows(2) {
        pen.travel(&mut out, w[0], w[1]);
    }
    if let Some(button) = button {
        pen.t += MOTION_INTERVAL_US;
        out.events.push(TimedEvent {
            t: pen.t,
            event: InputEvent::Button {
                button,
                down: false,
            },
        });
    }
    out
}

/// Adds a point part-way along a path segment, so a long straight stretch can
/// be bent. Splits the move without changing where anything ends up. `segment`
/// is the index of the point that starts it. Returns the new point's index.
pub fn split_segment(
    recording: &Recording,
    absolute: bool,
    segment: usize,
    fraction: f64,
) -> Option<(Recording, usize)> {
    let points = path(recording, absolute);
    let (a, b) = (*points.get(segment)?, *points.get(segment + 1)?);
    let b_event = b.event?;
    let f = fraction.clamp(0.0, 1.0);
    let t = a.t + ((b.t - a.t) as f64 * f) as u64;
    let (x, y) = (
        (a.x + (b.x - a.x) * f).round(),
        (a.y + (b.y - a.y) * f).round(),
    );
    let mut out = recording.clone();
    let first = if absolute {
        InputEvent::MoveAbs {
            x: x as i32,
            y: y as i32,
        }
    } else {
        out.events[b_event].event = InputEvent::MoveRel {
            dx: (b.x - x) as i32,
            dy: (b.y - y) as i32,
        };
        InputEvent::MoveRel {
            dx: (x - a.x) as i32,
            dy: (y - a.y) as i32,
        }
    };
    // Just before the point it leads to, so events in between keep their order.
    out.events.insert(
        b_event,
        TimedEvent {
            t: t.min(b.t)
                .max(out.events.get(b_event.wrapping_sub(1)).map_or(0, |e| e.t)),
            event: first,
        },
    );
    Some((out, segment + 1))
}

/// Moves a key, button or wheel event in time. A press can't pass the other end
/// of itself. Returns the event's new index.
pub fn move_event(recording: &Recording, index: usize, t: u64) -> (Recording, usize) {
    let mut out = recording.clone();
    let Some(event) = out.events.get(index).copied() else {
        return (out, index);
    };
    let mut t = t;
    if let Some((input, _)) = Input::of(&event.event) {
        let same = |e: &TimedEvent| Input::of(&e.event).is_some_and(|(i, _)| i == input);
        let before = out.events[..index]
            .iter()
            .rev()
            .find(|e| same(e))
            .map(|e| e.t);
        let after = out.events[index + 1..]
            .iter()
            .find(|e| same(e))
            .map(|e| e.t);
        if let Some(before) = before {
            t = t.max(before + 1);
        }
        if let Some(after) = after {
            t = t.min(after.saturating_sub(1));
        }
    }
    let moved = out.events.remove(index);
    let at = out.events.partition_point(|e| e.t <= t);
    out.events.insert(
        at,
        TimedEvent {
            t,
            event: moved.event,
        },
    );
    (out, at)
}

fn overlaps(
    recording: &Recording,
    input: Input,
    from: u64,
    to: u64,
    ignore: Option<&Press>,
) -> bool {
    presses(recording)
        .iter()
        .filter(|p| p.input == input && Some(*p) != ignore)
        .any(|p| p.down_t <= to && from <= p.up_t)
}

/// Deletes an event. Either end of a press removes the whole press, as half a
/// press would leave the input stuck down or do nothing.
pub fn delete_event(recording: &Recording, index: usize) -> Recording {
    let mut out = recording.clone();
    let press = presses(recording)
        .into_iter()
        .find(|p| p.down == index || p.up == Some(index));
    match press {
        Some(p) => {
            let mut doomed = vec![p.down];
            doomed.extend(p.up);
            doomed.sort_unstable();
            for i in doomed.into_iter().rev() {
                out.events.remove(i);
            }
        }
        None if index < out.events.len() => {
            out.events.remove(index);
        }
        None => {}
    }
    out
}

/// Adds a press of `hold_us`, starting at `t`.
pub fn add_press(recording: &Recording, input: Input, t: u64, hold_us: u64) -> Result<Recording> {
    let end = t + hold_us.max(1);
    if overlaps(recording, input, t, end, None) {
        bail!("{input} is already held around that time");
    }
    let mut out = recording.clone();
    for (at, down) in [(t, true), (end, false)] {
        let i = out.events.partition_point(|e| e.t <= at);
        out.events.insert(
            i,
            TimedEvent {
                t: at,
                event: input.event(down),
            },
        );
    }
    Ok(out)
}

/// Changes which key or button a press uses.
pub fn change_input(recording: &Recording, index: usize, input: Input) -> Result<Recording> {
    let all = presses(recording);
    let Some(press) = all.iter().find(|p| p.down == index || p.up == Some(index)) else {
        bail!("that event isn't a key or button press");
    };
    if overlaps(recording, input, press.down_t, press.up_t, Some(press)) {
        bail!("{input} is already held around that time");
    }
    let mut out = recording.clone();
    out.events[press.down].event = input.event(true);
    if let Some(up) = press.up {
        out.events[up].event = input.event(false);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{compile, Step};
    use crate::recording::Header;

    fn k(name: &str) -> Key {
        Key::from_name(name).unwrap()
    }
    fn rec(events: Vec<(u64, InputEvent)>) -> Recording {
        Recording {
            header: Header::new(false),
            events: events
                .into_iter()
                .map(|(t, event)| TimedEvent { t, event })
                .collect(),
        }
    }
    fn key(name: &str, down: bool) -> InputEvent {
        InputEvent::Key { key: k(name), down }
    }
    fn line() -> Recording {
        compile(
            &[Step::Line {
                dx: 800.0,
                dy: 0.0,
                duration: "800ms".into(),
            }],
            None,
        )
        .unwrap()
    }
    fn last(r: &Recording) -> (f64, f64) {
        let p = path(r, false);
        (p[p.len() - 1].x, p[p.len() - 1].y)
    }

    #[test]
    fn path_and_position_follow_the_events() {
        let r = rec(vec![
            (100, InputEvent::MoveRel { dx: 10, dy: 0 }),
            (200, InputEvent::MoveRel { dx: 0, dy: 20 }),
        ]);
        let p = path(&r, false);
        assert_eq!(p.len(), 3);
        assert_eq!(position_at(&p, 0), (0.0, 0.0));
        assert_eq!(position_at(&p, 50), (5.0, 0.0));
        assert_eq!(position_at(&p, 100), (10.0, 0.0));
        assert_eq!(position_at(&p, 150), (10.0, 10.0));
        assert_eq!(position_at(&p, 9999), (10.0, 20.0));
    }

    #[test]
    fn windows_recordings_play_the_stream_for_their_mode() {
        let r = rec(vec![
            (0, InputEvent::MoveRel { dx: 1, dy: 1 }),
            (0, InputEvent::MoveAbs { x: 5, y: 5 }),
        ]);
        assert!(!uses_absolute(&r, MouseMode::Relative));
        assert!(uses_absolute(&r, MouseMode::Absolute));
        let rel_only = rec(vec![(0, InputEvent::MoveRel { dx: 1, dy: 1 })]);
        assert!(!uses_absolute(&rel_only, MouseMode::Absolute));
    }

    #[test]
    fn dragging_bends_locally_and_keeps_the_end_exactly_where_it_was() {
        let r = line();
        let points = path(&r, false);
        let mid = points.len() / 2;
        let out = drag_path(&r, false, mid, 0.0, 150.0, 20);
        let moved = path(&out, false);
        assert_eq!(moved.len(), points.len());
        assert_eq!(
            moved[mid].y, 150.0,
            "the grabbed point goes where it was dragged"
        );
        assert!(
            moved[mid - 5].y > 50.0 && moved[mid - 5].y < 150.0,
            "neighbours bend smoothly"
        );
        assert_eq!(moved[mid - 25].y, 0.0, "points out of reach don't move");
        assert_eq!(last(&out), last(&r), "the end of the script stays put");
        assert_eq!(moved[mid].t, points[mid].t, "timing doesn't change");
    }

    #[test]
    fn dragging_the_start_does_nothing_and_the_end_moves_the_end() {
        let r = line();
        assert_eq!(drag_path(&r, false, 0, 50.0, 50.0, 10), r);
        let end = path(&r, false).len() - 1;
        let out = drag_path(&r, false, end, 0.0, 40.0, 10);
        assert_eq!(last(&out), (800.0, 40.0));
    }

    #[test]
    fn repeated_drags_from_the_original_do_not_accumulate_rounding() {
        let r = compile(
            &[Step::Circle {
                radius: 100.0,
                turns: 1.0,
                start_degrees: 0.0,
                clockwise: true,
                duration: "2s".into(),
            }],
            None,
        )
        .unwrap();
        let out = drag_path(&r, false, 40, 33.3, -12.7, 15);
        assert_eq!(
            last(&out),
            (0.0, 0.0),
            "a circle still closes after bending"
        );
    }

    #[test]
    fn editing_one_mouse_stream_removes_the_stale_other_one() {
        let r = rec(vec![
            (10, InputEvent::MoveRel { dx: 5, dy: 0 }),
            (10, InputEvent::MoveAbs { x: 100, y: 100 }),
            (20, InputEvent::MoveRel { dx: 5, dy: 0 }),
            (20, InputEvent::MoveAbs { x: 110, y: 100 }),
            (30, key("KeyA", true)),
        ]);
        let rel = drag_path(&r, false, 1, 0.0, 9.0, 1);
        assert!(!rel
            .events
            .iter()
            .any(|e| matches!(e.event, InputEvent::MoveAbs { .. })));
        assert!(rel
            .events
            .iter()
            .any(|e| matches!(e.event, InputEvent::Key { .. })));
        let abs = drag_path(&r, true, 0, 0.0, 9.0, 1);
        assert_eq!(abs.events[0].event, InputEvent::MoveAbs { x: 100, y: 109 });
        assert!(!abs
            .events
            .iter()
            .any(|e| matches!(e.event, InputEvent::MoveRel { .. })));
    }

    #[test]
    fn splitting_adds_a_point_without_moving_anything() {
        let r = rec(vec![
            (1000, InputEvent::MoveRel { dx: 100, dy: 0 }),
            (2000, key("KeyA", true)),
        ]);
        let (out, point) = split_segment(&r, false, 0, 0.25).unwrap();
        let p = path(&out, false);
        assert_eq!(p.len(), 3);
        assert_eq!(point, 1);
        assert_eq!((p[1].x, p[1].t), (25.0, 250));
        assert_eq!((p[2].x, p[2].t), (100.0, 1000));
        assert!(out.events.windows(2).all(|w| w[0].t <= w[1].t));
        let bent = drag_path(&out, false, point, 0.0, 30.0, 1);
        assert_eq!(last(&bent), (100.0, 0.0));
    }

    #[test]
    fn moving_a_press_cannot_pass_its_other_end_and_stays_sorted() {
        let r = rec(vec![
            (100, key("KeyA", true)),
            (200, key("KeyB", true)),
            (300, key("KeyA", false)),
            (400, key("KeyB", false)),
        ]);
        let (out, at) = move_event(&r, 0, 250);
        assert_eq!((out.events[at].t, at), (250, 1));
        assert!(out.events.windows(2).all(|w| w[0].t <= w[1].t));
        let (out, at) = move_event(&r, 0, 5000);
        assert_eq!(out.events[at].t, 299, "stops before its own release");
        let (out, at) = move_event(&r, 2, 0);
        assert_eq!(out.events[at].t, 101, "release stays after its own press");
    }

    #[test]
    fn presses_pair_up_and_unreleased_ones_run_to_the_end() {
        let r = rec(vec![
            (0, key("KeyA", true)),
            (10, key("KeyA", false)),
            (20, key("KeyB", true)),
            (90, InputEvent::Wheel { dx: 0, dy: 1 }),
        ]);
        let p = presses(&r);
        assert_eq!(
            p[0],
            Press {
                input: Input::Key(k("KeyA")),
                down: 0,
                up: Some(1),
                down_t: 0,
                up_t: 10
            }
        );
        assert_eq!(
            p[1],
            Press {
                input: Input::Key(k("KeyB")),
                down: 2,
                up: None,
                down_t: 20,
                up_t: 90
            }
        );
        assert_eq!(held_at(&p, 5), vec![Input::Key(k("KeyA"))]);
        assert_eq!(held_at(&p, 10), vec![]);
        assert_eq!(held_at(&p, 50), vec![Input::Key(k("KeyB"))]);
    }

    #[test]
    fn deleting_either_end_removes_the_whole_press() {
        let r = rec(vec![
            (0, key("KeyA", true)),
            (5, key("KeyB", true)),
            (10, key("KeyA", false)),
            (15, key("KeyB", false)),
        ]);
        for index in [0, 2] {
            let out = delete_event(&r, index);
            assert_eq!(
                out.events.iter().map(|e| e.event).collect::<Vec<_>>(),
                vec![key("KeyB", true), key("KeyB", false)]
            );
        }
        let wheel = rec(vec![
            (0, InputEvent::Wheel { dx: 0, dy: 1 }),
            (1, key("KeyA", true)),
        ]);
        assert_eq!(delete_event(&wheel, 0).events.len(), 1);
        assert_eq!(delete_event(&wheel, 99), wheel);
    }

    #[test]
    fn adding_and_changing_presses_refuses_overlaps() {
        let r = rec(vec![
            (100, key("KeyA", true)),
            (200, key("KeyA", false)),
            (500, key("KeyB", true)),
            (600, key("KeyB", false)),
        ]);
        let a = Input::Key(k("KeyA"));
        assert!(add_press(&r, a, 150, 10).is_err());
        let added = add_press(&r, a, 300, 50).unwrap();
        assert_eq!(presses(&added).len(), 3);
        assert!(added.events.windows(2).all(|w| w[0].t <= w[1].t));

        let changed = change_input(&r, 0, Input::Button(MouseButton::Left)).unwrap();
        assert_eq!(
            changed.events[0].event,
            InputEvent::Button {
                button: MouseButton::Left,
                down: true
            }
        );
        assert_eq!(
            changed.events[1].event,
            InputEvent::Button {
                button: MouseButton::Left,
                down: false
            }
        );
        // Its own press doesn't count as an overlap.
        assert!(change_input(&r, 0, a).is_ok());
        let overlap = rec(vec![
            (0, key("KeyA", true)),
            (10, key("KeyB", true)),
            (20, key("KeyB", false)),
            (30, key("KeyA", false)),
        ]);
        assert!(change_input(&overlap, 1, a).is_err());
    }

    /// A shaky horizontal line: each point wobbles up and down.
    fn shaky(with_click: bool) -> Recording {
        let mut events = Vec::new();
        let mut y_prev = 0;
        for i in 1..=300u64 {
            let y = if i == 300 { 0 } else { (i % 3) as i32 * 2 - 2 };
            events.push((
                i * 8_000,
                InputEvent::MoveRel {
                    dx: 2,
                    dy: y - y_prev,
                },
            ));
            y_prev = y;
        }
        if with_click {
            events.push((
                1_200_000,
                InputEvent::Button {
                    button: MouseButton::Left,
                    down: true,
                },
            ));
            events.push((
                1_260_000,
                InputEvent::Button {
                    button: MouseButton::Left,
                    down: false,
                },
            ));
            events.sort_by_key(|e| e.0);
        }
        rec(events)
    }

    fn roughness(r: &Recording) -> f64 {
        let p = path(r, false);
        p.windows(3)
            .map(|w| (w[2].y - 2.0 * w[1].y + w[0].y).abs())
            .sum::<f64>()
    }

    #[test]
    fn jitter_removal_smooths_and_keeps_the_ends() {
        let r = shaky(false);
        for strength in [Smoothing::Light, Smoothing::Medium, Smoothing::Strong] {
            let out = remove_jitter(&r, false, strength);
            assert!(
                roughness(&out) < roughness(&r) * 0.5,
                "{strength:?}: {} vs {}",
                roughness(&out),
                roughness(&r)
            );
            assert_eq!(last(&out), last(&r));
            assert_eq!(out.duration_us(), r.duration_us(), "timing doesn't change");
        }
        assert!(
            roughness(&remove_jitter(&r, false, Smoothing::Strong))
                <= roughness(&remove_jitter(&r, false, Smoothing::Light))
        );
    }

    #[test]
    fn jitter_removal_keeps_clicks_exactly_where_they_were() {
        let r = shaky(true);
        let before = exact_position_at(&path(&r, false), 1_200_000);
        let out = remove_jitter(&r, false, Smoothing::Strong);
        assert_eq!(exact_position_at(&path(&out, false), 1_200_000), before);
        assert_eq!(presses(&out).len(), 1);
    }

    #[test]
    fn a_curve_with_intent_survives_jitter_removal() {
        let r = compile(
            &[Step::Circle {
                radius: 200.0,
                turns: 1.0,
                start_degrees: 0.0,
                clockwise: true,
                duration: "3s".into(),
            }],
            None,
        )
        .unwrap();
        let out = remove_jitter(&r, false, Smoothing::Medium);
        let centre = (-200.0, 0.0);
        for p in path(&out, false) {
            let d = (p.x - centre.0).hypot(p.y - centre.1);
            assert!((d - 200.0).abs() < 12.0, "{d}");
        }
        assert_eq!(last(&out), (0.0, 0.0));
    }

    #[test]
    fn erasing_lifts_the_button_and_leaves_the_rest_in_place() {
        let down = InputEvent::Button {
            button: MouseButton::Left,
            down: true,
        };
        let up = InputEvent::Button {
            button: MouseButton::Left,
            down: false,
        };
        let mut events = vec![(0, down)];
        events.extend((1..=100u64).map(|i| {
            (
                i * 1000,
                InputEvent::MoveRel {
                    dx: 1,
                    dy: (i % 2) as i32 * 2 - 1,
                },
            )
        }));
        events.push((100_000, up));
        let r = rec(events);
        let out = erase_range(&r, false, 30, 60);
        assert_eq!(last(&out), last(&r), "what's after the gap doesn't move");
        let p = presses(&out);
        assert_eq!(p.len(), 2, "one stroke becomes two: {p:?}");
        assert_eq!((p[0].down_t, p[0].up_t), (0, 30_000));
        assert_eq!((p[1].down_t, p[1].up_t), (60_000, 100_000));
        let points = path(&out, false);
        for q in points.iter().filter(|q| q.t > 30_000 && q.t < 60_000) {
            assert!(held_at(&p, q.t).is_empty());
        }
        assert!(out.events.windows(2).all(|w| w[0].t <= w[1].t));
    }

    #[test]
    fn erasing_over_a_whole_click_removes_it() {
        let r = rec(vec![
            (10_000, InputEvent::MoveRel { dx: 10, dy: 0 }),
            (
                20_000,
                InputEvent::Button {
                    button: MouseButton::Left,
                    down: true,
                },
            ),
            (
                21_000,
                InputEvent::Button {
                    button: MouseButton::Left,
                    down: false,
                },
            ),
            (30_000, InputEvent::MoveRel { dx: 10, dy: 0 }),
            (40_000, InputEvent::MoveRel { dx: 10, dy: 0 }),
        ]);
        let out = erase_range(&r, false, 1, 2);
        assert!(presses(&out).is_empty());
        assert_eq!(last(&out), (30.0, 0.0));
    }

    #[test]
    fn pen_strokes_go_on_the_end_and_are_exact() {
        let r = line();
        let end = r.duration_us();
        let stroke = [(800.0, 100.0), (900.0, 100.0), (900.0, 200.0)];
        let out = append_stroke(&r, false, &stroke, 500.0, Some(MouseButton::Left));
        assert_eq!(last(&out), (900.0, 200.0));
        let p = presses(&out);
        assert_eq!(p.len(), 1);
        assert!(p[0].down_t > end);
        let points = path(&out, false);
        assert_eq!(
            exact_position_at(&points, p[0].down_t),
            (800.0, 100.0),
            "presses at the line's start"
        );
        assert_eq!(
            exact_position_at(&points, p[0].up_t),
            (900.0, 200.0),
            "lifts at its end"
        );
        assert!(out.events.windows(2).all(|w| w[0].t <= w[1].t));
        for e in out.events.iter().filter(|e| e.t > end) {
            if let InputEvent::MoveRel { dx, dy } = e.event {
                assert!(
                    dx.abs() <= 5 && dy.abs() <= 5,
                    "slow enough not to accelerate: {dx},{dy}"
                );
            }
        }
    }

    #[test]
    fn pen_stroke_on_an_empty_absolute_script_starts_there() {
        let r = rec(vec![]);
        let out = append_stroke(&r, true, &[(50.0, 60.0), (70.0, 60.0)], 500.0, None);
        assert_eq!(out.events[0].event, InputEvent::MoveAbs { x: 50, y: 60 });
        let p = path(&out, true);
        assert_eq!((p[p.len() - 1].x, p[p.len() - 1].y), (70.0, 60.0));
    }
}
