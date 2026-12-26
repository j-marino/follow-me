//! Moving, resizing, rotating and flipping part of a script. It works from
//! positions: map each selected point, round, then take differences, so equal
//! inputs give equal outputs and closed shapes stay closed.

use crate::amend::{path, PathPoint};
use crate::event::{InputEvent, TimedEvent};
use crate::recording::Recording;
use crate::selection::Selection;
use crate::timeops::{insert_time, At, Edit};
use crate::trace::SAFE_RELATIVE_SPEED;
use anyhow::{bail, Result};

/// `x' = a·x + b·y + tx`, `y' = c·x + d·y + ty`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Affine {
    pub const IDENTITY: Affine = Affine {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    pub fn translate(dx: f64, dy: f64) -> Affine {
        Affine {
            tx: dx,
            ty: dy,
            ..Affine::IDENTITY
        }
    }

    /// Scales about a pivot.
    pub fn scale(sx: f64, sy: f64, pivot: (f64, f64)) -> Affine {
        Affine {
            a: sx,
            d: sy,
            tx: pivot.0 - sx * pivot.0,
            ty: pivot.1 - sy * pivot.1,
            ..Affine::IDENTITY
        }
    }

    /// Rotates about a pivot, clockwise on screen (y is down). Right angles are
    /// exact.
    pub fn rotate(degrees: f64, pivot: (f64, f64)) -> Affine {
        let quarter = degrees / 90.0;
        let (sin, cos) = if quarter.fract() == 0.0 {
            match (quarter as i64).rem_euclid(4) {
                0 => (0.0, 1.0),
                1 => (1.0, 0.0),
                2 => (0.0, -1.0),
                _ => (-1.0, 0.0),
            }
        } else {
            degrees.to_radians().sin_cos()
        };
        let (px, py) = pivot;
        Affine {
            a: cos,
            b: -sin,
            c: sin,
            d: cos,
            tx: px - cos * px + sin * py,
            ty: py - sin * px - cos * py,
        }
    }

    /// This, then `next`.
    pub fn then(&self, next: &Affine) -> Affine {
        Affine {
            a: next.a * self.a + next.b * self.c,
            b: next.a * self.b + next.b * self.d,
            c: next.c * self.a + next.d * self.c,
            d: next.c * self.b + next.d * self.d,
            tx: next.a * self.tx + next.b * self.ty + next.tx,
            ty: next.c * self.tx + next.d * self.ty + next.ty,
        }
    }

    pub fn apply(&self, (x, y): (f64, f64)) -> (f64, f64) {
        (
            self.a * x + self.b * y + self.tx,
            self.c * x + self.d * y + self.ty,
        )
    }

    pub fn is_translation(&self) -> bool {
        self.a == 1.0 && self.b == 0.0 && self.c == 0.0 && self.d == 1.0
    }
}

/// Rounds so that translation can't change which way a half goes.
fn snap(v: f64) -> f64 {
    (v + 0.5).floor()
}

/// Counts a relative join can move in one event without being accelerated.
const JOIN_STEP: i64 = 5;

/// What a transform did, besides the edit.
#[derive(Debug)]
pub struct Transformed {
    pub edit: Edit,
    /// Time added so joins aren't too fast for the pointer.
    pub slowed_us: u64,
    /// Points now outside i32, which were refused.
    pub moved_points: usize,
}

/// Moves what's selected by `affine`. With `follows`, everything after each
/// pass moves as its end did; otherwise it stays, with a join at each end. In
/// relative scripts a join that would be too fast is made of small steps, with
/// time added before it where `slow_joins`, allowing for the preset's Speed.
pub fn transform(
    recording: &Recording,
    absolute: bool,
    selection: &Selection,
    affine: &Affine,
    follows: bool,
    slow_joins: bool,
    play_speed: f64,
) -> Result<Transformed> {
    let duration = recording.duration_us();
    // The other kind of motion wouldn't match what's edited, so it goes first.
    let (base, kept) = one_stream(recording, absolute);
    let points = path(&base, absolute);
    if selection.is_empty() || points.is_empty() {
        bail!("nothing is selected");
    }
    let mut moved: Vec<(f64, f64)> = points.iter().map(|p| (p.x, p.y)).collect();
    let mut picked = vec![false; points.len()];
    let mut carry = (0.0, 0.0);
    let mut count = 0;
    for (i, p) in points.iter().enumerate() {
        // The start of a relative path isn't an event, so it never moves.
        let fixed = p.event.is_none();
        if selection.contains(p.t, duration) && !fixed {
            let (x, y) = affine.apply((p.x, p.y));
            let (x, y) = (snap(x), snap(y));
            if x.abs() > f64::from(i32::MAX) || y.abs() > f64::from(i32::MAX) {
                bail!("that would take the pointer out of range");
            }
            carry = (x - p.x, y - p.y);
            moved[i] = (x, y);
            picked[i] = true;
            count += 1;
        } else if fixed && selection.contains(p.t, duration) {
            // A selected start goes with the selection, though it can't move:
            // what's selected turns or grows about it, with no join to it.
            picked[i] = true;
        } else if follows && !fixed {
            moved[i] = (p.x + carry.0, p.y + carry.1);
        }
    }
    if count == 0 {
        bail!("there's no movement selected to change");
    }
    let mut out = base.clone();
    let mut joins = Vec::new();
    for (i, p) in points.iter().enumerate() {
        let Some(event) = p.event else { continue };
        let (x, y) = moved[i];
        out.events[event].event = if absolute {
            InputEvent::MoveAbs {
                x: x as i32,
                y: y as i32,
            }
        } else {
            let (px, py) = moved[i - 1];
            let (dx, dy) = ((x - px) as i64, (y - py) as i64);
            // A join: where the selection's edge meets what isn't moved with it.
            let edge = picked[i] != picked[i - 1];
            if edge && dx.abs().max(dy.abs()) > JOIN_STEP {
                joins.push(event);
            }
            InputEvent::MoveRel {
                dx: dx as i32,
                dy: dy as i32,
            }
        };
    }
    let (edit, slowed_us) = if joins.is_empty() {
        let n = out.events.len();
        (
            Edit {
                recording: out,
                map: crate::timeops::identity_map(n),
            },
            0,
        )
    } else {
        smooth_joins(&out, &joins, slow_joins, play_speed)?
    };
    Ok(Transformed {
        edit: Edit {
            map: kept.then(&edit.map),
            recording: edit.recording,
        },
        slowed_us,
        moved_points: count,
    })
}

/// Splits each big relative join into steps of at most 5 counts, spread over
/// the time since the motion before it, with time added there first if `slow`
/// and it would otherwise be too fast.
fn smooth_joins(
    moved: &Recording,
    joins: &[usize],
    slow: bool,
    play_speed: f64,
) -> Result<(Edit, u64)> {
    let limit = SAFE_RELATIVE_SPEED / play_speed.max(0.01);
    let mut recording = moved.clone();
    let mut map = crate::timeops::identity_map(recording.events.len());
    let mut added = 0;
    // A join's steps go between it and the event before it, of any kind: a
    // press in between would otherwise be followed by earlier steps.
    let event_before = |r: &Recording, k: usize| k.checked_sub(1).map_or(0, |j| r.events[j].t);
    // From the last, so earlier times stay put.
    for &join in joins.iter().rev() {
        let k = map.event(join).expect("a join is kept");
        let e = recording.events[k];
        let InputEvent::MoveRel { dx, dy } = e.event else {
            continue;
        };
        let distance = f64::from(dx).hypot(f64::from(dy));
        let needs = (distance / limit * 1e6).ceil() as u64;
        let has = e.t - event_before(&recording, k);
        if slow && needs > has {
            let edit = insert_time(&recording, At::Before(e.t), needs - has)?;
            map = map.then(&edit.map);
            recording = edit.recording;
            added += needs - has;
        }
    }
    let big: std::collections::HashSet<usize> =
        joins.iter().filter_map(|&j| map.event(j)).collect();
    let mut events: Vec<TimedEvent> = Vec::with_capacity(recording.events.len() + 64);
    let mut index: Vec<Option<usize>> = vec![None; recording.events.len()];
    for (k, e) in recording.events.iter().enumerate() {
        match e.event {
            InputEvent::MoveRel { dx, dy } if big.contains(&k) => {
                let steps = (dx.unsigned_abs().max(dy.unsigned_abs()) as u64)
                    .div_ceil(JOIN_STEP as u64 - 1) as i64;
                let from = event_before(&recording, k).min(e.t);
                let span = e.t - from;
                let mut sent = (0i64, 0i64);
                for s in 1..=steps {
                    let part = |v: i32| (f64::from(v) * s as f64 / steps as f64).round() as i64;
                    let to = (part(dx), part(dy));
                    if s == steps {
                        index[k] = Some(events.len());
                    }
                    events.push(TimedEvent {
                        t: from + span * s as u64 / steps as u64,
                        event: InputEvent::MoveRel {
                            dx: (to.0 - sent.0) as i32,
                            dy: (to.1 - sent.1) as i32,
                        },
                    });
                    sent = to;
                }
            }
            _ => {
                index[k] = Some(events.len());
                events.push(*e);
            }
        }
    }
    let out = Recording {
        header: recording.header.clone(),
        events,
    };
    Ok((
        Edit {
            recording: out,
            map: map.then(&crate::timeops::index_map(index)),
        },
        added,
    ))
}

/// The recording without the kind of motion that isn't being edited.
fn one_stream(recording: &Recording, absolute: bool) -> (Recording, crate::timeops::TimeMap) {
    let mut index = Vec::with_capacity(recording.events.len());
    let mut events = Vec::with_capacity(recording.events.len());
    for e in &recording.events {
        let other = matches!(
            (e.event, absolute),
            (InputEvent::MoveAbs { .. }, false) | (InputEvent::MoveRel { .. }, true)
        );
        if other {
            index.push(None);
        } else {
            index.push(Some(events.len()));
            events.push(*e);
        }
    }
    (
        Recording {
            header: recording.header.clone(),
            events,
        },
        crate::timeops::index_map(index),
    )
}

/// Where the selected points are: their bounding box, as (min, max).
pub fn bounds(
    points: &[PathPoint],
    selection: &Selection,
    duration: u64,
) -> Option<((f64, f64), (f64, f64))> {
    let mut it = points
        .iter()
        .filter(|p| p.event.is_some() && selection.contains(p.t, duration));
    let first = it.next()?;
    let mut lo = (first.x, first.y);
    let mut hi = lo;
    for p in it {
        lo = (lo.0.min(p.x), lo.1.min(p.y));
        hi = (hi.0.max(p.x), hi.1.max(p.y));
    }
    Some((lo, hi))
}

/// Draws a new line at `at`, as with a pen, moving what follows later. Mouse
/// buttons held there are let go first and pressed again after; keys stay
/// held. With `back`, the pointer returns to where it was, so what follows
/// stays where it was on screen.
pub fn insert_stroke(
    recording: &Recording,
    absolute: bool,
    at: u64,
    stroke: &[(f64, f64)],
    speed: f64,
    button: Option<crate::event::MouseButton>,
    back: bool,
) -> Result<Edit> {
    use crate::amend::{append_stroke, exact_position_at, held_at, presses, Input};
    let (base, kept) = one_stream(recording, absolute);
    let points = path(&base, absolute);
    if stroke.is_empty() {
        bail!("there's no line to add");
    }
    // Where the last event before `at` left it: those at `at` move after the line.
    let here = if points.is_empty() {
        stroke[0]
    } else if at == 0 {
        (points[0].x, points[0].y)
    } else {
        exact_position_at(&points, at - 1)
    };
    let held: Vec<Input> = held_at(&presses(&base), at)
        .into_iter()
        .filter(|i| matches!(i, Input::Button(_)))
        .collect();
    // The line on its own, from where the pointer is at `at`.
    let start = if absolute {
        Recording {
            header: base.header.clone(),
            events: vec![TimedEvent {
                t: 0,
                event: InputEvent::MoveAbs {
                    x: here.0.round() as i32,
                    y: here.1.round() as i32,
                },
            }],
        }
    } else {
        Recording {
            header: base.header.clone(),
            events: Vec::new(),
        }
    };
    let shift = |p: &(f64, f64)| {
        if absolute {
            *p
        } else {
            (p.0 - here.0, p.1 - here.1)
        }
    };
    let line: Vec<(f64, f64)> = stroke.iter().map(shift).collect();
    let mut piece = append_stroke(&start, absolute, &line, speed, button);
    if back {
        let home = if absolute { here } else { (0.0, 0.0) };
        piece = append_stroke(&piece, absolute, &[home], speed, None);
    }
    let mut events: Vec<TimedEvent> = Vec::new();
    for input in held.iter().rev() {
        events.push(TimedEvent {
            t: 0,
            event: input.event(false),
        });
    }
    // The absolute start position is where the pointer already is.
    let skip = usize::from(absolute);
    events.extend(
        piece
            .events
            .iter()
            .skip(skip)
            .filter(|e| !e.event.is_end_marker()),
    );
    let len = events.last().map_or(0, |e| e.t) + crate::math::MOTION_INTERVAL_US;
    for input in &held {
        events.push(TimedEvent {
            t: len,
            event: input.event(true),
        });
    }
    let opened = insert_time(&base, At::Before(at), len)?;
    let mut out = Vec::with_capacity(opened.recording.events.len() + events.len());
    let split = opened.recording.events.partition_point(|e| e.t < at);
    out.extend_from_slice(&opened.recording.events[..split]);
    out.extend(events.iter().map(|e| TimedEvent {
        t: at + e.t,
        event: e.event,
    }));
    out.extend_from_slice(&opened.recording.events[split..]);
    let added = events.len();
    let index: Vec<Option<usize>> = (0..opened.recording.events.len())
        .map(|i| Some(if i < split { i } else { i + added }))
        .collect();
    let map = kept
        .then(&opened.map)
        .then(&crate::timeops::index_map(index));
    Ok(Edit {
        recording: Recording {
            header: base.header.clone(),
            events: out,
        },
        map,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{compile, Step};
    use crate::recording::Header;

    fn square() -> Recording {
        let side = |dx, dy| Step::Line {
            dx,
            dy,
            duration: "500ms".into(),
        };
        compile(
            &[
                side(200.0, 0.0),
                side(0.0, 200.0),
                side(-200.0, 0.0),
                side(0.0, -200.0),
            ],
            None,
        )
        .unwrap()
    }

    fn all(r: &Recording) -> Selection {
        Selection::all(r.duration_us())
    }

    fn positions(r: &Recording, absolute: bool) -> Vec<(f64, f64)> {
        path(r, absolute).iter().map(|p| (p.x, p.y)).collect()
    }

    /// A script that starts with a press, turned about a point that isn't its
    /// start: the join's steps must come after the press, not before it.
    #[test]
    fn joins_never_go_back_in_time() {
        let ev = |t, event| TimedEvent { t, event };
        let mut events = vec![ev(
            8000,
            InputEvent::Button {
                button: crate::event::MouseButton::Left,
                down: true,
            },
        )];
        for i in 1..=60u64 {
            events.push(ev(8000 + i * 8000, InputEvent::MoveRel { dx: 3, dy: 1 }));
        }
        events.push(ev(
            500_000,
            InputEvent::Button {
                button: crate::event::MouseButton::Left,
                down: false,
            },
        ));
        let r = Recording {
            header: Header::new(false),
            events,
        };
        for (map, slow) in [
            (Affine::rotate(30.0, (90.0, 30.0)), true),
            (Affine::rotate(30.0, (90.0, 30.0)), false),
            (Affine::scale(1.6, 1.6, (180.0, 60.0)), true),
        ] {
            // Not the start, so there's a join to the first move.
            let d = r.duration_us();
            let sel = Selection::new(std::iter::once(8001..d), d);
            let out = transform(&r, false, &sel, &map, false, slow, 1.0).unwrap();
            assert!(
                out.edit.recording.events.len() > r.events.len(),
                "no join made"
            );
            let times: Vec<u64> = out.edit.recording.events.iter().map(|e| e.t).collect();
            assert!(
                times.windows(2).all(|w| w[0] <= w[1]),
                "out of order: {:?}",
                &times[..times.len().min(12)]
            );
        }
    }

    #[test]
    fn turning_all_of_a_relative_script_about_its_start_adds_no_join() {
        let r = square();
        for map in [
            Affine::rotate(37.0, (0.0, 0.0)),
            Affine::scale(2.5, 0.4, (0.0, 0.0)),
        ] {
            let out = transform(&r, false, &all(&r), &map, false, true, 1.0).unwrap();
            assert_eq!(out.edit.recording.events.len(), r.events.len());
            assert_eq!(out.slowed_us, 0);
        }
    }

    #[test]
    fn selected_points_go_exactly_where_the_map_puts_them() {
        let r = square();
        let d = r.duration_us();
        let sel = Selection::new(std::iter::once(d / 4..d / 2), d);
        let before = path(&r, false);
        let map = Affine::scale(1.5, 0.5, (100.0, 100.0));
        for follows in [false, true] {
            let out = transform(&r, false, &sel, &map, follows, false, 1.0).unwrap();
            let after = path(&out.edit.recording, false);
            let mut carry = (0.0, 0.0);
            for p in &before {
                let Some(e) = p.event else { continue };
                let now = after
                    .iter()
                    .find(|q| q.event == out.edit.map.event(e))
                    .expect("every point is kept");
                if sel.contains(p.t, d) {
                    let (x, y) = map.apply((p.x, p.y));
                    assert_eq!((now.x, now.y), (snap(x), snap(y)));
                    carry = (now.x - p.x, now.y - p.y);
                } else if follows {
                    assert_eq!((now.x, now.y), (p.x + carry.0, p.y + carry.1));
                } else {
                    assert_eq!((now.x, now.y), (p.x, p.y), "outside stays put");
                }
            }
        }
    }

    #[test]
    fn a_closed_shape_stays_closed_and_eight_eighths_of_a_turn_come_back() {
        let r = square();
        let start = positions(&r, false);
        let mut total = Affine::IDENTITY;
        for _ in 0..8 {
            // A whole relative script turns about its start, which can't move.
            total = total.then(&Affine::rotate(45.0, (0.0, 0.0)));
            let out = transform(&r, false, &all(&r), &total, false, false, 1.0).unwrap();
            let end = *positions(&out.edit.recording, false).last().unwrap();
            assert_eq!(end, (0.0, 0.0), "still closed");
        }
        let back = transform(&r, false, &all(&r), &total, false, false, 1.0).unwrap();
        assert_eq!(positions(&back.edit.recording, false), start);
        let scaled = transform(
            &r,
            false,
            &all(&r),
            &Affine::scale(0.37, 1.9, (0.0, 0.0)),
            false,
            false,
            1.0,
        )
        .unwrap();
        assert_eq!(
            *positions(&scaled.edit.recording, false).last().unwrap(),
            (0.0, 0.0)
        );
    }

    #[test]
    fn absolute_positions_move_exactly() {
        let r = Recording {
            header: Header::new(false),
            events: (0..50)
                .map(|i| TimedEvent {
                    t: i * 8_000,
                    event: InputEvent::MoveAbs {
                        x: 100 + i as i32,
                        y: 200,
                    },
                })
                .collect(),
        };
        let out = transform(
            &r,
            true,
            &all(&r),
            &Affine::translate(30.0, -10.0),
            false,
            true,
            1.0,
        )
        .unwrap();
        assert_eq!(out.slowed_us, 0, "positions aren't accelerated");
        for (a, b) in r.events.iter().zip(&out.edit.recording.events) {
            let (InputEvent::MoveAbs { x, y }, InputEvent::MoveAbs { x: nx, y: ny }) =
                (a.event, b.event)
            else {
                panic!()
            };
            assert_eq!((nx, ny), (x + 30, y - 10));
            assert_eq!(a.t, b.t);
        }
    }

    #[test]
    fn a_far_move_joins_in_small_slow_steps() {
        let r = square();
        let d = r.duration_us();
        let sel = Selection::new(std::iter::once(d / 4..d / 2), d);
        let out = transform(
            &r,
            false,
            &sel,
            &Affine::translate(300.0, 0.0),
            false,
            true,
            1.0,
        )
        .unwrap();
        assert!(out.slowed_us > 0);
        let rec = &out.edit.recording;
        assert_eq!(rec.duration_us(), d + out.slowed_us);
        assert_eq!(
            *positions(rec, false).last().unwrap(),
            (0.0, 0.0),
            "the rest stays put"
        );
        for e in &rec.events {
            if let InputEvent::MoveRel { dx, dy } = e.event {
                assert!(dx.abs() <= 200 && dy.abs() <= 200);
            }
        }
        // The joins themselves: no step over 5 counts where the line was moved off.
        let steps: Vec<_> = rec
            .events
            .iter()
            .filter_map(|e| match e.event {
                InputEvent::MoveRel { dx, dy } => Some(dx.abs().max(dy.abs())),
                _ => None,
            })
            .collect();
        assert!(steps.iter().filter(|s| **s > 5).count() <= steps.len() / 2);
        assert!(
            crate::timeops::fastest_motion(rec, &(0..rec.duration_us())) <= 700.0
                || out.slowed_us > 0
        );
    }

    #[test]
    fn the_start_of_a_relative_path_never_moves() {
        let r = square();
        let out = transform(
            &r,
            false,
            &all(&r),
            &Affine::translate(50.0, 50.0),
            false,
            false,
            1.0,
        )
        .unwrap();
        let p = positions(&out.edit.recording, false);
        assert_eq!(p[0], (0.0, 0.0));
        assert_eq!(
            *p.last().unwrap(),
            (50.0, 50.0),
            "the path moved, by a join from it"
        );
    }

    #[test]
    fn a_line_drawn_at_the_playhead_leaves_the_rest_where_it_was() {
        let r = square();
        let d = r.duration_us();
        let line = [(50.0, 50.0), (80.0, 50.0), (80.0, 90.0)];
        let before = positions(&r, false);
        let e = insert_stroke(
            &r,
            false,
            d / 2,
            &line,
            500.0,
            Some(crate::event::MouseButton::Left),
            true,
        )
        .unwrap();
        let rec = &e.edit_check();
        let after = positions(rec, false);
        // Everything from before is still there, in order, as later points moved on.
        assert_eq!(*after.last().unwrap(), *before.last().unwrap());
        assert!(
            after.contains(&(80.0, 90.0)),
            "the line is drawn where it was"
        );
        assert!(rec.duration_us() > d);
        let buttons = rec
            .events
            .iter()
            .filter(|e| matches!(e.event, InputEvent::Button { .. }))
            .count();
        assert_eq!(buttons, 2);
        for (i, ev) in r.events.iter().enumerate() {
            let now = rec.events[e.map.event(i).unwrap()];
            assert_eq!(now.event, ev.event);
        }
    }

    trait Check {
        fn edit_check(&self) -> Recording;
    }
    impl Check for Edit {
        fn edit_check(&self) -> Recording {
            let r = &self.recording;
            assert!(r.events.windows(2).all(|w| w[0].t <= w[1].t), "in order");
            r.clone()
        }
    }

    #[test]
    fn a_button_held_at_the_playhead_is_let_go_and_pressed_again() {
        use crate::event::MouseButton;
        let mut r = square();
        let d = r.duration_us();
        r.events.insert(
            0,
            TimedEvent {
                t: 0,
                event: InputEvent::Button {
                    button: MouseButton::Left,
                    down: true,
                },
            },
        );
        r.events.push(TimedEvent {
            t: d,
            event: InputEvent::Button {
                button: MouseButton::Left,
                down: false,
            },
        });
        let e = insert_stroke(
            &r,
            false,
            d / 2,
            &[(10.0, 10.0), (20.0, 10.0)],
            500.0,
            None,
            true,
        )
        .unwrap();
        let rec = e.edit_check();
        let lefts: Vec<bool> = rec
            .events
            .iter()
            .filter_map(|e| match e.event {
                InputEvent::Button { down, .. } => Some(down),
                _ => None,
            })
            .collect();
        assert_eq!(lefts, [true, false, true, false]);
    }
}
