//! Converts a recording to math steps: each press and release becomes an anchor,
//! and the movement between anchors becomes a straight line or smooth curves.

use crate::amend::{moves_between, path, points_before, presses, Input, PathPoint, Press};
use crate::event::{InputEvent, MouseButton};
use crate::keys::Key;
use crate::math::Step;
use crate::recording::Recording;
use std::collections::HashMap;

/// How movement between anchors is described.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// One straight line between each pair of anchors.
    Lines,
    /// Smooth curves, following the recorded movement.
    Curves,
}

/// Presses that start within this time of each other count as one chord.
const CHORD_US: u64 = 30_000;
/// How far a curve may stray from the recorded path before it's split.
const CURVE_TOLERANCE: f64 = 3.0;
const MAX_SPLIT_DEPTH: u32 = 12;

#[derive(Clone, Debug, PartialEq)]
pub struct MathResult {
    pub steps: Vec<Step>,
    /// The furthest the new path strays from the recording, in counts.
    pub max_deviation: f64,
}

/// Whole milliseconds, from the running total rather than each step's own.
fn duration(from: u64, to: u64) -> String {
    let ms = whole_ms(to).saturating_sub(whole_ms(from)).max(1);
    format!("{ms}ms")
}

fn whole_ms(t: u64) -> u64 {
    t.saturating_add(500) / 1000
}

/// A moment that has to come out exactly: the start, each press, release and
/// scroll, and the end.
#[derive(Clone, Copy)]
struct Anchor {
    t: u64,
    /// The point the pointer is at then, in the order the events play.
    point: usize,
    /// The moment in the steps, which are in whole milliseconds.
    ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Does {
    /// Either end of a press: its group, and which step of the group's it is.
    Press(usize, usize),
    Scroll,
}

/// A run of overlapping presses.
struct Group<'a> {
    presses: Vec<&'a Press>,
    /// Whether one hold can say it all.
    hold: bool,
}

impl<'a> Group<'a> {
    fn new(presses: Vec<&'a Press>, recording: &Recording, points: &[PathPoint]) -> Self {
        let up = |p: &Press| p.up.unwrap_or(usize::MAX);
        let (down, down_t) = (presses[0].down, presses[0].down_t);
        let last_down = presses.iter().map(|p| p.down).max().unwrap_or(down);
        let end = presses.iter().map(|p| up(p)).max().unwrap_or(down);
        let up_t = presses.iter().map(|p| p.up_t).max().unwrap_or(down_t);
        let all_down_at_once = presses.iter().all(|p| up(p) > last_down);
        // A hold presses its keys before its buttons.
        let keys_first = presses
            .windows(2)
            .all(|w| matches!(w[0].input, Input::Key(_)) || matches!(w[1].input, Input::Button(_)));
        let inside = &recording.events[down..end.min(recording.events.len())];
        let scrolls = inside
            .iter()
            .any(|e| matches!(e.event, InputEvent::Wheel { .. }) && !e.event.is_end_marker());
        let at = |event| points_before(points, event);
        let still = !moves_between(points, at(down), at(end));
        // Nearly together counts, but only where no position depends on the moment.
        let chord = still
            && presses.iter().all(|p| {
                p.down_t.abs_diff(down_t) <= CHORD_US && p.up_t.abs_diff(up_t) <= CHORD_US
            });
        // Otherwise only exactly together, as a hold lets go in reverse.
        let together = presses.iter().all(|p| {
            (whole_ms(p.down_t), at(p.down)) == (whole_ms(down_t), at(down))
                && (whole_ms(p.up_t), at(up(p))) == (whole_ms(up_t), at(end))
        }) && presses.windows(2).all(|w| up(w[0]) >= up(w[1]));
        let hold = all_down_at_once && keys_first && !scrolls && (chord || together);
        Group { presses, hold }
    }
}

/// The anchors, and which one each event is.
struct Timeline {
    anchors: Vec<Anchor>,
    of_event: Vec<usize>,
    /// When each press that's still held is let go, by the event that pressed it.
    let_go: HashMap<usize, usize>,
}

impl Timeline {
    fn new(recording: &Recording, points: &[PathPoint], groups: &[Group]) -> Self {
        let mut anchors = vec![Anchor {
            t: 0,
            point: 0,
            ms: 0,
        }];
        let mut latest: Option<Does> = None;
        let mut add = |anchors: &mut Vec<Anchor>, t: u64, point: usize, does: Option<Does>| {
            let last = anchors[anchors.len() - 1];
            let mut ms = whole_ms(t).max(last.ms);
            if ms == last.ms {
                // Steps that start together keep their order only if they're
                // written in it. Anything else needs a moment of its own, but
                // nothing else may have one, as each makes what follows later.
                let out_of_order = match (latest, does) {
                    (Some(Does::Press(g, child)), Some(Does::Press(h, next))) => {
                        g == h && next < child
                    }
                    (Some(was), Some(now)) => (was == Does::Scroll) != (now == Does::Scroll),
                    _ => false,
                };
                if out_of_order || point != last.point {
                    ms += 1;
                }
            }
            if ms > last.ms {
                anchors.push(Anchor { t, point, ms });
            }
            if does.is_some() {
                latest = does;
            }
            anchors.len() - 1
        };

        let mut role: Vec<Option<Does>> = vec![None; recording.events.len()];
        let mut held = Vec::new();
        for (g, group) in groups.iter().enumerate() {
            for (i, p) in group.presses.iter().enumerate() {
                let does = Does::Press(g, if group.hold { 0 } else { i });
                role[p.down] = Some(does);
                match p.up {
                    Some(up) => role[up] = Some(does),
                    None => held.push((p.down, does)),
                }
            }
        }
        for (i, e) in recording.events.iter().enumerate() {
            if matches!(e.event, InputEvent::Wheel { .. }) && !e.event.is_end_marker() {
                role[i] = Some(Does::Scroll);
            }
        }
        let mut of_event = vec![0; recording.events.len()];
        for (i, e) in recording.events.iter().enumerate() {
            let Some(does) = role[i] else { continue };
            let point = points_before(points, i).saturating_sub(1);
            of_event[i] = add(&mut anchors, e.t, point, Some(does));
        }
        let (end_t, end) = (recording.duration_us(), points.len().saturating_sub(1));
        let mut let_go = HashMap::new();
        for (down, does) in held.into_iter().rev() {
            let_go.insert(down, add(&mut anchors, end_t, end, Some(does)));
        }
        add(&mut anchors, end_t, end, None);
        Timeline {
            anchors,
            of_event,
            let_go,
        }
    }

    fn last(&self) -> usize {
        self.anchors.len() - 1
    }

    fn down(&self, press: &Press) -> usize {
        self.of_event[press.down]
    }

    fn up(&self, press: &Press) -> usize {
        press
            .up
            .map_or_else(|| self.let_go[&press.down], |up| self.of_event[up])
    }

    fn wait(&self, from: usize, to: usize) -> String {
        format!(
            "{}ms",
            self.anchors[to].ms.saturating_sub(self.anchors[from].ms)
        )
    }
}

/// The recorded points between two anchors, with exact ends, on the steps' clock.
fn section(points: &[PathPoint], a: Anchor, b: Anchor) -> Vec<(f64, f64, u64)> {
    let (from, to) = (a.ms * 1000, b.ms * 1000);
    let place = |i: usize| points.get(i).map_or((0.0, 0.0), |p| (p.x, p.y));
    let on_clock = |t: u64| {
        let span = b.t.saturating_sub(a.t);
        if span == 0 {
            return to;
        }
        let into = t.clamp(a.t, b.t) - a.t;
        from + (u128::from(into) * u128::from(to - from) / u128::from(span)) as u64
    };
    let start = place(a.point);
    let mut out = vec![(start.0, start.1, from)];
    for p in points.iter().take(b.point).skip(a.point + 1) {
        out.push((p.x, p.y, on_clock(p.t)));
    }
    let end = place(b.point);
    out.push((end.0, end.1, to));
    out
}

fn distance_to_chord(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx * dx + dy * dy;
    if len == 0.0 {
        return (p.0 - a.0).hypot(p.1 - a.1);
    }
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len).clamp(0.0, 1.0);
    (p.0 - (a.0 + t * dx)).hypot(p.1 - (a.1 + t * dy))
}

fn bezier(p: [(f64, f64); 4], t: f64) -> (f64, f64) {
    let q = 1.0 - t;
    let (a, b, c, d) = (q * q * q, 3.0 * q * q * t, 3.0 * q * t * t, t * t * t);
    (
        a * p[0].0 + b * p[1].0 + c * p[2].0 + d * p[3].0,
        a * p[0].1 + b * p[1].1 + c * p[2].1 + d * p[3].1,
    )
}

/// Fits one cubic curve through a stretch by least squares, timed to match it.
/// Returns its control points, and the point that strays furthest.
fn fit_cubic(s: &[(f64, f64, u64)]) -> ([(f64, f64); 4], f64, usize) {
    let p0 = (s[0].0, s[0].1);
    let p3 = (s[s.len() - 1].0, s[s.len() - 1].1);
    let (t0, t1) = (s[0].2 as f64, s[s.len() - 1].2 as f64);
    let param = |t: u64| ((t as f64 - t0) / (t1 - t0).max(1.0)).clamp(0.0, 1.0);
    let (mut a11, mut a12, mut a22) = (0.0, 0.0, 0.0);
    let (mut bx1, mut bx2, mut by1, mut by2) = (0.0, 0.0, 0.0, 0.0);
    for q in s {
        let t = param(q.2);
        let u = 1.0 - t;
        let (b0, b1, b2, b3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        a11 += b1 * b1;
        a12 += b1 * b2;
        a22 += b2 * b2;
        let rx = q.0 - b0 * p0.0 - b3 * p3.0;
        let ry = q.1 - b0 * p0.1 - b3 * p3.1;
        bx1 += b1 * rx;
        bx2 += b2 * rx;
        by1 += b1 * ry;
        by2 += b2 * ry;
    }
    let det = a11 * a22 - a12 * a12;
    let third = |a: (f64, f64), b: (f64, f64)| (a.0 + (b.0 - a.0) / 3.0, a.1 + (b.1 - a.1) / 3.0);
    let (c1, c2) = if det.abs() < 1e-9 {
        (third(p0, p3), third(p3, p0))
    } else {
        (
            ((a22 * bx1 - a12 * bx2) / det, (a22 * by1 - a12 * by2) / det),
            ((a11 * bx2 - a12 * bx1) / det, (a11 * by2 - a12 * by1) / det),
        )
    };
    let curve = [p0, c1, c2, p3];
    let (mut worst, mut at) = (0.0, s.len() / 2);
    for (i, q) in s.iter().enumerate() {
        let c = bezier(curve, param(q.2));
        let d = (q.0 - c.0).hypot(q.1 - c.1);
        if d > worst {
            worst = d;
            at = i;
        }
    }
    (curve, worst, at)
}

struct Converter {
    style: Style,
    deviation: f64,
}

impl Converter {
    fn line(&self, a: (f64, f64, u64), b: (f64, f64, u64)) -> Step {
        Step::Line {
            dx: (b.0 - a.0).round(),
            dy: (b.1 - a.1).round(),
            duration: duration(a.2, b.2),
        }
    }

    fn curves(&mut self, s: &[(f64, f64, u64)], depth: u32, out: &mut Vec<Step>) {
        let (a, b) = (s[0], s[s.len() - 1]);
        let straight = s
            .iter()
            .map(|q| distance_to_chord((q.0, q.1), (a.0, a.1), (b.0, b.1)))
            .fold(0.0, f64::max);
        if straight <= CURVE_TOLERANCE || s.len() < 4 {
            self.deviation = self.deviation.max(straight);
            out.push(self.line(a, b));
            return;
        }
        let (curve, worst, at) = fit_cubic(s);
        if worst > CURVE_TOLERANCE && depth < MAX_SPLIT_DEPTH {
            // Both halves need a whole millisecond, or what follows would be late,
            // so it's the nearest point to the worst that gives them one.
            let (from, to) = (whole_ms(a.2), whole_ms(b.2));
            let inner = 1..s.len() - 1;
            let first = s[inner.clone()].partition_point(|q| whole_ms(q.2) <= from) + 1;
            let past = s[inner].partition_point(|q| whole_ms(q.2) < to) + 1;
            if first < past {
                let at = at.clamp(first, past - 1);
                self.curves(&s[..=at], depth + 1, out);
                self.curves(&s[at..], depth + 1, out);
                return;
            }
        }
        self.deviation = self.deviation.max(worst);
        let relative = |p: (f64, f64)| (p.0 - a.0, p.1 - a.1);
        let (c1, c2) = (relative(curve[1]), relative(curve[2]));
        out.push(Step::Curve {
            dx: (b.0 - a.0).round(),
            dy: (b.1 - a.1).round(),
            c1x: c1.0.round(),
            c1y: c1.1.round(),
            c2x: c2.0.round(),
            c2y: c2.1.round(),
            duration: duration(a.2, b.2),
        });
    }

    /// Movement from one anchor to the next, or a wait if there's none.
    fn motion(&mut self, points: &[PathPoint], a: Anchor, b: Anchor) -> Vec<Step> {
        if b.ms <= a.ms {
            return Vec::new();
        }
        let s = section(points, a, b);
        let moved = s.iter().any(|q| q.0 != s[0].0 || q.1 != s[0].1);
        if !moved {
            return vec![Step::Wait {
                duration: format!("{}ms", b.ms - a.ms),
            }];
        }
        let mut out = Vec::new();
        match self.style {
            Style::Lines => {
                let (from, to) = (s[0], s[s.len() - 1]);
                for q in &s {
                    self.deviation = self.deviation.max(distance_to_chord(
                        (q.0, q.1),
                        (from.0, from.1),
                        (to.0, to.1),
                    ));
                }
                out.push(self.line(from, to));
            }
            Style::Curves => self.curves(&s, 0, &mut out),
        }
        out
    }

    /// Everything but presses from one anchor to another: the movement, and each
    /// scroll where it happened.
    fn between(&mut self, script: &Script, from: usize, to: usize) -> Vec<Step> {
        let mut out = Vec::new();
        for at in from..to {
            out.extend(self.motion(
                &script.points,
                script.time.anchors[at],
                script.time.anchors[at + 1],
            ));
            out.extend(script.scrolls[at + 1].iter().cloned());
        }
        out
    }
}

/// What's being converted.
struct Script {
    points: Vec<PathPoint>,
    time: Timeline,
    /// The scrolls at each anchor.
    scrolls: Vec<Vec<Step>>,
}

fn split_inputs(list: &[&Press]) -> (Vec<Key>, Vec<MouseButton>) {
    let mut keys = Vec::new();
    let mut buttons = Vec::new();
    for p in list {
        match p.input {
            Input::Key(k) => keys.push(k),
            Input::Button(b) => buttons.push(b),
        }
    }
    (keys, buttons)
}

/// Runs of overlapping presses. Overlap goes by the order of events, as two can
/// share a microsecond.
fn group(all: &[Press]) -> Vec<Vec<&Press>> {
    let mut sorted: Vec<&Press> = all.iter().collect();
    sorted.sort_by_key(|p| p.down);
    let mut out: Vec<Vec<&Press>> = Vec::new();
    let mut end = 0;
    for p in sorted {
        let up = p.up.unwrap_or(usize::MAX);
        match out.last_mut() {
            Some(current) if p.down < end => {
                current.push(p);
                end = end.max(up);
            }
            _ => {
                out.push(vec![p]);
                end = up;
            }
        }
    }
    out
}

/// In absolute mode it begins by moving to the start.
pub fn to_math(recording: &Recording, absolute: bool, style: Style) -> MathResult {
    let points = path(recording, absolute);
    let all = presses(recording);
    let groups: Vec<Group> = group(&all)
        .into_iter()
        .map(|presses| Group::new(presses, recording, &points))
        .collect();
    let time = Timeline::new(recording, &points, &groups);
    let mut scrolls = vec![Vec::new(); time.anchors.len()];
    for (i, e) in recording.events.iter().enumerate() {
        match e.event {
            InputEvent::Wheel { dx, dy } if !e.event.is_end_marker() => {
                scrolls[time.of_event[i]].push(Step::Scroll { dx, dy });
            }
            _ => {}
        }
    }
    let script = Script {
        points,
        time,
        scrolls,
    };
    let time = &script.time;
    let mut c = Converter {
        style,
        deviation: 0.0,
    };
    let mut steps = Vec::new();
    if absolute {
        if let Some(first) = script.points.first() {
            steps.push(Step::MoveTo {
                x: first.x as i32,
                y: first.y as i32,
            });
        }
    }
    steps.extend(script.scrolls[0].iter().cloned());
    let mut at = 0;
    for Group { presses, hold } in &groups {
        let start = time.down(presses[0]);
        let end = presses.iter().map(|p| time.up(p)).max().unwrap_or(start);
        steps.extend(c.between(&script, at, start));

        let inside = c.between(&script, start, end);
        let still = inside.iter().all(|s| matches!(s, Step::Wait { .. }));
        let mut parts: Vec<Step> = if *hold {
            let (keys, buttons) = split_inputs(presses);
            vec![Step::Hold {
                keys,
                buttons,
                duration: time.wait(start, end),
            }]
        } else {
            presses
                .iter()
                .map(|p| {
                    let (keys, buttons) = split_inputs(&[*p]);
                    let down = time.down(p);
                    let hold = Step::Hold {
                        keys,
                        buttons,
                        duration: time.wait(down, time.up(p)),
                    };
                    if down == start {
                        hold
                    } else {
                        Step::Repeat {
                            count: 1,
                            steps: vec![
                                Step::Wait {
                                    duration: time.wait(start, down),
                                },
                                hold,
                            ],
                        }
                    }
                })
                .collect()
        };
        if !still {
            parts.push(Step::Repeat {
                count: 1,
                steps: inside,
            });
        }
        if parts.len() == 1 {
            steps.append(&mut parts);
        } else {
            steps.push(Step::Together { steps: parts });
        }
        at = end.max(at);
    }
    steps.extend(c.between(&script, at, time.last()));
    MathResult {
        steps,
        max_deviation: c.deviation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::amend::exact_position_at;
    use crate::event::{InputEvent, TimedEvent};
    use crate::math::{compile, compile_with};
    use crate::recording::Header;

    fn k(n: &str) -> Key {
        Key::from_name(n).unwrap()
    }
    fn key(n: &str, down: bool) -> InputEvent {
        InputEvent::Key { key: k(n), down }
    }
    fn click(down: bool) -> InputEvent {
        InputEvent::Button {
            button: MouseButton::Left,
            down,
        }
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

    /// A wobbly walk to (300, 0), a click there, then a wobbly walk to (300, 200).
    fn two_legs() -> Recording {
        let mut events = Vec::new();
        let mut t = 0;
        let mut y = 0;
        for i in 0..150 {
            t += 8000;
            let next = if i == 149 { 0 } else { (i % 5) - 2 };
            events.push((
                t,
                InputEvent::MoveRel {
                    dx: 2,
                    dy: next - y,
                },
            ));
            y = next;
        }
        t += 100_000;
        events.push((t, click(true)));
        t += 50_000;
        events.push((t, click(false)));
        for _ in 0..100 {
            t += 8000;
            events.push((t, InputEvent::MoveRel { dx: 0, dy: 2 }));
        }
        rec(events)
    }

    fn end_of(r: &Recording) -> (f64, f64) {
        let p = path(r, false);
        (p[p.len() - 1].x, p[p.len() - 1].y)
    }

    #[test]
    fn lines_style_joins_click_points_with_straight_lines() {
        let r = two_legs();
        let m = to_math(&r, false, Style::Lines);
        let lines = m
            .steps
            .iter()
            .filter(|s| matches!(s, Step::Line { .. }))
            .count();
        assert_eq!(lines, 2, "{:?}", m.steps);
        let out = compile(&m.steps, None).unwrap();
        assert_eq!(end_of(&out), (300.0, 200.0), "ends where the recording did");
        // The click is at the same place, at nearly the same time.
        let p = presses(&out);
        assert_eq!(p.len(), 1);
        let at = exact_position_at(&path(&out, false), p[0].down_t);
        assert_eq!(at, (300.0, 0.0));
        assert!(p[0].down_t.abs_diff(presses(&r)[0].down_t) < 5_000);
        // Straight: nothing wobbles on the first leg.
        assert!(path(&out, false)
            .iter()
            .filter(|q| q.x < 300.0)
            .all(|q| q.y == 0.0));
    }

    #[test]
    fn curves_style_follows_a_curved_path_closely() {
        let r = compile(
            &[Step::Circle {
                radius: 150.0,
                turns: 0.75,
                start_degrees: 0.0,
                clockwise: true,
                duration: "2s".into(),
            }],
            None,
        )
        .unwrap();
        let m = to_math(&r, false, Style::Curves);
        assert!(
            m.max_deviation <= CURVE_TOLERANCE + 0.5,
            "{}",
            m.max_deviation
        );
        assert!(
            m.steps.iter().any(|s| matches!(s, Step::Curve { .. })),
            "{:?}",
            m.steps
        );
        assert!(
            m.steps.len() < 12,
            "far fewer steps than points: {}",
            m.steps.len()
        );
        let out = compile(&m.steps, None).unwrap();
        assert_eq!(end_of(&out), end_of(&r));
        assert!(out.duration_us().abs_diff(r.duration_us()) < 20_000);
        // The result stays near the original at matching times.
        let (a, b) = (path(&r, false), path(&out, false));
        for q in a.iter().step_by(10) {
            let at = crate::amend::position_at(&b, q.t);
            assert!(
                (at.0 - q.x).hypot(at.1 - q.y) < 8.0,
                "{:?} vs {at:?}",
                (q.x, q.y)
            );
        }
    }

    #[test]
    fn a_straight_recording_uses_a_line_even_for_curves() {
        let r = compile(
            &[Step::Line {
                dx: 500.0,
                dy: 100.0,
                duration: "1s".into(),
            }],
            None,
        )
        .unwrap();
        let m = to_math(&r, false, Style::Curves);
        assert_eq!(m.steps.len(), 1);
        assert!(matches!(m.steps[0], Step::Line { .. }));
    }

    #[test]
    fn chords_stay_together_and_keyboard_only_scripts_work() {
        let r = rec(vec![
            (1_000_000, key("ControlLeft", true)),
            (1_010_000, key("KeyT", true)),
            (1_100_000, key("KeyT", false)),
            (1_110_000, key("ControlLeft", false)),
            (2_000_000, key("KeyA", true)),
            (2_050_000, key("KeyA", false)),
        ]);
        let m = to_math(&r, false, Style::Curves);
        let out = compile(&m.steps, None).unwrap();
        let p = presses(&out);
        assert_eq!(p.len(), 3);
        assert!(p[0].down_t.abs_diff(1_000_000) < 2_000);
        assert!(
            matches!(&m.steps[1], Step::Hold { keys, .. } if keys.len() == 2),
            "{:?}",
            m.steps
        );
        assert!(p
            .iter()
            .any(|q| q.input == Input::Key(k("KeyA")) && q.down_t.abs_diff(2_000_000) < 5_000));
    }

    #[test]
    fn overlapping_presses_with_different_timing_keep_their_order() {
        let r = rec(vec![
            (0, key("KeyW", true)),
            (500_000, key("KeyE", true)),
            (600_000, key("KeyE", false)),
            (1_000_000, key("KeyW", false)),
        ]);
        let m = to_math(&r, false, Style::Lines);
        let p = presses(&compile(&m.steps, None).unwrap());
        let e = p.iter().find(|q| q.input == Input::Key(k("KeyE"))).unwrap();
        let w = p.iter().find(|q| q.input == Input::Key(k("KeyW"))).unwrap();
        assert_eq!(e.down_t, 500_000);
        assert_eq!(e.up_t, 600_000);
        assert_eq!((w.down_t, w.up_t), (0, 1_000_000));
    }

    #[test]
    fn dragging_with_a_button_moves_while_held() {
        let r = {
            let mut e = vec![(0, click(true))];
            e.extend((1..=100u64).map(|i| (i * 8000, InputEvent::MoveRel { dx: 3, dy: 1 })));
            e.push((800_000, click(false)));
            rec(e)
        };
        let m = to_math(&r, false, Style::Lines);
        let out = compile(&m.steps, None).unwrap();
        let p = presses(&out);
        assert_eq!(
            exact_position_at(&path(&out, false), p[0].down_t),
            (0.0, 0.0)
        );
        assert_eq!(
            exact_position_at(&path(&out, false), p[0].up_t),
            (300.0, 100.0)
        );
    }

    #[test]
    fn absolute_recordings_start_from_their_position() {
        let r = rec(vec![
            (0, InputEvent::MoveAbs { x: 500, y: 300 }),
            (100_000, InputEvent::MoveAbs { x: 600, y: 300 }),
            (200_000, click(true)),
            (250_000, click(false)),
        ]);
        let m = to_math(&r, true, Style::Lines);
        assert!(matches!(m.steps[0], Step::MoveTo { x: 500, y: 300 }));
        let out = compile_with(&m.steps, None, true).unwrap();
        let p = path(&out, true);
        assert_eq!((p[p.len() - 1].x, p[p.len() - 1].y), (600.0, 300.0));
        assert_eq!(
            exact_position_at(&p, presses(&out)[0].down_t),
            (600.0, 300.0)
        );
    }

    #[test]
    fn empty_recordings_make_no_steps() {
        assert!(to_math(&rec(vec![]), false, Style::Curves).steps.is_empty());
    }

    #[test]
    fn scrolling_survives_conversion() {
        let wheel = InputEvent::Wheel { dx: 0, dy: -1 };
        for held in [false, true] {
            let mut e = vec![(10_000, InputEvent::MoveRel { dx: 5, dy: 0 })];
            if held {
                e.push((15_000, key("ControlLeft", true)));
            }
            e.push((500_000, wheel));
            if held {
                e.push((700_000, key("ControlLeft", false)));
            }
            e.push((1_000_000, InputEvent::MoveRel { dx: 5, dy: 0 }));
            for style in [Style::Lines, Style::Curves] {
                let out = compile(&to_math(&rec(e.clone()), false, style).steps, None).unwrap();
                let at: Vec<u64> = out
                    .events
                    .iter()
                    .filter(|x| x.event == wheel)
                    .map(|x| x.t)
                    .collect();
                assert_eq!(at, [500_000], "{style:?}, held {held}");
            }
        }
    }

    #[test]
    fn clicks_inside_a_hold_stay_where_they_were() {
        let mut e = vec![(0, key("KeyW", true))];
        e.extend((1..=100u64).map(|i| (i * 8000, InputEvent::MoveRel { dx: 4, dy: 0 })));
        e.extend([(801_000, click(true)), (802_000, click(false))]);
        e.extend((101..=200u64).map(|i| (i * 8000, InputEvent::MoveRel { dx: 0, dy: 4 })));
        e.push((1_700_000, key("KeyW", false)));
        let r = rec(e);
        let click_at = |r: &Recording| {
            let all = presses(r);
            let p = all
                .iter()
                .find(|p| matches!(p.input, Input::Button(_)))
                .unwrap();
            exact_position_at(&path(r, false), p.down_t)
        };
        for style in [Style::Lines, Style::Curves] {
            let out = compile(&to_math(&r, false, style).steps, None).unwrap();
            assert_eq!(click_at(&out), (400.0, 0.0), "{style:?}");
        }
    }

    #[test]
    fn inputs_in_one_microsecond_keep_their_order() {
        let wheel = InputEvent::Wheel { dx: 0, dy: 1 };
        let cases = [
            vec![
                (100_000, key("ControlLeft", true)),
                (100_000, wheel),
                (200_000, key("ControlLeft", false)),
            ],
            vec![
                (100_000, key("ControlLeft", true)),
                (200_000, wheel),
                (200_000, key("ControlLeft", false)),
            ],
            vec![
                (100_000, key("ShiftLeft", true)),
                (200_000, key("KeyA", true)),
                (200_000, key("ShiftLeft", false)),
                (300_000, key("KeyA", false)),
            ],
            vec![(100_000, key("ControlLeft", true)), (200_000, wheel)],
        ];
        for case in cases {
            let r = rec(case);
            let out = compile(&to_math(&r, false, Style::Lines).steps, None).unwrap();
            let inputs = |r: &Recording| -> Vec<InputEvent> {
                r.events
                    .iter()
                    .map(|e| e.event)
                    .filter(|e| !e.is_end_marker())
                    .collect()
            };
            let (was, now) = (inputs(&r), inputs(&out));
            assert_eq!(now[..was.len()], was[..], "{now:?}");
        }
    }

    #[test]
    fn a_click_then_ctrl_doesnt_become_a_ctrl_click() {
        let r = rec(vec![
            (100_000, click(true)),
            (110_000, key("ControlLeft", true)),
            (200_000, click(false)),
            (210_000, key("ControlLeft", false)),
        ]);
        let out = compile(&to_math(&r, false, Style::Lines).steps, None).unwrap();
        let inputs: Vec<InputEvent> = out
            .events
            .iter()
            .map(|e| e.event)
            .filter(|e| !e.is_end_marker())
            .collect();
        assert_eq!(inputs[..2], [click(true), key("ControlLeft", true)]);
    }

    #[test]
    fn presses_nearly_together_stay_apart_when_the_pointer_moves_between() {
        let right = |down| InputEvent::Button {
            button: MouseButton::Right,
            down,
        };
        let r = rec(vec![
            (100_000, click(true)),
            (110_000, InputEvent::MoveRel { dx: 50, dy: 0 }),
            (120_000, right(true)),
            (200_000, click(false)),
            (200_000, right(false)),
        ]);
        let out = compile(&to_math(&r, false, Style::Lines).steps, None).unwrap();
        let right_down = out
            .events
            .iter()
            .position(|e| e.event == right(true))
            .unwrap();
        let moved: i32 = out.events[..right_down]
            .iter()
            .map(|e| match e.event {
                InputEvent::MoveRel { dx, .. } => dx,
                _ => 0,
            })
            .sum();
        assert_eq!(moved, 50);
    }

    #[test]
    fn back_to_back_presses_dont_drift() {
        for hold in [0u64, 1000, 5000] {
            let mut e = Vec::new();
            for i in 0..1000 {
                e.extend([
                    (i * hold, key("KeyA", true)),
                    (i * hold + hold, key("KeyA", false)),
                ]);
            }
            let r = rec(e);
            let out = compile(&to_math(&r, false, Style::Lines).steps, None).unwrap();
            assert_eq!(out.events, r.events, "{hold} us holds");
        }
    }

    #[test]
    fn modifiers_come_up_after_what_they_modify() {
        let cases = [
            vec![(0, key("ControlLeft", true)), (500_000, key("KeyT", true))],
            vec![(0, key("ControlLeft", true)), (500_000, click(true))],
            vec![
                (0, key("ControlLeft", true)),
                (200_000, click(true)),
                (300_000, click(false)),
                (300_000, key("ControlLeft", false)),
            ],
            vec![
                (0, key("ControlLeft", true)),
                (200_000, click(true)),
                (250_000, InputEvent::MoveRel { dx: 50, dy: 0 }),
                (300_000, click(false)),
                (300_000, key("ControlLeft", false)),
            ],
        ];
        for case in cases {
            let r = rec(case);
            let out = compile(&to_math(&r, false, Style::Lines).steps, None).unwrap();
            let inputs: Vec<InputEvent> = out
                .events
                .iter()
                .map(|e| e.event)
                .filter(|e| !e.is_motion() && !e.is_end_marker())
                .collect();
            assert_eq!(inputs.len(), 4);
            assert!(
                matches!(inputs[3], InputEvent::Key { key, down: false } if key == k("ControlLeft")),
                "{inputs:?}"
            );
        }
    }

    #[test]
    fn curves_survive_a_jump_that_shares_a_click_s_moment() {
        let mut e = vec![
            (1_000, click(true)),
            (2_000, click(false)),
            (2_000, InputEvent::MoveRel { dx: 900, dy: 700 }),
        ];
        let (mut at, turns) = ((300i32, 0i32), 2.0);
        for i in 1..=500u64 {
            let a = i as f64 / 500.0 * std::f64::consts::TAU * turns;
            let next = (
                (300.0 * a.cos()).round() as i32,
                (300.0 * a.sin()).round() as i32,
            );
            e.push((
                2_000 + i * 8000,
                InputEvent::MoveRel {
                    dx: next.0 - at.0,
                    dy: next.1 - at.1,
                },
            ));
            at = next;
        }
        let m = to_math(&rec(e), false, Style::Curves);
        assert!(m.max_deviation < 10.0, "{}", m.max_deviation);
    }
}
