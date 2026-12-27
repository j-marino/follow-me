//! Edits to a recording, as used by the visual amend view.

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
    /// The event that put the mouse here. `None` for a relative path's start.
    pub event: Option<usize>,
}

/// A key or button that goes down and up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input {
    Key(Key),
    Button(MouseButton),
}

impl Input {
    pub(crate) fn of(event: &InputEvent) -> Option<(Input, bool)> {
        match *event {
            InputEvent::Key { key, down } => Some((Input::Key(key), down)),
            InputEvent::Button { button, down } => Some((Input::Button(button), down)),
            _ => None,
        }
    }

    pub(crate) fn event(self, down: bool) -> InputEvent {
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

/// Which kind of mouse event a preset plays, as Windows records both.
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

pub fn points_before(points: &[PathPoint], event: usize) -> usize {
    points.partition_point(|p| p.event.is_none_or(|at| at < event))
}

/// Whether any move to `points[from..to]` goes anywhere.
pub fn moves_between(points: &[PathPoint], from: usize, to: usize) -> bool {
    (from.max(1)..to).any(|i| (points[i].x, points[i].y) != (points[i - 1].x, points[i - 1].y))
}

/// Smoothed between points, for showing movement.
pub fn position_at(points: &[PathPoint], t: u64) -> (f64, f64) {
    let after = points.partition_point(|p| p.t <= t);
    let (Some(a), Some(b)) = (after.checked_sub(1).map(|i| points[i]), points.get(after)) else {
        return exact_position_at(points, t);
    };
    let span = (b.t - a.t).max(1) as f64;
    let f = (t - a.t) as f64 / span;
    (a.x + (b.x - a.x) * f, a.y + (b.y - a.y) * f)
}

/// Where a click made at `t` lands: at the last point until the next arrives.
pub fn exact_position_at(points: &[PathPoint], t: u64) -> (f64, f64) {
    let after = points.partition_point(|p| p.t <= t);
    points
        .get(after.saturating_sub(1))
        .map_or((0.0, 0.0), |p| (p.x, p.y))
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

pub fn held_at(presses: &[Press], t: u64) -> Vec<Input> {
    presses
        .iter()
        .filter(|p| p.down_t <= t && t < p.up_t)
        .map(|p| p.input)
        .collect()
}

/// Moves a path point and bends `reach` points each side smoothly with it.
pub fn drag_path(
    recording: &Recording,
    absolute: bool,
    point: usize,
    dx: f64,
    dy: f64,
    reach: usize,
) -> Recording {
    let points = path(recording, absolute);
    drag_path_on(recording, absolute, &points, point, dx, dy, reach).recording
}

/// [`drag_path`], given the recording's path, rewriting only what it bends.
pub struct Bent {
    pub recording: Recording,
    /// `None` where the path changed in some other way too, so it has to be
    /// worked out afresh.
    pub moved: Option<Moved>,
}

pub struct Moved {
    pub window: std::ops::Range<usize>,
    pub to: Vec<(f64, f64)>,
}

pub fn drag_path_on(
    recording: &Recording,
    absolute: bool,
    points: &[PathPoint],
    point: usize,
    dx: f64,
    dy: f64,
    reach: usize,
) -> Bent {
    let unchanged = || Bent {
        recording: recording.clone(),
        moved: Some(Moved {
            window: 0..0,
            to: Vec::new(),
        }),
    };
    let Some(target) = points.get(point) else {
        return unchanged();
    };
    if target.event.is_none() {
        return unchanged();
    }
    let reach = reach.max(1);
    let window = point.saturating_sub(reach - 1)..(point + reach).min(points.len());
    let reach_f = reach as f64;
    let moved: Vec<(f64, f64)> = window
        .clone()
        .map(|i| {
            let p = points[i];
            let distance = i.abs_diff(point) as f64;
            let weight = 0.5 * (1.0 + (std::f64::consts::PI * distance / reach_f).cos());
            ((p.x + dx * weight).round(), (p.y + dy * weight).round())
        })
        .collect();
    let at = |i: usize| -> (f64, f64) {
        if window.contains(&i) {
            moved[i - window.start]
        } else {
            (points[i].x, points[i].y)
        }
    };
    let mut out = recording.clone();
    let mut exact = true;
    // The point after the window moves by a new step too, from a moved one.
    let after = (window.end + 1).min(points.len());
    for (i, p) in points.iter().enumerate().take(after).skip(window.start) {
        let Some(event) = p.event else {
            continue;
        };
        let (x, y) = at(i);
        out.events[event].event = if absolute {
            InputEvent::MoveAbs {
                x: x as i32,
                y: y as i32,
            }
        } else {
            let (px, py) = at(i - 1);
            let (dx, dy) = ((x - px) as i32, (y - py) as i32);
            // A step of nothing isn't a point, so the path loses one.
            exact &= (dx, dy) != (0, 0);
            InputEvent::MoveRel { dx, dy }
        };
    }
    // A relative path always starts at its origin, so moving that moves all.
    if window.start == 0 && points[0].event.is_none() {
        exact &= moved[0] == (points[0].x, points[0].y);
    }
    let before = out.events.len();
    retain_stream(&mut out, absolute);
    exact &= out.events.len() == before;
    Bent {
        recording: out,
        moved: exact.then_some(Moved { window, to: moved }),
    }
}

/// Writes changed positions back into a recording's motion events, dropping
/// the other kind of motion.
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

pub(crate) fn other_stream(event: &InputEvent, absolute: bool) -> bool {
    matches!(
        (event, absolute),
        (InputEvent::MoveAbs { .. }, false) | (InputEvent::MoveRel { .. }, true)
    )
}

fn retain_stream(recording: &mut Recording, absolute: bool) {
    recording
        .events
        .retain(|e| !other_stream(&e.event, absolute));
}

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

/// The Gaussian weight for each whole-microsecond gap, worked out the first time
/// it's needed. Samples come at a few regular gaps, so this spares [`remove_jitter`]
/// an `exp` per neighbour, and gives exactly the weights it would work out.
struct GaussWeights {
    sigma: f64,
    /// NaN until known.
    table: Vec<f64>,
}

impl GaussWeights {
    fn new(sigma: f64, limit: f64) -> Self {
        GaussWeights {
            sigma,
            table: vec![f64::NAN; limit as usize + 1],
        }
    }

    fn get(&mut self, gap_us: u64) -> f64 {
        let slot = &mut self.table[gap_us as usize];
        if slot.is_nan() {
            let (d, sigma) = (gap_us as f64, self.sigma);
            *slot = (-(d * d) / (2.0 * sigma * sigma)).exp();
        }
        *slot
    }
}

/// Removes hand shake from a path by averaging each point with its neighbours
/// in time, between the ends and each press and release, which stay put.
pub fn remove_jitter(recording: &Recording, absolute: bool, strength: Smoothing) -> Recording {
    let points = path(recording, absolute);
    if points.len() < 3 {
        return recording.clone();
    }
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
    let mut weights = GaussWeights::new(sigma, limit);
    let mut moved: Vec<(f64, f64)> = points.iter().map(|p| (p.x, p.y)).collect();
    for pair in anchors.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b <= a + 1 {
            continue;
        }
        let section = &points[a..=b];
        // Only inside this section, so shake isn't averaged across a click.
        let (mut low, mut past) = (0, 0);
        let smooth: Vec<(f64, f64)> = section
            .iter()
            .map(|p| {
                while (p.t as f64 - section[low].t as f64) > limit {
                    low += 1;
                }
                while past < section.len() && (section[past].t as f64 - p.t as f64) <= limit {
                    past += 1;
                }
                let (mut sx, mut sy, mut total) = (0.0, 0.0, 0.0);
                for q in &section[low..past] {
                    let w = weights.get(q.t.abs_diff(p.t));
                    sx += q.x * w;
                    sy += q.y * w;
                    total += w;
                }
                (sx / total, sy / total)
            })
            .collect();
        // Averaging pulls the ends inward: shift them back, fading out quickly.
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

/// Erases part of a line, like a rubber on paper. The mouse still crosses the
/// gap, straight and in the same time, with its buttons up.
pub fn erase_range(recording: &Recording, absolute: bool, from: usize, to: usize) -> Recording {
    erase_ranges(recording, absolute, &[(from.min(to), from.max(to))])
}

/// [`erase_range`] for several parts at once, in order along the path, in one
/// pass: `erasing_thousands_of_parts_of_a_long_script_is_quick`.
pub fn erase_ranges(recording: &Recording, absolute: bool, ranges: &[(usize, usize)]) -> Recording {
    if ranges.is_empty() {
        return recording.clone();
    }
    // Without the other stream, as its events would move the indices used below.
    let mut base = recording.clone();
    retain_stream(&mut base, absolute);
    let points = path(&base, absolute);
    if points.len() < 2 {
        return recording.clone();
    }
    let last = points.len() - 1;
    let mut moved: Vec<(f64, f64)> = points.iter().map(|p| (p.x, p.y)).collect();
    let mut erased = vec![false; points.len()];
    for &(a, b) in ranges {
        let (a, b) = (a.min(last), b.min(last));
        let (start, end) = (points[a], points[b]);
        let span = end.t.saturating_sub(start.t).max(1) as f64;
        for i in a + 1..b {
            let f = (points[i].t - start.t) as f64 / span;
            moved[i] = (
                start.x + (end.x - start.x) * f,
                start.y + (end.y - start.y) * f,
            );
        }
        if a < b {
            erased[a + 1..=b].fill(true);
        }
    }
    let mut out = rewrite_path(&base, absolute, &points, &moved);

    // What's left of each button press outside the gaps, by the order of events,
    // as a press and a move can share a microsecond.
    let mut doomed = vec![false; out.events.len()];
    let mut changes: Vec<(usize, bool, Input)> = Vec::new();
    for press in presses(&out) {
        if !matches!(press.input, Input::Button(_)) {
            continue;
        }
        let first = points_before(&points, press.down);
        let past = press
            .up
            .map_or(points.len(), |up| points_before(&points, up));
        let touched = if first < past {
            erased[first..past].contains(&true)
        } else {
            // One that doesn't move is in a gap if the move after it is.
            erased.get(first) == Some(&true)
        };
        if !touched {
            continue;
        }
        let mut pieces = Vec::new();
        let mut at = first;
        while at < past {
            if erased[at] {
                at += 1;
                continue;
            }
            let from = at;
            while at < past && !erased[at] {
                at += 1;
            }
            // One that goes nowhere would be a click.
            if moves_between(&points, from, at) {
                pieces.push((from, at));
            }
        }
        doomed[press.down] = pieces.first().is_none_or(|piece| piece.0 != first);
        if let Some(up) = press.up {
            doomed[up] = pieces.last().is_none_or(|piece| piece.1 != past);
        }
        for (from, to) in pieces {
            if from != first {
                if let Some(event) = points[from - 1].event {
                    changes.push((event, true, press.input));
                }
            }
            if to != past {
                if let Some(event) = points[to - 1].event {
                    changes.push((event, false, press.input));
                }
            }
        }
    }
    // Releases first and in reverse, so modifiers come up last.
    changes.reverse();
    changes.sort_by_key(|&(after, down, _)| (after, down));
    for same in changes.chunk_by_mut(|a, b| (a.0, a.1) == (b.0, b.1)) {
        if same[0].1 {
            same.reverse();
        }
    }
    let mut merged = Vec::with_capacity(out.events.len() + changes.len());
    let mut changes = changes.into_iter().peekable();
    for (i, e) in out.events.iter().enumerate() {
        if !doomed[i] {
            merged.push(*e);
        }
        while let Some((_, down, input)) = changes.next_if(|change| change.0 == i) {
            merged.push(TimedEvent {
                t: e.t,
                event: input.event(down),
            });
        }
    }
    let duration = recording.duration_us();
    if merged.last().is_none_or(|e| e.t < duration) {
        merged.push(TimedEvent {
            t: duration,
            event: InputEvent::END_MARKER,
        });
    }
    out.events = merged;
    out
}

struct Pen {
    t: u64,
    sent: (i64, i64),
    speed: f64,
    absolute: bool,
}

impl Pen {
    /// Timed by the distance along the whole line, as timing each short piece
    /// alone made every pen the same speed.
    fn travel(&mut self, out: &mut Recording, points: &[(f64, f64)]) {
        let per_event = self.speed * MOTION_INTERVAL_US as f64 / 1e6;
        let corners = without_needless_points(points, per_event);
        let began = self.t;
        let mut gone = 0.0;
        for piece in corners.windows(2) {
            let (from, to) = (piece[0], piece[1]);
            let length = (to.0 - from.0).hypot(to.1 - from.1);
            let steps = (length / per_event).ceil().max(1.0) as u64;
            for i in 1..=steps {
                let f = i as f64 / steps as f64;
                let target = (
                    (from.0 + (to.0 - from.0) * f).round() as i64,
                    (from.1 + (to.1 - from.1) * f).round() as i64,
                );
                let due = began + ((gone + length * f) / self.speed * 1e6).round() as u64;
                self.t = due.max(self.t + 1);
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
            gone += length;
        }
    }

    fn press(&mut self, out: &mut Recording, button: Option<MouseButton>, down: bool) {
        if let Some(button) = button {
            self.t += MOTION_INTERVAL_US;
            out.events.push(TimedEvent {
                t: self.t,
                event: InputEvent::Button { button, down },
            });
        }
    }
}

/// Drops points that a straight move of one event passes within half a count
/// of, so a fast pen doesn't send an event for each point the pointer drew.
fn without_needless_points(points: &[(f64, f64)], per_event: f64) -> Vec<(f64, f64)> {
    let Some(&first) = points.first() else {
        return Vec::new();
    };
    let mut kept = vec![first];
    let mut from = 0;
    for i in 2..points.len() {
        let (a, b) = (points[from], points[i]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = dx.hypot(dy);
        let straight = length > 0.0
            && length <= per_event + 0.5
            && points[from + 1..i].iter().all(|p| {
                let along = ((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length;
                let aside = ((p.0 - a.0) * dy - (p.1 - a.1) * dx).abs() / length;
                aside <= 0.5 && (0.0..=length).contains(&along)
            });
        if !straight {
            from = i - 1;
            kept.push(points[from]);
        }
    }
    if points.len() > 1 {
        kept.push(points[points.len() - 1]);
    }
    kept
}

/// Draws a new line at the end of a script, as with a pen, in [`path`]'s
/// coordinates.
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
    let at = path(&out, absolute).last().map(|p| (p.x, p.y));
    let mut pen = Pen {
        t: recording.duration_us(),
        sent: at.map_or((first.0.round() as i64, first.1.round() as i64), |p| {
            (p.0.round() as i64, p.1.round() as i64)
        }),
        speed: speed.max(1.0),
        absolute,
    };
    let held: Vec<Input> = presses(&out)
        .into_iter()
        .filter(|p| p.up.is_none() && matches!(p.input, Input::Button(_)))
        .map(|p| p.input)
        .collect();
    out.events
        .extend(held.into_iter().rev().map(|input| TimedEvent {
            t: pen.t,
            event: input.event(false),
        }));
    match at {
        Some(at) => pen.travel(&mut out, &[at, first]),
        None => out.events.push(TimedEvent {
            t: pen.t,
            event: InputEvent::MoveAbs {
                x: first.0.round() as i32,
                y: first.1.round() as i32,
            },
        }),
    }
    pen.press(&mut out, button, true);
    pen.travel(&mut out, stroke);
    pen.press(&mut out, button, false);
    out
}

/// Adds a point part-way along the segment starting at point `segment`, so a
/// straight stretch can be bent. Returns the new point's index.
pub fn split_segment(
    recording: &Recording,
    absolute: bool,
    segment: usize,
    fraction: f64,
) -> Option<(Recording, usize)> {
    let points = path(recording, absolute);
    points.get(segment + 1)?.event?;
    let out = split_segments(recording, absolute, &[(segment, fraction)]);
    Some((out, segment + 1))
}

/// [`split_segment`] at several places at once, given in order along the path.
pub fn split_segments(recording: &Recording, absolute: bool, at: &[(usize, f64)]) -> Recording {
    let mut recording = recording.clone();
    retain_stream(&mut recording, absolute);
    let points = path(&recording, absolute);
    let mut events = Vec::with_capacity(recording.events.len() + at.len());
    let mut copied = 0;
    for group in at.chunk_by(|a, b| a.0 == b.0) {
        let segment = group[0].0;
        let (Some(&a), Some(&b)) = (points.get(segment), points.get(segment + 1)) else {
            continue;
        };
        let Some(into) = b.event else { continue };
        events.extend_from_slice(&recording.events[copied..into]);
        let (mut x, mut y) = (a.x, a.y);
        // After anything that happens on the way, which keeps its place.
        let since = events.last().map_or(a.t, |e: &TimedEvent| e.t.max(a.t));
        for &(_, fraction) in group {
            let f = fraction.clamp(0.0, 1.0);
            let t = since + (b.t.saturating_sub(since) as f64 * f) as u64;
            let (to_x, to_y) = (
                (a.x + (b.x - a.x) * f).round(),
                (a.y + (b.y - a.y) * f).round(),
            );
            let event = if absolute {
                InputEvent::MoveAbs {
                    x: to_x as i32,
                    y: to_y as i32,
                }
            } else {
                InputEvent::MoveRel {
                    dx: (to_x - x) as i32,
                    dy: (to_y - y) as i32,
                }
            };
            events.push(TimedEvent { t, event });
            (x, y) = (to_x, to_y);
        }
        let mut end = recording.events[into];
        if !absolute {
            end.event = InputEvent::MoveRel {
                dx: (b.x - x) as i32,
                dy: (b.y - y) as i32,
            };
        }
        events.push(end);
        copied = into + 1;
    }
    events.extend_from_slice(&recording.events[copied..]);
    recording.events = events;
    recording
}

/// Moves a key, button or wheel event in time. Returns its new index.
pub fn move_event(recording: &Recording, index: usize, t: u64) -> (Recording, usize) {
    let mut out = recording.clone();
    let Some(event) = out.events.get(index).copied() else {
        return (out, index);
    };
    let mut t = t;
    let from = event.t;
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
        // Where it already is is always allowed, as an instant press has no room.
        if let Some(before) = before {
            t = t.max((before + 1).min(from));
        }
        if let Some(after) = after {
            t = t.min(after.saturating_sub(1).max(from));
        }
    }
    if t == from {
        return (out, index);
    }
    let moved = out.events.remove(index);
    let (low, high) = (
        out.events.partition_point(|e| e.t < t),
        out.events.partition_point(|e| e.t <= t),
    );
    let at = if t < from {
        high
    } else {
        out.events[low..high]
            .iter()
            .rposition(|e| e.event.is_motion())
            .map_or(low, |i| low + i + 1)
    };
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

/// Deletes an event, and the other end of a press.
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
    fn rec(mut events: Vec<(u64, InputEvent)>) -> Recording {
        events.sort_by_key(|e| e.0);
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
    fn pressed(button: MouseButton, down: bool) -> InputEvent {
        InputEvent::Button { button, down }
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
        assert_eq!(changed.events[0].event, pressed(MouseButton::Left, true));
        assert_eq!(changed.events[1].event, pressed(MouseButton::Left, false));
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
            events.push((1_200_000, pressed(MouseButton::Left, true)));
            events.push((1_260_000, pressed(MouseButton::Left, false)));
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

    /// [`remove_jitter`] as it was before its weights were cached: an `exp` for
    /// every neighbour of every point.
    fn remove_jitter_reference(r: &Recording, absolute: bool, strength: Smoothing) -> Recording {
        let points = path(r, absolute);
        if points.len() < 3 {
            return r.clone();
        }
        let mut anchors = vec![0, points.len() - 1];
        for p in presses(r) {
            for t in [p.down_t, p.up_t] {
                anchors.push(points.partition_point(|q| q.t <= t).saturating_sub(1));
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
        rewrite_path(r, absolute, &points, &moved)
    }

    #[test]
    fn cached_jitter_weights_give_exactly_the_same_path() {
        let mut seed = 11u64;
        let mut next = |below: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % below.max(1)
        };
        for round in 0..300 {
            let absolute = next(2) == 0;
            let n = 1 + next(if round % 10 == 0 { 3_000 } else { 300 });
            let mut t = 0;
            let events = (0..n)
                .map(|i| {
                    // Mostly regular samples, with odd gaps and long pauses.
                    t += match next(20) {
                        0 => next(400_000),
                        1 => 0,
                        2 => next(9_000),
                        _ => 1_000,
                    };
                    TimedEvent {
                        t,
                        event: match (absolute, next(40)) {
                            (_, 0) => pressed(MouseButton::Left, i % 2 == 0),
                            (true, _) => InputEvent::MoveAbs {
                                x: next(400) as i32,
                                y: next(400) as i32,
                            },
                            (false, 1) => InputEvent::MoveAbs { x: 3, y: 3 },
                            (false, _) => InputEvent::MoveRel {
                                dx: next(7) as i32 - 3,
                                dy: next(7) as i32 - 3,
                            },
                        },
                    }
                })
                .collect();
            let r = Recording {
                header: Header::new(false),
                events,
            };
            for strength in [Smoothing::Light, Smoothing::Medium, Smoothing::Strong] {
                assert_eq!(
                    remove_jitter(&r, absolute, strength),
                    remove_jitter_reference(&r, absolute, strength),
                    "round {round}, {strength:?}"
                );
            }
        }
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
        let mut events = vec![(0, pressed(MouseButton::Left, true))];
        events.extend((1..=100u64).map(|i| {
            (
                i * 1000,
                InputEvent::MoveRel {
                    dx: 1,
                    dy: (i % 2) as i32 * 2 - 1,
                },
            )
        }));
        events.push((100_000, pressed(MouseButton::Left, false)));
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
            (20_000, pressed(MouseButton::Left, true)),
            (21_000, pressed(MouseButton::Left, false)),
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

    fn steps_right(count: u64) -> Vec<(u64, InputEvent)> {
        (1..=count)
            .map(|i| (i * 10_000, InputEvent::MoveRel { dx: 5, dy: 0 }))
            .collect()
    }

    #[test]
    fn erasing_across_overlapping_buttons_keeps_the_path_and_pairs() {
        use MouseButton::{Left, Right};
        for (right_up, left_up) in [
            (41_000, 71_000),
            (91_000, 71_000),
            (41_000, 115_000),
            (115_000, 118_000),
        ] {
            let mut e = steps_right(12);
            e.extend([
                (15_000, pressed(Left, true)),
                (21_000, pressed(Right, true)),
                (right_up, pressed(Right, false)),
                (left_up, pressed(Left, false)),
            ]);
            let out = erase_range(&rec(e), false, 1, 10);
            assert_eq!(
                path(&out, false).last().unwrap().x,
                60.0,
                "the path keeps its end"
            );
            let mut held = Vec::new();
            for x in &out.events {
                if let InputEvent::Button { button, down } = x.event {
                    assert_ne!(held.contains(&button), down, "unpaired {button:?}");
                    held.retain(|b| *b != button);
                    if down {
                        held.push(button);
                    }
                }
            }
            assert!(held.is_empty());
            assert!(
                held_at(&presses(&out), 50_000).is_empty(),
                "up across the gap"
            );
        }
    }

    #[test]
    fn erasing_inside_an_unfinished_press_presses_again_after() {
        let mut e = steps_right(10);
        e.push((1_000, pressed(MouseButton::Left, true)));
        let out = erase_range(&rec(e), false, 3, 5);
        assert!(held_at(&presses(&out), 40_000).is_empty());
        assert_eq!(
            held_at(&presses(&out), 90_000),
            [Input::Button(MouseButton::Left)]
        );
    }

    /// The x spans drawn with the button held, in the order the events play.
    fn drawn(r: &Recording, absolute: bool) -> Vec<(i32, i32)> {
        let (mut x, mut held, mut out) = (0, false, Vec::new());
        for e in &r.events {
            let to = match e.event {
                InputEvent::Button { down, .. } => {
                    held = down;
                    x
                }
                InputEvent::MoveRel { dx, .. } if !absolute => x + dx,
                InputEvent::MoveAbs { x: to, .. } if absolute => to,
                _ => x,
            };
            if held && to != x {
                out.push((x, to));
            }
            x = to;
        }
        out
    }

    #[test]
    fn erasing_the_start_of_a_drag_leaves_no_press_there() {
        let mut e = vec![
            (8_000, InputEvent::MoveRel { dx: 100, dy: 0 }),
            (500_000, pressed(MouseButton::Left, true)),
        ];
        e.extend((1..=4).map(|i| (500_000 + i * 8000, InputEvent::MoveRel { dx: 60, dy: 0 })));
        e.push((540_000, pressed(MouseButton::Left, false)));
        let r = split_segments(&rec(e), false, &[(0, 0.8), (1, 1.0 / 3.0)]);
        let out = erase_range(&r, false, 1, 3);
        assert_eq!(drawn(&out, false).first(), Some(&(120, 160)));
    }

    #[test]
    fn erasing_works_whatever_shares_the_moment() {
        // Windows records both kinds of movement, in either order.
        for (absolute, other_first, gap) in [
            (false, true, 50),
            (false, true, 0),
            (true, true, 50),
            (true, true, 0),
            (true, false, 9),
        ] {
            let left = MouseButton::Left;
            let mut e = vec![
                (0, InputEvent::MoveAbs { x: 0, y: 0 }),
                (1000, pressed(left, true)),
            ];
            for i in 1..=4 {
                let rel = InputEvent::MoveRel { dx: 50, dy: 0 };
                let abs = InputEvent::MoveAbs {
                    x: i as i32 * 50,
                    y: 0,
                };
                let (this, other) = if absolute { (abs, rel) } else { (rel, abs) };
                let (a, b) = if other_first {
                    (other, this)
                } else {
                    (this, other)
                };
                e.extend([(i * 8000, a), (i * 8000 + gap, b)]);
            }
            e.push((40_000, pressed(left, false)));
            let first = if absolute { 1 } else { 2 };
            let r = split_segments(&rec(e), absolute, &[(first, 0.2), (first, 0.8)]);
            let out = erase_range(&r, absolute, first + 1, first + 2);
            let spans = drawn(&out, absolute);
            let under = if absolute { 75 } else { 125 };
            assert!(
                !spans.iter().any(|&(a, b)| a < under && under < b),
                "{gap} {spans:?}"
            );
            let length: i32 = spans.iter().map(|(a, b)| b - a).sum();
            assert_eq!(length, 200 - 30, "only the gap is lifted: {spans:?}");
        }
    }

    #[test]
    fn what_is_left_of_a_press_that_goes_nowhere_is_no_click() {
        let left = MouseButton::Left;
        let at = |x| InputEvent::MoveAbs { x, y: 0 };
        let e = vec![
            (0, at(100)),
            (10_000, pressed(left, true)),
            (20_000, at(200)),
            (30_000, at(300)),
            (40_000, at(300)),
            (50_000, pressed(left, false)),
        ];
        let out = erase_range(&rec(e), true, 0, 2);
        assert!(presses(&out).is_empty(), "{:?}", out.events);
    }

    #[test]
    fn the_pen_keeps_its_speed_on_freehand_strokes() {
        let stroke: Vec<(f64, f64)> = (0..=300).map(|i| (f64::from(i) * 2.0, 0.0)).collect();
        for (speed, expected) in [(500.0, 1_200_000u64), (5000.0, 120_000)] {
            let out = append_stroke(&rec(vec![]), false, &stroke, speed, None);
            let took = out.duration_us();
            assert!(took.abs_diff(expected) <= 30_000, "{speed}: {took}");
            assert_eq!(path(&out, false).last().unwrap().x, 600.0);
        }
    }

    #[test]
    fn the_pen_doesnt_draw_on_its_way_to_a_new_line() {
        let r = rec(vec![
            (1_000, pressed(MouseButton::Left, true)),
            (8_000, InputEvent::MoveRel { dx: 4, dy: 0 }),
        ]);
        let line = [(100.0, 100.0), (150.0, 100.0)];
        let out = append_stroke(&r, false, &line, 500.0, Some(MouseButton::Left));
        assert!(
            held_at(&presses(&out), 100_000).is_empty(),
            "travels with it up"
        );
        assert_eq!(presses(&out).len(), 2);
    }

    #[test]
    fn moving_an_event_nowhere_changes_nothing_and_chords_keep_order() {
        let chord = rec(vec![
            (1_000, key("ControlLeft", true)),
            (1_000, key("KeyT", true)),
            (5_000, key("KeyT", false)),
            (5_000, key("ControlLeft", false)),
        ]);
        for i in 0..chord.events.len() {
            let (out, at) = move_event(&chord, i, chord.events[i].t);
            assert_eq!((out, at), (chord.clone(), i), "event {i}");
        }
        let instant = rec(vec![
            (1_000, key("KeyT", true)),
            (1_000, key("KeyT", false)),
        ]);
        let (out, _) = move_event(&instant, 0, 1_000);
        assert_eq!(out, instant, "never up before it's down");
    }

    #[test]
    fn a_moved_event_lands_after_that_moments_motion_and_never_passes_what_it_meets() {
        let r = rec(vec![
            (100, key("KeyA", true)),
            (500, InputEvent::MoveRel { dx: 1, dy: 0 }),
            (500, key("KeyB", true)),
            (900, key("KeyC", true)),
        ]);
        let (later, at) = move_event(&r, 0, 500);
        assert_eq!(at, 1, "after the motion, before KeyB");
        assert_eq!(later.events[at].event, key("KeyA", true));
        let (earlier, at) = move_event(&r, 3, 500);
        assert_eq!(at, 3, "after KeyB, which it meets");
        assert_eq!(earlier.events[at].event, key("KeyC", true));
    }

    #[test]
    fn erasing_lets_go_in_reverse_and_presses_again_in_order() {
        use MouseButton::{Left, Right};
        let mut e = steps_right(12);
        e.extend([
            (1_000, pressed(Left, true)),
            (2_000, pressed(Right, true)),
            (125_000, pressed(Right, false)),
            (126_000, pressed(Left, false)),
        ]);
        let out = erase_range(&rec(e), false, 4, 8);
        let buttons: Vec<InputEvent> = out
            .events
            .iter()
            .map(|e| e.event)
            .filter(|e| matches!(e, InputEvent::Button { .. }))
            .collect();
        assert_eq!(
            buttons,
            [
                pressed(Left, true),
                pressed(Right, true),
                pressed(Right, false),
                pressed(Left, false),
                pressed(Left, true),
                pressed(Right, true),
                pressed(Right, false),
                pressed(Left, false),
            ]
        );
    }

    #[test]
    fn erasing_thousands_of_parts_of_a_long_script_is_quick() {
        let mut e = steps_right(200_000);
        e.push((5, pressed(MouseButton::Left, true)));
        let r = rec(e);
        let parts: Vec<(usize, usize)> = (0..5_000).map(|k| (k * 40 + 1, k * 40 + 20)).collect();
        let started = std::time::Instant::now();
        let out = erase_ranges(&r, false, &parts);
        assert_eq!(last(&out), last(&r));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn erasing_all_that_a_press_draws_leaves_no_click() {
        for finished in [true, false] {
            let mut e = steps_right(12);
            e.push((15_000, pressed(MouseButton::Left, true)));
            if finished {
                e.push((125_000, pressed(MouseButton::Left, false)));
            }
            let out = erase_range(&rec(e), false, 1, 12);
            assert!(presses(&out).is_empty(), "{:?}", presses(&out));
        }
    }

    #[test]
    fn erasing_at_the_end_keeps_the_scripts_length() {
        let mut e = steps_right(12);
        e.push((15_000, pressed(MouseButton::Left, true)));
        e.push((400_000, pressed(MouseButton::Left, false)));
        let r = rec(e);
        assert_eq!(erase_range(&r, false, 1, 12).duration_us(), 400_000);
    }

    /// The whole-path rewrite drag_path used before it only rewrote the window.
    fn drag_path_whole(
        r: &Recording,
        absolute: bool,
        point: usize,
        dx: f64,
        dy: f64,
        reach: usize,
    ) -> Recording {
        let points = path(r, absolute);
        if points.get(point).is_none_or(|p| p.event.is_none()) {
            return r.clone();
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
        rewrite_path(r, absolute, &points, &moved)
    }

    #[test]
    fn bending_only_the_window_matches_rewriting_the_whole_path() {
        let mut seed = 5u64;
        let mut next = |below: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % below.max(1)
        };
        for _ in 0..3_000 {
            let absolute = next(2) == 0;
            let n = 1 + next(60);
            let events = (0..n)
                .map(|i| TimedEvent {
                    t: i * 1_000,
                    event: match (absolute, next(5)) {
                        (_, 0) => pressed(MouseButton::Left, i % 2 == 0),
                        (true, _) => InputEvent::MoveAbs {
                            x: next(400) as i32,
                            y: next(400) as i32,
                        },
                        (false, 1) => InputEvent::MoveAbs { x: 3, y: 3 },
                        (false, _) => InputEvent::MoveRel {
                            dx: next(7) as i32 - 3,
                            dy: next(7) as i32 - 3,
                        },
                    },
                })
                .collect();
            let r = Recording {
                header: Header::new(false),
                events,
            };
            let points = path(&r, absolute);
            let point = next(points.len() as u64 + 1) as usize;
            let (dx, dy) = (next(41) as f64 - 20.0 + 0.3, next(41) as f64 - 20.0);
            let reach = next(12) as usize;
            let whole = drag_path_whole(&r, absolute, point, dx, dy, reach);
            let bent = drag_path_on(&r, absolute, &points, point, dx, dy, reach);
            assert_eq!(bent.recording, whole);
            if let Some(m) = bent.moved {
                // Patching the points gives the path of what it made.
                let mut patched = points.clone();
                for (i, at) in m.window.zip(m.to) {
                    (patched[i].x, patched[i].y) = at;
                }
                assert_eq!(patched, path(&whole, absolute));
            }
        }
    }
}
