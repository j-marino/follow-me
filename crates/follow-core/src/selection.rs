//! What's selected of a script: stretches of time, shared by the canvas and the
//! bar.

use crate::amend::PathPoint;
use crate::event::InputEvent;
use crate::recording::Recording;
use crate::timeops::TimeMap;
use std::ops::Range;

/// A rest longer than this ends a stroke.
pub const STROKE_REST_US: u64 = 200_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    ranges: Vec<Range<u64>>,
}

impl Selection {
    pub fn new(ranges: impl IntoIterator<Item = Range<u64>>, duration: u64) -> Selection {
        let mut all: Vec<Range<u64>> = ranges
            .into_iter()
            .map(|r| r.start..r.end.min(duration))
            .filter(|r| r.start < r.end)
            .collect();
        all.sort_by_key(|r| r.start);
        let mut ranges: Vec<Range<u64>> = Vec::with_capacity(all.len());
        for r in all {
            match ranges.last_mut() {
                Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                _ => ranges.push(r),
            }
        }
        Selection { ranges }
    }

    pub fn all(duration: u64) -> Selection {
        Selection::new(std::iter::once(0..duration), duration)
    }

    pub fn ranges(&self) -> &[Range<u64>] {
        &self.ranges
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn passes(&self) -> usize {
        self.ranges.len()
    }

    pub fn contains(&self, t: u64, duration: u64) -> bool {
        let i = self.ranges.partition_point(|r| r.end <= t);
        match self.ranges.get(i) {
            Some(r) => r.start <= t,
            None => t == duration && self.ranges.last().is_some_and(|r| r.end == duration),
        }
    }

    pub fn union(&self, other: &Selection, duration: u64) -> Selection {
        Selection::new(self.ranges.iter().chain(&other.ranges).cloned(), duration)
    }

    pub fn minus(&self, other: &Selection, duration: u64) -> Selection {
        let mut out = Vec::new();
        for r in &self.ranges {
            let mut from = r.start;
            for o in other
                .ranges
                .iter()
                .filter(|o| o.end > r.start && o.start < r.end)
            {
                if o.start > from {
                    out.push(from..o.start);
                }
                from = from.max(o.end);
            }
            if from < r.end {
                out.push(from..r.end);
            }
        }
        Selection::new(out, duration)
    }

    pub fn map(&self, map: &TimeMap, duration: u64) -> Selection {
        Selection::new(
            self.ranges
                .iter()
                .map(|r| map.map_start(r.start)..map.map_end(r.end)),
            duration,
        )
    }

    pub fn within(&self, duration: u64) -> Selection {
        Selection::new(self.ranges.iter().cloned(), duration)
    }
}

/// The time of the path points `inside` a box, each owning the time until the
/// next point. Points only `near` it don't split a pass.
pub fn boxed(
    points: &[PathPoint],
    inside: impl Fn(&PathPoint) -> bool,
    near: impl Fn(&PathPoint) -> bool,
    duration: u64,
) -> Selection {
    let mut ranges = Vec::new();
    let mut pass: Option<(usize, usize)> = None;
    let mut close = |pass: &mut Option<(usize, usize)>| {
        if let Some((first, last)) = pass.take() {
            let end = points.get(last + 1).map_or(duration, |p| p.t);
            ranges.push(points[first].t..end);
        }
    };
    for (i, p) in points.iter().enumerate() {
        if inside(p) {
            pass = Some(match pass {
                Some((first, _)) => (first, i),
                None => (i, i),
            });
        } else if pass.is_none() || !near(p) {
            close(&mut pass);
        }
    }
    close(&mut pass);
    Selection::new(ranges, duration)
}

/// Each stroke's time: movement between presses, releases and rests.
pub fn strokes(recording: &Recording, points: &[PathPoint]) -> Vec<Range<u64>> {
    let duration = recording.duration_us();
    let breaks: Vec<u64> = recording
        .events
        .iter()
        .filter(|e| matches!(e.event, InputEvent::Key { .. } | InputEvent::Button { .. }))
        .map(|e| e.t)
        .collect();
    let mut out = Vec::new();
    let mut first: Option<usize> = None;
    for i in 0..points.len() {
        let start = *first.get_or_insert(i);
        let next = points.get(i + 1);
        let ends = match next {
            None => true,
            Some(n) => {
                let t = points[i].t;
                let between =
                    breaks.partition_point(|b| *b <= t) < breaks.partition_point(|b| *b < n.t);
                between || n.t - t > STROKE_REST_US
            }
        };
        if ends {
            let end = next.map_or(duration, |n| n.t);
            if points[start].t < end {
                out.push(points[start].t..end);
            }
            first = None;
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;
    use crate::amend::path;
    use crate::event::{MouseButton, TimedEvent};
    use crate::recording::Header;
    use crate::timeops::{cut, insert_time, At, Gap, Join};

    fn made(events: Vec<(u64, InputEvent)>) -> Recording {
        Recording {
            header: Header::new(false),
            events: events
                .into_iter()
                .map(|(t, event)| TimedEvent { t, event })
                .collect(),
        }
    }

    fn button(down: bool) -> InputEvent {
        InputEvent::Button {
            button: MouseButton::Left,
            down,
        }
    }

    /// Right 10 a step every 10 ms, out to x=200 and back, three times.
    fn zigzag() -> Recording {
        let mut e = Vec::new();
        let mut t = 0;
        for leg in 0..6 {
            for _ in 0..20 {
                t += 10_000;
                let dx = if leg % 2 == 0 { 10 } else { -10 };
                e.push((t, InputEvent::MoveRel { dx, dy: 0 }));
            }
        }
        made(e)
    }

    #[test]
    fn ranges_are_sorted_merged_and_kept_within_the_duration() {
        let s = Selection::new([50..80, 0..10, 5..20, 70..500, 600..700, 30..30], 100);
        assert_eq!(s.ranges(), &[0..20, 50..100]);
        let less = s.minus(&Selection::new([10..60], 100), 100);
        assert_eq!(less.ranges(), &[0..10, 60..100]);
        assert_eq!(less.union(&s, 100), s);
    }

    #[test]
    fn three_passes_give_three_ranges() {
        let r = zigzag();
        let points = path(&r, false);
        let duration = r.duration_us();
        // A box around x 90..110: each of the 6 legs crosses it, and each turn
        // is far outside, so the legs out and back are separate passes.
        let s = boxed(
            &points,
            |p| (90.0..=110.0).contains(&p.x),
            |p| (84.0..=116.0).contains(&p.x),
            duration,
        );
        assert_eq!(s.passes(), 6);
        // Around the far turns, out and back join up into one pass each.
        let s = boxed(&points, |p| p.x >= 150.0, |p| p.x >= 144.0, duration);
        assert_eq!(s.passes(), 3);
    }

    #[test]
    fn ranges_are_half_open_unless_they_end_at_the_duration() {
        let s = Selection::new([0..20, 50..100], 100);
        assert!(s.contains(19, 100));
        assert!(!s.contains(20, 100));
        assert!(s.contains(100, 100));
        assert!(!Selection::new([0..20], 100).contains(100, 100));
    }

    #[test]
    fn a_jump_across_a_box_with_no_point_inside_isnt_taken() {
        let r = made(vec![
            (10_000, InputEvent::MoveRel { dx: 50, dy: 0 }),
            (20_000, InputEvent::MoveRel { dx: 100, dy: 0 }),
        ]);
        let points = path(&r, false);
        let inside = |p: &PathPoint| (90.0..=110.0).contains(&p.x);
        assert!(boxed(&points, inside, inside, r.duration_us()).is_empty());
    }

    #[test]
    fn a_rest_of_over_stroke_rest_us_ends_a_stroke() {
        let step = InputEvent::MoveRel { dx: 5, dy: 0 };
        let r = made(vec![
            (10_000, step),
            (10_000 + STROKE_REST_US, step),
            (20_000 + 2 * STROKE_REST_US, step),
            (30_000 + 2 * STROKE_REST_US, step),
        ]);
        let s = strokes(&r, &path(&r, false));
        assert_eq!(s, [0..420_000, 420_000..430_000]);
    }

    #[test]
    fn stepping_just_outside_doesnt_split_a_pass() {
        let e = (1..=30)
            .map(|i| {
                let dy = if i == 15 {
                    4
                } else if i == 16 {
                    -4
                } else {
                    0
                };
                (i * 10_000, InputEvent::MoveRel { dx: 1, dy })
            })
            .collect();
        let r = made(e);
        let points = path(&r, false);
        let s = boxed(&points, |p| p.y <= 2.0, |p| p.y <= 8.0, r.duration_us());
        assert_eq!(s.ranges(), &[0..r.duration_us()]);
        let s = boxed(&points, |p| p.y <= 2.0, |p| p.y <= 2.0, r.duration_us());
        assert_eq!(s.passes(), 2);
    }

    #[test]
    fn a_rest_brings_its_clicks_and_an_end_range_its_last_release() {
        let r = made(vec![
            (10_000, InputEvent::MoveRel { dx: 5, dy: 0 }),
            (20_000, InputEvent::MoveRel { dx: 5, dy: 0 }),
            (500_000, button(true)),
            (520_000, button(false)),
            (900_000, InputEvent::MoveRel { dx: 100, dy: 0 }),
            (950_000, button(true)),
            (990_000, button(false)),
        ]);
        let points = path(&r, false);
        let d = r.duration_us();
        let s = boxed(&points, |p| p.x == 10.0, |_| false, d);
        assert_eq!(s.ranges(), &[20_000..900_000]);
        assert!(s.contains(500_000, d) && s.contains(520_000, d));
        let s = boxed(&points, |p| p.x == 110.0, |_| false, d);
        assert!(s.contains(990_000, d), "the last release comes too");
    }

    #[test]
    fn strokes_end_at_presses_and_rests() {
        let r = made(vec![
            (10_000, InputEvent::MoveRel { dx: 5, dy: 0 }),
            (20_000, InputEvent::MoveRel { dx: 5, dy: 0 }),
            (25_000, button(true)),
            (30_000, InputEvent::MoveRel { dx: 0, dy: 5 }),
            (40_000, InputEvent::MoveRel { dx: 0, dy: 5 }),
            (500_000, InputEvent::MoveRel { dx: 9, dy: 9 }),
            (510_000, InputEvent::MoveRel { dx: 9, dy: 9 }),
            (520_000, button(false)),
        ]);
        let points = path(&r, false);
        let s = strokes(&r, &points);
        assert_eq!(s, vec![0..30_000, 30_000..500_000, 500_000..520_000]);
    }

    #[test]
    fn a_selection_follows_an_edit() {
        let r = zigzag();
        let d = r.duration_us();
        let s = Selection::new([100_000..200_000, 1_000_000..1_100_000], d);
        let wider = insert_time(&r, At::Before(500_000), 50_000).unwrap();
        let moved = s.map(&wider.map, wider.recording.duration_us());
        assert_eq!(moved.ranges(), &[100_000..200_000, 1_050_000..1_150_000]);
        let cut_out = cut(&r, &(100_000..200_000), Gap::Close, Join::Meet).unwrap();
        let after = s.map(&cut_out.map, cut_out.recording.duration_us());
        assert_eq!(after.ranges(), &[900_000..1_000_000]);
    }
}
