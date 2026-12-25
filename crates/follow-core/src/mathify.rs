//! Converts a recording to math steps: each press and release becomes an anchor,
//! and the movement between anchors becomes a straight line or smooth curves.

use crate::amend::{exact_position_at, path, presses, Input, PathPoint, Press};
use crate::event::MouseButton;
use crate::keys::Key;
use crate::math::Step;
use crate::recording::Recording;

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

/// Durations are whole milliseconds, worked out from the running total so that
/// rounding can't add up over a long script.
fn duration(from: u64, to: u64) -> String {
    let ms = ((to + 500) / 1000)
        .saturating_sub((from + 500) / 1000)
        .max(1);
    format!("{ms}ms")
}

/// The recorded points in a stretch of time, with exact ends.
fn section(points: &[PathPoint], from: u64, to: u64) -> Vec<(f64, f64, u64)> {
    let mut out = Vec::new();
    let start = exact_position_at(points, from);
    out.push((start.0, start.1, from));
    for p in points.iter().filter(|p| p.t > from && p.t < to) {
        out.push((p.x, p.y, p.t));
    }
    let end = exact_position_at(points, to);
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
            let at = at.clamp(1, s.len() - 2);
            self.curves(&s[..=at], depth + 1, out);
            self.curves(&s[at..], depth + 1, out);
            return;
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

    /// Movement over a stretch of time, or a wait if there's none.
    fn motion(&mut self, points: &[PathPoint], from: u64, to: u64) -> Vec<Step> {
        if to <= from {
            return Vec::new();
        }
        let s = section(points, from, to);
        let moved = s.iter().any(|q| q.0 != s[0].0 || q.1 != s[0].1);
        if !moved {
            return vec![Step::Wait {
                duration: duration(from, to),
            }];
        }
        let mut out = Vec::new();
        match self.style {
            Style::Lines => {
                let (a, b) = (s[0], s[s.len() - 1]);
                for q in &s {
                    self.deviation =
                        self.deviation
                            .max(distance_to_chord((q.0, q.1), (a.0, a.1), (b.0, b.1)));
                }
                out.push(self.line(a, b));
            }
            Style::Curves => self.curves(&s, 0, &mut out),
        }
        out
    }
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

/// One run of overlapping presses.
fn group(all: &[Press]) -> Vec<Vec<&Press>> {
    let mut sorted: Vec<&Press> = all.iter().collect();
    sorted.sort_by_key(|p| p.down_t);
    let mut out: Vec<Vec<&Press>> = Vec::new();
    let mut end = 0;
    for p in sorted {
        match out.last_mut() {
            Some(current) if p.down_t < end => {
                current.push(p);
                end = end.max(p.up_t);
            }
            _ => {
                out.push(vec![p]);
                end = p.up_t;
            }
        }
    }
    out
}

/// Converts a recording. In absolute mode it begins by moving to the start.
pub fn to_math(recording: &Recording, absolute: bool, style: Style) -> MathResult {
    let points = path(recording, absolute);
    let all = presses(recording);
    let mut c = Converter {
        style,
        deviation: 0.0,
    };
    let mut steps = Vec::new();
    if absolute {
        if let Some(first) = points.first() {
            steps.push(Step::MoveTo {
                x: first.x as i32,
                y: first.y as i32,
            });
        }
    }
    let mut t = 0u64;
    for presses in group(&all) {
        let start = presses[0].down_t;
        let end = presses.iter().map(|p| p.up_t).max().unwrap_or(start);
        steps.extend(c.motion(&points, t, start));

        let uniform = presses
            .iter()
            .all(|p| p.down_t.abs_diff(start) <= CHORD_US && p.up_t.abs_diff(end) <= CHORD_US);
        let moves = c.motion(&points, start, end);
        let still = moves.iter().all(|m| matches!(m, Step::Wait { .. }));
        if uniform {
            let (keys, buttons) = split_inputs(&presses);
            let hold = Step::Hold {
                keys,
                buttons,
                duration: duration(start, end.max(start + 1000)),
            };
            if still {
                steps.push(hold);
            } else {
                steps.push(Step::Together {
                    steps: vec![
                        hold,
                        Step::Repeat {
                            count: 1,
                            steps: moves,
                        },
                    ],
                });
            }
        } else {
            let mut parts: Vec<Step> = presses
                .iter()
                .map(|p| {
                    let (keys, buttons) = split_inputs(&[*p]);
                    let hold = Step::Hold {
                        keys,
                        buttons,
                        duration: duration(p.down_t, p.up_t.max(p.down_t + 1000)),
                    };
                    if p.down_t == start {
                        hold
                    } else {
                        Step::Repeat {
                            count: 1,
                            steps: vec![
                                Step::Wait {
                                    duration: duration(start, p.down_t),
                                },
                                hold,
                            ],
                        }
                    }
                })
                .collect();
            if !still {
                parts.push(Step::Repeat {
                    count: 1,
                    steps: moves,
                });
            }
            steps.push(Step::Together { steps: parts });
        }
        t = end.max(t);
    }
    steps.extend(c.motion(&points, t, recording.duration_us()));
    MathResult {
        steps,
        max_deviation: c.deviation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
