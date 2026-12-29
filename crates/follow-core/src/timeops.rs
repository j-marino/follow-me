//! Edits to a script's time. Each returns the new recording and where everything
//! went, so arrowheads, the selection and the playhead can follow.

use crate::amend::uses_absolute;
use crate::event::{InputEvent, TimedEvent};
use crate::math::MOTION_INTERVAL_US;
use crate::preset::MouseMode;
use crate::recording::{is_down, released, same_input, track, Recording};
use crate::trace::SAFE_RELATIVE_SPEED;
use anyhow::{ensure, Context as _, Result};
use std::ops::Range;

/// Counts per event that pointer acceleration leaves alone.
const SAFE_STEP: i64 = 5;

/// How what's kept joins on to where it begins.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Join {
    /// Straight on, from wherever the pointer is.
    Meet,
    /// A homed script first travels from the corner, as one jump would be
    /// accelerated or clamped.
    Travel { counts_per_sec: f64 },
}

impl Join {
    /// `play_speed` is the preset's Speed, which the travel is played at too.
    pub fn for_trim(recording: &Recording, mode: MouseMode, play_speed: f64) -> Join {
        let homes = recording.header.homed
            && mode == MouseMode::Absolute
            && !uses_absolute(recording, mode);
        if homes && play_speed.is_finite() && play_speed > 0.0 {
            Join::Travel {
                counts_per_sec: SAFE_RELATIVE_SPEED / play_speed,
            }
        } else {
            Join::Meet
        }
    }

    pub fn lead_to(self, to: (i64, i64)) -> u64 {
        match self {
            Join::Meet => 0,
            Join::Travel { counts_per_sec } => safe_travel(to.0, to.1, counts_per_sec)
                .ok()
                .and_then(|travel| travel.last().map(|e| e.t))
                .unwrap_or(0),
        }
    }
}

/// One straight stretch of a [`TimeMap`]: old `from..=to` goes evenly to
/// `new_from..=new_to`. A stretch going to one time was cut out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Piece {
    from: u64,
    to: u64,
    new_from: u64,
    new_to: u64,
}

impl Piece {
    fn at(&self, t: u64) -> u64 {
        if self.to == self.from {
            return self.new_from;
        }
        let part = u128::from(t - self.from) * u128::from(self.new_to - self.new_from)
            / u128::from(self.to - self.from);
        self.new_from + part as u64
    }
}

/// What happens past the last piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tail {
    Clamp,
    Shift,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stage {
    /// In order, each starting where the last ended. Where two share a time,
    /// the first is what ends there and the second what starts there.
    pieces: Vec<Piece>,
    tail: Tail,
    lead: u64,
    events: Vec<Option<usize>>,
}

impl Stage {
    fn map_start(&self, t: u64) -> u64 {
        let i = self.pieces.partition_point(|p| p.from <= t);
        self.through(i.saturating_sub(1), t)
    }

    fn map_end(&self, t: u64) -> u64 {
        let i = self.pieces.partition_point(|p| p.to < t);
        self.through(i.min(self.pieces.len() - 1), t)
    }

    fn through(&self, i: usize, t: u64) -> u64 {
        let p = self.pieces[i];
        if t < p.from {
            p.new_from
        } else if t <= p.to {
            p.at(t)
        } else {
            match self.tail {
                Tail::Clamp => p.new_to,
                Tail::Shift => p.new_to.saturating_add(t - p.to),
            }
        }
    }

    fn identity(events: usize) -> Stage {
        Stage {
            pieces: vec![Piece {
                from: 0,
                to: 0,
                new_from: 0,
                new_to: 0,
            }],
            tail: Tail::Shift,
            lead: 0,
            events: (0..events).map(Some).collect(),
        }
    }
}

/// Where an edit moved each time and event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeMap {
    stages: Vec<Stage>,
}

impl TimeMap {
    /// Where time was added at `t`, this is after it.
    pub fn map_start(&self, t: u64) -> u64 {
        self.stages.iter().fold(t, |t, s| s.map_start(t))
    }

    /// Where time was added at `t`, this is before it.
    pub fn map_end(&self, t: u64) -> u64 {
        self.stages.iter().fold(t, |t, s| s.map_end(t))
    }

    /// Movement cut out maps to the last step of the travel across, if any.
    pub fn event(&self, old: usize) -> Option<usize> {
        self.stages
            .iter()
            .try_fold(old, |i, s| s.events.get(i).copied().flatten())
    }

    pub fn lead(&self) -> u64 {
        self.stages.first().map_or(0, |s| s.lead)
    }

    /// This map, then `next`. It takes both, so chaining many edits doesn't copy
    /// the stages before each one again.
    pub fn then(mut self, next: TimeMap) -> TimeMap {
        self.stages.extend(next.stages);
        self
    }

    #[cfg(test)]
    pub(crate) fn stages_len(&self) -> usize {
        self.stages.len()
    }

    fn one(stage: Stage) -> TimeMap {
        TimeMap {
            stages: vec![stage],
        }
    }
}

pub fn identity_map(events: usize) -> TimeMap {
    TimeMap::one(Stage::identity(events))
}

pub(crate) fn index_map(events: Vec<Option<usize>>) -> TimeMap {
    TimeMap::one(Stage {
        events,
        ..Stage::identity(0)
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub recording: Recording,
    pub map: TimeMap,
}

impl Edit {
    fn unchanged(recording: &Recording) -> Edit {
        Edit {
            recording: recording.clone(),
            map: identity_map(recording.events.len()),
        }
    }
}

/// Where time is added or taken away: before or after the events at that time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    Before(u64),
    After(u64),
}

impl At {
    fn first_moved(self) -> u64 {
        match self {
            At::Before(t) => t,
            At::After(t) => t.saturating_add(1),
        }
    }
}

/// Whether a cut closes up time or leaves a wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gap {
    Close,
    Leave,
}

/// Whether slowing down fills out movement that was continuous.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subdivide {
    None,
    Fill,
}

/// Keeps only a range.
pub fn trim(recording: &Recording, kept: &Range<u64>, join: Join) -> Result<Edit> {
    ensure!(
        kept.start < recording.duration_us(),
        "the start is at or past the end, so there'd be nothing left"
    );
    ensure!(kept.end > kept.start, "the end must be after the start");
    let travel = match join {
        Join::Travel { counts_per_sec } => {
            let (x, y) = skipped(recording, kept.start);
            safe_travel(x, y, counts_per_sec)?
        }
        Join::Meet => Vec::new(),
    };
    let lead = travel.last().map_or(0, |e| e.t);
    let (recording, events) = recording.cut_out(kept.clone(), &travel);
    let stage = Stage {
        pieces: vec![
            Piece {
                from: 0,
                to: kept.start,
                new_from: lead,
                new_to: lead,
            },
            Piece {
                from: kept.start,
                to: kept.end,
                new_from: lead,
                new_to: lead + (kept.end - kept.start),
            },
        ],
        tail: Tail::Clamp,
        lead,
        events,
    };
    Ok(Edit {
        recording,
        map: TimeMap::one(stage),
    })
}

pub fn insert_time(recording: &Recording, at: At, len: u64) -> Result<Edit> {
    let duration = recording.duration_us();
    let from = at.first_moved();
    ensure!(
        from <= duration.saturating_add(1),
        "that's past the end of the script"
    );
    if len == 0 {
        return Ok(Edit::unchanged(recording));
    }
    let length = duration
        .checked_add(len)
        .filter(|l| *l <= MAX_LENGTH_US)
        .context("the script would be too long")?;
    let timed = recording
        .events
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let t = if e.t >= from { e.t + len } else { e.t };
            (TimedEvent { t, event: e.event }, Some(i))
        })
        .collect();
    let (recording, events) = finish(recording, timed, length);
    let stage = Stage {
        pieces: vec![
            Piece {
                from: 0,
                to: from,
                new_from: 0,
                new_to: from,
            },
            Piece {
                from,
                to: from,
                new_from: from + len,
                new_to: from + len,
            },
        ],
        tail: Tail::Shift,
        lead: 0,
        events,
    };
    Ok(Edit {
        recording,
        map: TimeMap::one(stage),
    })
}

/// Adds time before each of several old times at once: the same recording, and
/// a map that goes to the same places, as [`insert_time`] with `At::Before` at
/// each one in turn from the latest, each at where its time has moved to, but
/// in one pass over the script. Each is `(old time, length)`.
pub(crate) fn insert_times(recording: &Recording, at: &[(u64, u64)]) -> Result<Edit> {
    let mut at: Vec<(u64, u64)> = at.iter().copied().filter(|&(_, len)| len > 0).collect();
    if at.is_empty() {
        return Ok(Edit::unchanged(recording));
    }
    at.sort_unstable_by_key(|&(t, _)| t);
    // Adding at the same time twice adds both.
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(at.len());
    for (t, len) in at {
        match merged.last_mut() {
            Some(last) if last.0 == t => last.1 += len,
            _ => merged.push((t, len)),
        }
    }
    let duration = recording.duration_us();
    ensure!(
        merged
            .last()
            .is_some_and(|&(t, _)| t <= duration.saturating_add(1)),
        "that's past the end of the script"
    );
    let total = merged
        .iter()
        .try_fold(0u64, |sum, &(_, len)| sum.checked_add(len));
    let length = total
        .and_then(|total| duration.checked_add(total))
        .filter(|l| *l <= MAX_LENGTH_US)
        .context("the script would be too long")?;

    let mut next = 0;
    let mut shift = 0;
    let timed = recording
        .events
        .iter()
        .enumerate()
        .map(|(i, e)| {
            while next < merged.len() && merged[next].0 <= e.t {
                shift += merged[next].1;
                next += 1;
            }
            (
                TimedEvent {
                    t: e.t + shift,
                    event: e.event,
                },
                Some(i),
            )
        })
        .collect();
    let (recording, events) = finish(recording, timed, length);

    // Between the times, everything moves by what was added before it. Added
    // time is a piece of no length, as in `insert_time`.
    let mut pieces = Vec::with_capacity(merged.len() * 2);
    let (mut from, mut shift) = (0, 0);
    for &(t, len) in &merged {
        pieces.push(Piece {
            from,
            to: t,
            new_from: from + shift,
            new_to: t + shift,
        });
        shift += len;
        pieces.push(Piece {
            from: t,
            to: t,
            new_from: t + shift,
            new_to: t + shift,
        });
        from = t;
    }
    let stage = Stage {
        pieces,
        tail: Tail::Shift,
        lead: 0,
        events,
    };
    Ok(Edit {
        recording,
        map: TimeMap::one(stage),
    })
}

/// Moves everything from `at` on by `delta`. Going earlier only closes empty time.
pub fn ripple(recording: &Recording, at: At, delta: i64) -> Result<Edit> {
    if delta >= 0 {
        return insert_time(recording, at, delta as u64);
    }
    let by = delta.unsigned_abs();
    let duration = recording.duration_us();
    let from = at.first_moved();
    ensure!(from <= duration, "there's nothing after that to move");
    ensure!(by <= from, "that would move events before the start");
    let crowded = recording
        .events
        .iter()
        .any(|e| e.t < from && e.t + by >= from && !e.event.is_end_marker());
    ensure!(
        !crowded,
        "there are events in the time that would be closed up"
    );
    let timed = recording
        .events
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let t = if e.t >= from { e.t - by } else { e.t };
            (TimedEvent { t, event: e.event }, Some(i))
        })
        .collect();
    let (recording, events) = finish(recording, timed, duration - by);
    let stage = Stage {
        pieces: vec![
            Piece {
                from: 0,
                to: from - by,
                new_from: 0,
                new_to: from - by,
            },
            Piece {
                from: from - by,
                to: from,
                new_from: from - by,
                new_to: from - by,
            },
        ],
        tail: Tail::Shift,
        lead: 0,
        events,
    };
    Ok(Edit {
        recording,
        map: TimeMap::one(stage),
    })
}

/// Removes a range, letting go of what was held going in and pressing what's
/// held coming out, unless held right through. `Join::Travel` makes up
/// relative movement cut out with a slow line.
pub fn cut(recording: &Recording, range: &Range<u64>, gap: Gap, join: Join) -> Result<Edit> {
    cut_many(recording, std::slice::from_ref(range), gap, join)
}

/// [`cut`] for several ranges at once, in order and apart, in one pass.
pub fn cut_many(
    recording: &Recording,
    ranges: &[Range<u64>],
    gap: Gap,
    join: Join,
) -> Result<Edit> {
    let duration = recording.duration_us();
    // Ranges that meet would let go and press again at the same moment: a tap.
    check_ranges(
        ranges.iter(),
        duration,
        "there's nothing to cut",
        Meeting::Refused,
    )?;
    let ev = &recording.events;
    let at = |t: u64, event: InputEvent| TimedEvent { t, event };
    let mut timed: Vec<(TimedEvent, Option<usize>)> = Vec::with_capacity(ev.len() + 16);
    // What's held in the original at the point reached.
    let mut held: Vec<InputEvent> = Vec::new();
    // Added to original times from the point reached: travel less what was cut.
    let mut delta: i64 = 0;
    let mut next = 0;
    let mut skip: Vec<usize> = Vec::new();
    let mut pieces = Vec::new();
    let mut cursor = 0u64;
    let mut ends_script = false;

    for (k, range) in ranges.iter().enumerate() {
        let to_end = range.end >= duration;
        let first = ev.partition_point(|e| e.t < range.start);
        let past = if to_end {
            ev.len()
        } else {
            ev.partition_point(|e| e.t < range.end)
        };
        for (i, e) in ev.iter().enumerate().take(first).skip(next) {
            track(&mut held, e.event);
            if !skip.contains(&i) {
                timed.push((shifted(e, delta), Some(i)));
            }
        }
        skip.clear();

        let before_held = held.clone();
        let mut let_go_inside = Vec::new();
        let (mut last_abs, mut last_rel) = (None, None);
        let (mut x, mut y) = (0i64, 0i64);
        let mut pressed_by: Vec<usize> = Vec::new();
        for (i, e) in ev.iter().enumerate().take(past).skip(first) {
            track(&mut held, e.event);
            match e.event {
                InputEvent::MoveAbs { .. } => last_abs = Some(i),
                InputEvent::MoveRel { dx, dy } => {
                    x += i64::from(dx);
                    y += i64::from(dy);
                    if (dx, dy) != (0, 0) {
                        last_rel = Some(i);
                    }
                }
                e if is_down(e) => pressed_by.push(i),
                e @ (InputEvent::Key { .. } | InputEvent::Button { .. }) => let_go_inside.push(e),
                _ => {}
            }
        }
        let after_held = &held;
        let through = |down: &InputEvent| {
            before_held.contains(down)
                && after_held.contains(down)
                && !let_go_inside.iter().any(|e| same_input(*e, *down))
        };

        let travel = match (join, to_end) {
            (Join::Travel { counts_per_sec }, false) => safe_travel(x, y, counts_per_sec)?,
            _ => Vec::new(),
        };
        let lead = travel.last().map_or(0, |e| e.t);
        let end = range.end.min(duration);
        let cut_len = end - range.start;
        // As Rub out does: `leaving_a_gap_crosses_it_with_buttons_up`.
        let crossing = gap == Gap::Leave && !travel.is_empty();
        if gap == Gap::Leave {
            ensure!(
                lead <= cut_len,
                "moving back to where the rest starts takes longer than the gap; close it up instead"
            );
        }
        let join_at = (range.start as i64 + delta) as u64;
        let (release_at, travel_at, press_at) = match gap {
            Gap::Close => (join_at, join_at, join_at + lead),
            Gap::Leave if crossing => (range.start, end - lead, end),
            Gap::Leave => (end, end, end),
        };

        // A release exactly where the rest begins cancels pressing it at the
        // join, as that would be a click: `a_release_where_the_rest_begins_isnt_a_click`.
        let rest_end = ranges
            .get(k + 1)
            .map_or(ev.len(), |r| ev.partition_point(|e| e.t < r.start));
        let rest = &ev[past..rest_end.max(past)];
        let used = rest
            .iter()
            .position(|e| {
                let scrolls = matches!(e.event, InputEvent::Wheel { .. });
                is_down(e.event) || (scrolls && !e.event.is_end_marker())
            })
            .unwrap_or(rest.len());
        let mut to_press = Vec::new();
        for down in after_held {
            if to_end || through(down) && !crossing {
                continue;
            }
            match rest[..used].iter().position(|e| same_input(e.event, *down)) {
                Some(i) if rest[i].t == range.end && !is_down(rest[i].event) => {
                    skip.push(past + i);
                }
                _ => to_press.push(*down),
            }
        }
        for down in before_held.iter().rev() {
            if crossing || to_end || !through(down) {
                timed.push((at(release_at, released(*down)), None));
            }
        }
        for (i, step) in travel.iter().enumerate() {
            let last = i + 1 == travel.len();
            timed.push((
                at(travel_at + step.t, step.event),
                if last { last_rel } else { None },
            ));
        }
        if let Some(i) = last_abs {
            timed.push((at(press_at, ev[i].event), Some(i)));
        }
        for down in to_press {
            let by = pressed_by
                .iter()
                .rev()
                .find(|&&i| ev[i].event == down)
                .copied();
            timed.push((at(press_at, down), by));
        }

        if gap == Gap::Close {
            pieces.push(Piece {
                from: cursor,
                to: range.start,
                new_from: (cursor as i64 + delta) as u64,
                new_to: join_at,
            });
            pieces.push(Piece {
                from: range.start,
                to: range.end,
                new_from: join_at,
                new_to: join_at,
            });
            delta += lead as i64 - cut_len as i64;
            pieces.push(Piece {
                from: range.end,
                to: range.end,
                new_from: join_at + lead,
                new_to: join_at + lead,
            });
            cursor = range.end;
        }
        ends_script = to_end;
        next = past;
    }
    for (i, e) in ev.iter().enumerate().skip(next) {
        if !skip.contains(&i) {
            timed.push((shifted(e, delta), Some(i)));
        }
    }

    let length = (duration as i64 + delta) as u64;
    let (recording, events) = finish(recording, timed, length);
    if pieces.is_empty() {
        pieces.push(Piece {
            from: 0,
            to: 0,
            new_from: 0,
            new_to: 0,
        });
    }
    let stage = Stage {
        pieces,
        tail: if ends_script && gap == Gap::Close {
            Tail::Clamp
        } else {
            Tail::Shift
        },
        lead: 0,
        events,
    };
    Ok(Edit {
        recording,
        map: TimeMap::one(stage),
    })
}

/// Makes a range `len` long, moving what follows with it. Refused if it can't
/// keep equal times equal and different ones different.
pub fn retime(
    recording: &Recording,
    range: &Range<u64>,
    len: u64,
    subdivide: Subdivide,
) -> Result<Edit> {
    retime_many(recording, &[(range.clone(), len)], subdivide)
}

/// [`retime`] for several ranges at once, each to its own length.
pub fn retime_many(
    recording: &Recording,
    changes: &[(Range<u64>, u64)],
    subdivide: Subdivide,
) -> Result<Edit> {
    let duration = recording.duration_us();
    // Unlike cutting, ranges that meet can't tap what's held, and give each
    // side of a point its own speed.
    check_ranges(
        changes.iter().map(|(r, _)| r),
        duration,
        "there's nothing to change",
        Meeting::Allowed,
    )?;
    for (i, (range, len)) in changes.iter().enumerate() {
        ensure!(*len > 0, "the new length must be more than nothing");
        if i + 1 < changes.len() {
            ensure!(
                range.end < duration,
                "only the last range can reach the end"
            );
        }
    }
    // A range past the end still adds the wait up to its end.
    let reaches_past = changes.last().is_some_and(|(r, _)| r.end > duration);
    if changes.iter().all(|(r, len)| r.end - r.start == *len) && !reaches_past {
        return Ok(Edit::unchanged(recording));
    }
    let ev = &recording.events;
    let mut timed: Vec<(TimedEvent, Option<usize>)> = Vec::with_capacity(ev.len());
    let mut delta: i64 = 0;
    let mut next = 0;
    let mut pieces = Vec::new();
    let mut cursor = 0u64;
    let mut length = duration;
    for (range, len) in changes {
        let len = *len;
        let old_len = range.end - range.start;
        let to_end = range.end >= duration;
        let first = ev.partition_point(|e| e.t < range.start);
        let past = if to_end {
            ev.len()
        } else {
            ev.partition_point(|e| e.t < range.end)
        };
        for (i, e) in ev.iter().enumerate().take(first).skip(next) {
            timed.push((shifted(e, delta), Some(i)));
        }
        let start = (range.start as i64 + delta) as u64;
        length = if to_end {
            start + len
        } else {
            (duration as i64 + delta) as u64 - old_len + len
        };
        ensure!(length <= MAX_LENGTH_US, "the script would be too long");

        let scaled = |t: u64| {
            start + (u128::from(t - range.start) * u128::from(len) / u128::from(old_len)) as u64
        };
        let inside = &ev[first..past];
        let mut times: Vec<u64> = inside.iter().map(|e| scaled(e.t)).collect();
        for i in 1..times.len() {
            times[i] = if inside[i].t == inside[i - 1].t {
                times[i - 1]
            } else {
                times[i].max(times[i - 1] + 1)
            };
        }
        let cap = if to_end { start + len } else { start + len - 1 };
        for i in (0..times.len()).rev() {
            let limit = match times.get(i + 1) {
                Some(&next) if inside[i].t == inside[i + 1].t => next,
                Some(&next) => next.saturating_sub(1),
                None => cap,
            };
            times[i] = times[i].min(limit);
        }
        ensure!(
            times.first().is_none_or(|&t| t >= start)
                && times.windows(2).zip(inside.windows(2)).all(|(t, e)| {
                    if e[0].t == e[1].t {
                        t[0] == t[1]
                    } else {
                        t[0] < t[1]
                    }
                }),
            "that's too short to keep its events apart"
        );
        for (k, (e, &t)) in inside.iter().zip(&times).enumerate() {
            let i = first + k;
            if subdivide == Subdivide::Fill && k > 0 {
                let before = inside[k - 1];
                let gap_was = e.t - before.t;
                let gap_now = t - times[k - 1];
                if gap_was <= FILL_WAS_CONTINUOUS_US && gap_now > FILL_OVER_US {
                    let from_t = times[k - 1];
                    let parts = gap_now.div_ceil(FILL_EVERY_US);
                    if let Some(steps) = fill(before.event, e.event, parts) {
                        let n = steps.len() as u64;
                        for (j, step) in steps.into_iter().enumerate() {
                            let last = j as u64 + 1 == n;
                            let at = from_t + gap_now * (j as u64 + 1) / n;
                            timed.push((TimedEvent { t: at, event: step }, last.then_some(i)));
                        }
                        continue;
                    }
                }
            }
            timed.push((TimedEvent { t, event: e.event }, Some(i)));
        }
        pieces.push(Piece {
            from: cursor,
            to: range.start,
            new_from: (cursor as i64 + delta) as u64,
            new_to: start,
        });
        pieces.push(Piece {
            from: range.start,
            to: range.end,
            new_from: start,
            new_to: start + len,
        });
        delta += len as i64 - old_len as i64;
        cursor = range.end;
        next = past;
    }
    for (i, e) in ev.iter().enumerate().skip(next) {
        timed.push((shifted(e, delta), Some(i)));
    }
    let (recording, events) = finish(recording, timed, length);
    let stage = Stage {
        pieces,
        tail: Tail::Shift,
        lead: 0,
        events,
    };
    Ok(Edit {
        recording,
        map: TimeMap::one(stage),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Meeting {
    Allowed,
    Refused,
}

fn check_ranges<'a>(
    mut ranges: impl Iterator<Item = &'a Range<u64>>,
    duration: u64,
    nothing: &str,
    meeting: Meeting,
) -> Result<()> {
    let mut range = ranges.next().with_context(|| nothing.to_owned())?;
    loop {
        ensure!(range.end > range.start, "the end must be after the start");
        ensure!(range.start < duration, "that's past the end of the script");
        let Some(next) = ranges.next() else {
            return Ok(());
        };
        let apart = match meeting {
            Meeting::Allowed => range.end <= next.start,
            Meeting::Refused => range.end < next.start,
        };
        ensure!(apart, "the ranges must be in order and apart");
        range = next;
    }
}

fn shifted(e: &TimedEvent, delta: i64) -> TimedEvent {
    TimedEvent {
        t: (e.t as i64 + delta) as u64,
        event: e.event,
    }
}

/// The fastest relative movement in a range, in counts a second over any
/// 40 ms. See [`SAFE_RELATIVE_SPEED`].
pub fn fastest_motion(recording: &Recording, range: &Range<u64>) -> f64 {
    const WINDOW_US: u64 = 40_000;
    // Each move's counts were made over the time since the one before. The
    // first is taken to have been as long coming as the next.
    let all: Vec<(u64, f64)> = recording
        .events
        .iter()
        .filter_map(|e| match e.event {
            InputEvent::MoveRel { dx, dy } => Some((e.t, f64::from(dx).hypot(f64::from(dy)))),
            _ => None,
        })
        .collect();
    let at_end = range.end == recording.duration_us();
    let mut moves: Vec<(u64, u64, f64)> = Vec::new();
    for (i, &(t, d)) in all.iter().enumerate() {
        if !(range.contains(&t) || at_end && t == range.end) {
            continue;
        }
        let from = match i.checked_sub(1) {
            Some(before) => all[before].0,
            None => {
                let gap = all.get(1).map_or(MOTION_INTERVAL_US, |next| next.0 - t);
                t.saturating_sub(gap.max(1))
            }
        };
        moves.push((from, t, d));
    }
    let (mut first, mut sum, mut most) = (0, 0.0, 0.0f64);
    for &(_, to, d) in &moves {
        sum += d;
        let starts = to.saturating_sub(WINDOW_US);
        while moves[first].1 <= starts {
            sum -= moves[first].2;
            first += 1;
        }
        // Less the part of the first made before the window.
        let (a, b, d0) = moves[first];
        let before = if a < starts && b > a {
            d0 * (starts - a) as f64 / (b - a) as f64
        } else {
            0.0
        };
        most = most.max(sum - before);
    }
    most / (WINDOW_US as f64 / 1e6)
}

/// About 11 days, so times can't overflow.
const MAX_LENGTH_US: u64 = 1_000_000_000_000;
/// Motion this close together was one continuous movement.
const FILL_WAS_CONTINUOUS_US: u64 = 32_000;
/// Gaps longer than this get filled.
const FILL_OVER_US: u64 = 16_000;
const FILL_EVERY_US: u64 = 8_000;

/// `to` split into `parts` steps along a straight line from where `from` left
/// the pointer, or `None` where it can't be.
fn fill(from: InputEvent, to: InputEvent, parts: u64) -> Option<Vec<InputEvent>> {
    let parts = parts.clamp(1, 10_000) as i64;
    let part =
        |total: i64, j: i64, parts: i64| (total as f64 * j as f64 / parts as f64).round() as i64;
    match (from, to) {
        (InputEvent::MoveRel { .. }, InputEvent::MoveRel { dx, dy }) => {
            let (dx, dy) = (i64::from(dx), i64::from(dy));
            // No more steps than counts, so none is empty.
            let parts = parts.min(dx.abs().max(dy.abs()));
            if parts <= 1 {
                return None;
            }
            let mut sent = (0, 0);
            let steps: Vec<InputEvent> = (1..=parts)
                .map(|j| {
                    let at = (part(dx, j, parts), part(dy, j, parts));
                    let step = InputEvent::MoveRel {
                        dx: (at.0 - sent.0) as i32,
                        dy: (at.1 - sent.1) as i32,
                    };
                    sent = at;
                    step
                })
                .collect();
            debug_assert!(!steps.contains(&InputEvent::MoveRel { dx: 0, dy: 0 }));
            Some(steps)
        }
        (InputEvent::MoveAbs { x: x0, y: y0 }, InputEvent::MoveAbs { x, y }) => {
            let (dx, dy) = (i64::from(x) - i64::from(x0), i64::from(y) - i64::from(y0));
            Some(
                (1..=parts)
                    .map(|j| InputEvent::MoveAbs {
                        x: (i64::from(x0) + part(dx, j, parts)) as i32,
                        y: (i64::from(y0) + part(dy, j, parts)) as i32,
                    })
                    .collect(),
            )
        }
        _ => None,
    }
}

/// How a pinned script reaches its screen positions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pin {
    /// Where the system can place the pointer (Windows).
    Absolute,
    /// Relative moves from the desktop's top-left `corner`, where absolute mode
    /// homes (Linux).
    Homed {
        corner: (i32, i32),
        counts_per_sec: f64,
    },
}

/// Makes a relative script play where the overlay shows it: its start at `at`,
/// in desktop pixels, with each mouse count `scale` pixels. Positions it had
/// are where it was recorded, so they're left out.
pub fn pin(recording: &Recording, at: (f64, f64), scale: f64, how: Pin) -> Result<Edit> {
    ensure!(!recording.events.is_empty(), "there's nothing to pin");
    ensure!(
        at.0.is_finite() && at.1.is_finite() && scale.is_finite() && scale > 0.0,
        "the place shown isn't a real one"
    );
    let (origin, travel, homed) = match how {
        Pin::Absolute => ((0.0, 0.0), Vec::new(), false),
        Pin::Homed {
            corner,
            counts_per_sec,
        } => {
            let origin = (f64::from(corner.0), f64::from(corner.1));
            let from_corner = (
                (at.0 - origin.0).round() as i64,
                (at.1 - origin.1).round() as i64,
            );
            ensure!(
                from_corner.0 >= 0 && from_corner.1 >= 0,
                "it starts off the screen, so can't be pinned there"
            );
            let travel = safe_travel(from_corner.0, from_corner.1, counts_per_sec)?;
            (origin, travel, true)
        }
    };
    let lead = travel.last().map_or(0, |e| e.t);
    let length = recording
        .duration_us()
        .checked_add(lead)
        .filter(|l| *l <= MAX_LENGTH_US)
        .context("the script would be too long")?;
    // From the running total, so rounding never adds up.
    let (mut total, mut sent) = ((0i64, 0i64), None);
    let place = |total: (i64, i64)| {
        (
            (at.0 - origin.0 + total.0 as f64 * scale).round() as i64,
            (at.1 - origin.1 + total.1 as f64 * scale).round() as i64,
        )
    };
    let start = place((0, 0));
    ensure!(
        i32::try_from(start.0).is_ok() && i32::try_from(start.1).is_ok(),
        "that's too far off the screen"
    );
    let mut timed: Vec<(TimedEvent, Option<usize>)> =
        travel.into_iter().map(|e| (e, None)).collect();
    if !homed {
        timed.push((
            TimedEvent {
                t: 0,
                event: InputEvent::MoveAbs {
                    x: start.0 as i32,
                    y: start.1 as i32,
                },
            },
            None,
        ));
    }
    for (i, e) in recording.events.iter().enumerate() {
        let event = match e.event {
            InputEvent::MoveAbs { .. } => continue,
            InputEvent::MoveRel { dx, dy } => {
                total = (total.0 + i64::from(dx), total.1 + i64::from(dy));
                let to = place(total);
                let from = sent.replace(to).unwrap_or(start);
                let fits = |v: i64| i32::try_from(v).ok();
                let moved = if homed {
                    fits(to.0 - from.0)
                        .zip(fits(to.1 - from.1))
                        .map(|(dx, dy)| InputEvent::MoveRel { dx, dy })
                } else {
                    fits(to.0)
                        .zip(fits(to.1))
                        .map(|(x, y)| InputEvent::MoveAbs { x, y })
                };
                moved.context("it goes too far off the screen")?
            }
            event => event,
        };
        timed.push((
            TimedEvent {
                t: e.t + lead,
                event,
            },
            Some(i),
        ));
    }
    let (mut out, events) = finish(recording, timed, length);
    out.header.homed = homed;
    let stage = Stage {
        pieces: vec![Piece {
            from: 0,
            to: 0,
            new_from: lead,
            new_to: lead,
        }],
        tail: Tail::Shift,
        lead,
        events,
    };
    Ok(Edit {
        recording: out,
        map: TimeMap::one(stage),
    })
}

/// The recording, with an end marker only at `length`, where nothing else
/// ends there or only movement does, which a mouse mode may drop. Also where
/// each old event went.
fn finish(
    old: &Recording,
    timed: Vec<(TimedEvent, Option<usize>)>,
    length: u64,
) -> (Recording, Vec<Option<usize>>) {
    let mut moved = vec![None; old.events.len()];
    let mut events = Vec::with_capacity(timed.len() + 1);
    for (e, from) in timed {
        if e.event.is_end_marker() {
            continue;
        }
        if let Some(i) = from {
            moved[i] = Some(events.len());
        }
        events.push(e);
    }
    debug_assert!(events.windows(2).all(|w| w[0].t <= w[1].t));
    let needed = match events.last() {
        None => length > 0,
        Some(e) => e.t < length || e.event.is_motion(),
    };
    if needed {
        events.push(TimedEvent {
            t: length,
            event: InputEvent::END_MARKER,
        });
    }
    if let (Some(last), Some(new_last)) =
        (old.events.len().checked_sub(1), events.len().checked_sub(1))
    {
        if old.events[last].event.is_end_marker() && events[new_last].event.is_end_marker() {
            moved[last] = Some(new_last);
        }
    }
    (
        Recording {
            header: old.header.clone(),
            events,
        },
        moved,
    )
}

fn skipped(recording: &Recording, before: u64) -> (i64, i64) {
    let (mut x, mut y) = (0i64, 0i64);
    for e in recording.events.iter().take_while(|e| e.t < before) {
        if let InputEvent::MoveRel { dx, dy } = e.event {
            x += i64::from(dx);
            y += i64::from(dy);
        }
    }
    (x, y)
}

/// A straight line slow and fine enough to land where it's aimed.
fn safe_travel(x: i64, y: i64, counts_per_sec: f64) -> Result<Vec<TimedEvent>> {
    let furthest = x.abs().max(y.abs());
    if furthest == 0 {
        return Ok(Vec::new());
    }
    ensure!(
        furthest <= 1_000_000,
        "the new start is too far from the corner to travel to"
    );
    // One fewer, as rounding the running total can add a count to a step.
    let steps = (furthest as u64).div_ceil((SAFE_STEP - 1) as u64);
    let distance = (x as f64).hypot(y as f64);
    let took = (distance / counts_per_sec * 1e6).ceil() as u64;
    ensure!(took <= MAX_LENGTH_US, "the script would be too long");
    let every = took.div_ceil(steps).max(MOTION_INTERVAL_US / 2);
    let mut sent = (0i64, 0i64);
    let mut out = Vec::new();
    for i in 1..=steps {
        let part = |total: i64| (total as f64 * i as f64 / steps as f64).round() as i64;
        let to = (part(x), part(y));
        out.push(TimedEvent {
            t: i * every,
            event: InputEvent::MoveRel {
                dx: (to.0 - sent.0) as i32,
                dy: (to.1 - sent.1) as i32,
            },
        });
        sent = to;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::MouseButton;
    use crate::recording::Header;

    fn made(events: Vec<(u64, InputEvent)>) -> Recording {
        Recording {
            header: Header::new(false),
            events: events
                .into_iter()
                .map(|(t, event)| TimedEvent { t, event })
                .collect(),
        }
    }

    fn left(down: bool) -> InputEvent {
        InputEvent::Button {
            button: MouseButton::Left,
            down,
        }
    }

    fn walk() -> Recording {
        let mut events = vec![(50_000, left(true))];
        events.extend((1..=100).map(|i| (i * 10_000, InputEvent::MoveRel { dx: 13, dy: -7 })));
        events.sort_by_key(|e| e.0);
        events.push((1_200_000, left(false)));
        made(events)
    }

    #[test]
    fn a_homed_start_travels_slowly_and_lands_exactly() {
        let mut r = walk();
        r.header.homed = true;
        for play_speed in [0.5, 1.0, 3.0] {
            let join = Join::for_trim(&r, MouseMode::Absolute, play_speed);
            let edit = trim(&r, &(505_000..1_200_000), join).unwrap();
            let lead = edit.map.lead();
            let (mut x, mut y, mut from) = (0i64, 0i64, 0);
            for e in edit.recording.events.iter().take_while(|e| e.t <= lead) {
                let InputEvent::MoveRel { dx, dy } = e.event else {
                    assert_eq!(e.t, lead, "nothing is held on the way");
                    continue;
                };
                assert!(dx.abs() <= 5 && dy.abs() <= 5, "{dx},{dy}");
                let seconds = (e.t - from) as f64 / 1e6 / play_speed;
                assert!(f64::from(dx).hypot(f64::from(dy)) / seconds <= 700.0);
                (x, y, from) = (x + i64::from(dx), y + i64::from(dy), e.t);
            }
            assert_eq!((x, y), (50 * 13, 50 * -7));
            assert_eq!(edit.recording.duration_us(), lead + 695_000);
        }
    }

    #[test]
    fn every_kept_event_is_where_the_map_says() {
        let r = walk();
        let edit = trim(&r, &(505_000..905_000), Join::Meet).unwrap();
        for (i, e) in r.events.iter().enumerate() {
            let inside = (505_000..905_000).contains(&e.t);
            match edit.map.event(i) {
                Some(to) => {
                    let now = edit.recording.events[to];
                    assert_eq!(now.t, edit.map.map_start(e.t));
                    assert!(!inside || now.event == e.event);
                }
                None => assert!(!inside, "{i} was lost"),
            }
        }
        let press = edit.map.event(4).map(|i| edit.recording.events[i].event);
        assert_eq!(press, Some(left(true)), "what's held follows its press");
    }

    #[test]
    fn an_end_past_the_duration_adds_a_wait() {
        let r = walk();
        let edit = trim(&r, &(0..3_000_000), Join::Meet).unwrap();
        assert_eq!(edit.recording.duration_us(), 3_000_000);
        assert_eq!(edit.recording.events[..r.events.len()], r.events[..]);
    }

    #[test]
    fn the_whole_range_changes_nothing() {
        let r = walk();
        let edit = trim(&r, &(0..r.duration_us()), Join::Meet).unwrap();
        assert_eq!(edit.recording, r);
        assert_eq!(edit.map.event(7), Some(7));
    }

    fn key(down: bool) -> InputEvent {
        InputEvent::Key {
            key: crate::keys::Key::from_name("KeyW").unwrap(),
            down,
        }
    }

    fn ctrl(down: bool) -> InputEvent {
        InputEvent::Key {
            key: crate::keys::Key::from_name("ControlLeft").unwrap(),
            down,
        }
    }

    fn rel(dx: i32, dy: i32) -> InputEvent {
        InputEvent::MoveRel { dx, dy }
    }

    fn events(r: &Recording) -> Vec<(u64, InputEvent)> {
        r.events.iter().map(|e| (e.t, e.event)).collect()
    }

    /// Where relative movement takes the pointer in all.
    fn net(r: &Recording) -> (i64, i64) {
        r.events.iter().fold((0, 0), |(x, y), e| match e.event {
            InputEvent::MoveRel { dx, dy } => (x + i64::from(dx), y + i64::from(dy)),
            _ => (x, y),
        })
    }

    /// The same place, after time added before it.
    fn later(at: At, by: u64) -> At {
        match at {
            At::Before(t) => At::Before(t + by),
            At::After(t) => At::After(t + by),
        }
    }

    /// What's held after `events`, in a set order.
    fn held_after(events: &[TimedEvent]) -> Vec<InputEvent> {
        let mut held = Vec::new();
        events.iter().for_each(|e| track(&mut held, e.event));
        held.sort_by_key(|e| format!("{e:?}"));
        held
    }

    #[test]
    fn inserting_and_closing_time_undo_each_other() {
        let r = walk();
        for at in [At::Before(505_000), At::After(500_000), At::Before(0)] {
            let wider = insert_time(&r, at, 250_000).unwrap();
            assert_eq!(wider.recording.duration_us(), r.duration_us() + 250_000);
            let again = ripple(&wider.recording, later(at, 250_000), -250_000).unwrap();
            assert_eq!(again.recording, r, "{at:?}");
        }
    }

    #[test]
    fn a_range_ending_where_time_went_in_stays_before_it() {
        let r = walk();
        let edit = insert_time(&r, At::Before(500_000), 100_000).unwrap();
        assert_eq!(edit.map.map_end(500_000), 500_000);
        assert_eq!(edit.map.map_start(500_000), 600_000);
        assert_eq!(edit.map.map_start(200_000), 200_000);
        assert_eq!(edit.map.map_start(900_000), 1_000_000);
    }

    #[test]
    fn closing_time_with_events_in_it_is_refused() {
        let r = walk();
        assert!(ripple(&r, At::Before(500_000), -20_000).is_err());
        assert!(ripple(&r, At::Before(500_000), -9_999).is_ok());
    }

    #[test]
    fn a_wait_can_be_added_after_the_end() {
        let r = walk();
        let edit = insert_time(&r, At::After(r.duration_us()), 2_000_000).unwrap();
        assert_eq!(edit.recording.duration_us(), r.duration_us() + 2_000_000);
        assert!(edit.recording.events.last().unwrap().event.is_end_marker());
        assert_eq!(edit.recording.events[..r.events.len()], r.events[..]);
    }

    #[test]
    fn held_right_through_a_cut_stays_held() {
        // W down 0..1 s, movement all along: cutting 0.3..0.6 s keeps W held.
        let mut e = vec![(0, key(true))];
        e.extend((1..=99).map(|i| (i * 10_000, rel(1, 0))));
        e.push((1_000_000, key(false)));
        let r = made(e);
        let edit = cut(&r, &(300_000..600_000), Gap::Close, Join::Meet).unwrap();
        let keys: Vec<_> = edit
            .recording
            .events
            .iter()
            .filter(|e| matches!(e.event, InputEvent::Key { .. }))
            .map(|e| (e.t, e.event))
            .collect();
        assert_eq!(keys, vec![(0, key(true)), (700_000, key(false))]);
        assert_eq!(edit.recording.duration_us(), 700_000);
    }

    #[test]
    fn held_into_a_cut_is_let_go_and_held_out_of_one_is_pressed() {
        let r = made(vec![
            (100_000, key(true)),
            (400_000, key(false)),
            (500_000, ctrl(true)),
            (800_000, ctrl(false)),
            (900_000, rel(1, 1)),
        ]);
        let edit = cut(&r, &(300_000..600_000), Gap::Close, Join::Meet).unwrap();
        assert_eq!(
            events(&edit.recording),
            vec![
                (100_000, key(true)),
                (300_000, key(false)),
                (300_000, ctrl(true)),
                (500_000, ctrl(false)),
                (600_000, rel(1, 1)),
                (600_000, InputEvent::END_MARKER),
            ]
        );
    }

    #[test]
    fn let_go_and_pressed_again_inside_gives_two_presses() {
        let r = made(vec![
            (100_000, key(true)),
            (350_000, key(false)),
            (450_000, key(true)),
            (800_000, key(false)),
        ]);
        let edit = cut(&r, &(300_000..600_000), Gap::Close, Join::Meet).unwrap();
        assert_eq!(
            events(&edit.recording),
            vec![
                (100_000, key(true)),
                (300_000, key(false)),
                (300_000, key(true)),
                (500_000, key(false)),
            ]
        );
    }

    #[test]
    fn a_release_where_the_rest_begins_isnt_a_click() {
        let r = made(vec![
            (100_000, left(true)),
            (200_000, left(false)),
            (400_000, left(true)),
            (600_000, left(false)),
            (900_000, rel(3, 0)),
        ]);
        let edit = cut(&r, &(300_000..600_000), Gap::Close, Join::Meet).unwrap();
        assert_eq!(
            events(&edit.recording),
            vec![
                (100_000, left(true)),
                (200_000, left(false)),
                (600_000, rel(3, 0)),
                (600_000, InputEvent::END_MARKER),
            ]
        );
    }

    #[test]
    fn cutting_to_the_end_lets_go_of_everything_in_reverse() {
        let r = made(vec![
            (100_000, ctrl(true)),
            (200_000, key(true)),
            (500_000, key(false)),
            (600_000, ctrl(false)),
        ]);
        let edit = cut(&r, &(300_000..600_000), Gap::Close, Join::Meet).unwrap();
        assert_eq!(
            events(&edit.recording),
            vec![
                (100_000, ctrl(true)),
                (200_000, key(true)),
                (300_000, key(false)),
                (300_000, ctrl(false)),
            ]
        );
    }

    #[test]
    fn cutting_the_whole_script_leaves_it_empty() {
        let r = made(vec![
            (100_000, ctrl(true)),
            (200_000, key(true)),
            (500_000, key(false)),
            (600_000, ctrl(false)),
        ]);
        let all = 0..r.duration_us();
        let closed = cut(&r, &all, Gap::Close, Join::Meet).unwrap();
        assert!(
            closed.recording.events.is_empty(),
            "{:?}",
            events(&closed.recording)
        );
        assert_eq!(closed.recording.duration_us(), 0);
        // Leaving the gap keeps only the time, and travel has nowhere to go.
        let join = Join::Travel {
            counts_per_sec: 600.0,
        };
        let left = cut(&r, &all, Gap::Leave, join).unwrap();
        assert!(left
            .recording
            .events
            .iter()
            .all(|e| e.event.is_end_marker()));
        assert_eq!(left.recording.duration_us(), r.duration_us());
        // A selection merges ranges that meet; given apart, they'd tap what's held.
        let mid = r.duration_us() / 2;
        assert!(cut_many(&r, &[0..mid, mid..r.duration_us()], Gap::Close, Join::Meet).is_err());
    }

    #[test]
    fn cutting_with_travel_keeps_later_positions() {
        let r = walk();
        let join = Join::Travel {
            counts_per_sec: 600.0,
        };
        let edit = cut(&r, &(200_000..700_000), Gap::Close, join).unwrap();
        assert_eq!(net(&edit.recording), net(&r));
        let lead = edit.map.map_start(700_000) - 200_000;
        assert!(lead > 0);
        assert_eq!(
            edit.recording.duration_us(),
            r.duration_us() - 500_000 + lead
        );
        // Held right through, so it draws along the way back.
        let presses = edit
            .recording
            .events
            .iter()
            .filter(|e| matches!(e.event, InputEvent::Button { .. }))
            .count();
        assert_eq!(presses, 2);
    }

    #[test]
    fn leaving_a_gap_crosses_it_with_buttons_up() {
        let mut e = vec![(50_000, left(true))];
        e.extend((1..=100).map(|i| (i * 10_000, rel(1, 0))));
        e.sort_by_key(|e| e.0);
        e.push((1_200_000, left(false)));
        let r = made(e);
        let join = Join::Travel {
            counts_per_sec: 2_000.0,
        };
        let edit = cut(&r, &(200_000..700_000), Gap::Leave, join).unwrap();
        assert_eq!(edit.recording.duration_us(), r.duration_us());
        let buttons: Vec<_> = edit
            .recording
            .events
            .iter()
            .filter(|e| matches!(e.event, InputEvent::Button { .. }))
            .map(|e| (e.t, e.event))
            .collect();
        assert_eq!(
            buttons,
            vec![
                (50_000, left(true)),
                (200_000, left(false)),
                (700_000, left(true)),
                (1_200_000, left(false)),
            ]
        );
        // Too slow to fit the gap.
        let slow = Join::Travel {
            counts_per_sec: 100.0,
        };
        assert!(cut(&r, &(200_000..700_000), Gap::Leave, slow).is_err());
    }

    #[test]
    fn an_absolute_cut_jumps_to_the_last_position() {
        let abs = |x| InputEvent::MoveAbs { x, y: 0 };
        let r = made(vec![
            (0, abs(0)),
            (100_000, abs(10)),
            (200_000, abs(20)),
            (300_000, abs(30)),
        ]);
        let edit = cut(&r, &(50_000..250_000), Gap::Close, Join::Meet).unwrap();
        assert_eq!(
            events(&edit.recording),
            vec![
                (0, abs(0)),
                (50_000, abs(20)),
                (100_000, abs(30)),
                (100_000, InputEvent::END_MARKER)
            ]
        );
    }

    #[test]
    fn retiming_scales_and_moves_what_follows() {
        let r = walk();
        let edit = retime(&r, &(100_000..600_000), 1_000_000, Subdivide::None).unwrap();
        assert_eq!(edit.recording.duration_us(), r.duration_us() + 500_000);
        for (i, e) in r.events.iter().enumerate() {
            let now = edit.recording.events[edit.map.event(i).unwrap()];
            assert_eq!(now.event, e.event);
            let want = match e.t {
                t if t < 100_000 => t,
                t if t < 600_000 => 100_000 + (t - 100_000) * 2,
                t => t + 500_000,
            };
            assert_eq!(now.t, want);
            assert_eq!(now.t, edit.map.map_start(e.t));
        }
    }

    #[test]
    fn retiming_twice_and_back_is_the_same_when_it_divides() {
        let r = walk();
        let fast = retime(
            &r,
            &(0..r.duration_us()),
            r.duration_us() / 2,
            Subdivide::None,
        )
        .unwrap();
        let back = retime(
            &fast.recording,
            &(0..fast.recording.duration_us()),
            r.duration_us(),
            Subdivide::None,
        )
        .unwrap();
        assert_eq!(back.recording, r);
    }

    #[test]
    fn too_short_to_keep_events_apart_is_refused() {
        let r = walk();
        assert!(retime(&r, &(0..r.duration_us()), 50, Subdivide::None).is_err());
        assert!(retime(&r, &(0..r.duration_us()), 102, Subdivide::None).is_ok());
    }

    #[test]
    fn filling_keeps_every_click_and_the_net() {
        let r = walk();
        let slow = retime(
            &r,
            &(0..r.duration_us()),
            r.duration_us() * 4,
            Subdivide::Fill,
        )
        .unwrap();
        assert!(slow.recording.events.len() > r.events.len() * 3);
        assert_eq!(net(&slow.recording), net(&r));
        for (i, e) in r.events.iter().enumerate() {
            let now = slow.recording.events[slow.map.event(i).unwrap()];
            assert_eq!(now.t, e.t * 4, "{i}");
            if !e.event.is_motion() {
                assert_eq!(now.event, e.event);
            }
        }
        // Movement that was continuous still is.
        for w in slow.recording.events.windows(2) {
            if w[0].event.is_motion() && w[1].event.is_motion() {
                assert!(w[1].t - w[0].t <= 8_000, "{w:?}");
            }
        }
    }

    #[test]
    fn maps_compose() {
        let r = walk();
        let a = insert_time(&r, At::Before(500_000), 100_000).unwrap();
        let b = cut(&a.recording, &(0..200_000), Gap::Close, Join::Meet).unwrap();
        let both = a.map.then(b.map);
        assert_eq!(both.map_start(700_000), 600_000);
        let press = both.event(4).map(|i| b.recording.events[i].event);
        assert_eq!(press, Some(left(true)), "the held press carries on");
    }

    /// A small random number generator, so the tests need no crates.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) % below.max(1)
        }
    }

    fn random(g: &mut Lcg) -> Recording {
        let mut t = 0;
        let mut held = [false; 3];
        let mut e = Vec::new();
        for _ in 0..g.next(40) + 2 {
            t += [0, 1, 2, 500, 8_000, 40_000][g.next(6) as usize];
            let event = match g.next(5) {
                0 | 1 => rel(g.next(21) as i32 - 10, g.next(21) as i32 - 10),
                2 => InputEvent::Wheel { dx: 0, dy: 1 },
                _ => {
                    let which = g.next(3) as usize;
                    held[which] = !held[which];
                    match which {
                        0 => key(held[0]),
                        1 => ctrl(held[1]),
                        _ => left(held[2]),
                    }
                }
            };
            e.push((t, event));
        }
        made(e)
    }

    /// Every release follows a press of the same input, and nothing's pressed
    /// twice. Returns what's held at the end.
    fn balanced(r: &Recording) -> Vec<InputEvent> {
        let mut held: Vec<InputEvent> = Vec::new();
        for e in &r.events {
            if matches!(e.event, InputEvent::Key { .. } | InputEvent::Button { .. }) {
                let was = held.iter().any(|h| same_input(*h, e.event));
                assert_ne!(was, is_down(e.event), "{:?} in {:?}", e, r.events);
            }
            track(&mut held, e.event);
        }
        held
    }

    fn sorted(r: &Recording) {
        assert!(
            r.events.windows(2).all(|w| w[0].t <= w[1].t),
            "{:?}",
            r.events
        );
    }

    #[test]
    fn random_edits_keep_scripts_sound() {
        let mut g = Lcg(7);
        for _ in 0..30_000 {
            let r = random(&mut g);
            let d = r.duration_us();
            if d == 0 {
                continue;
            }
            let a = g.next(d);
            let b = a + 1 + g.next(d - a + 2);
            let to_end = b >= d;
            let before = r.events.partition_point(|e| e.t < a);

            for gap in [Gap::Close, Gap::Leave] {
                let join = if g.next(2) == 0 {
                    Join::Meet
                } else {
                    Join::Travel {
                        counts_per_sec: 1e9,
                    }
                };
                let edit = match cut(&r, &(a..b), gap, join) {
                    Ok(edit) => edit,
                    Err(e) => {
                        let too_slow = gap == Gap::Leave && join != Join::Meet;
                        assert!(
                            a == 0 && to_end || too_slow,
                            "{e}: {a}..{b} of {:?}",
                            r.events
                        );
                        continue;
                    }
                };
                let out = &edit.recording;
                sorted(out);
                let held = balanced(out);
                let expected = match gap {
                    Gap::Close if to_end => a,
                    Gap::Close => d - (b - a) + edit.map.map_start(b) - a,
                    Gap::Leave => d,
                };
                assert_eq!(out.duration_us(), expected);
                assert_eq!(
                    out.events[..before],
                    r.events[..before],
                    "what's before stays"
                );
                if to_end && gap == Gap::Close {
                    assert!(held.is_empty(), "a new end lets go");
                }
                // What's held when the rest resumes is what was held there.
                let resumes = r.events.iter().position(|e| e.t >= b);
                if let (Some(k), false) = (resumes, to_end) {
                    if let Some(to) = edit.map.event(k) {
                        assert_eq!(
                            held_after(&out.events[..to]),
                            held_after(&r.events[..k]),
                            "{a}..{b} {gap:?} {join:?}: {:?} became {:?}",
                            r.events,
                            out.events
                        );
                    }
                }
                // Each surviving event kept its kind and is where the map says.
                for (i, e) in r.events.iter().enumerate() {
                    if let Some(to) = edit.map.event(i) {
                        let now = out.events[to];
                        if !e.event.is_motion() && e.t >= b {
                            assert_eq!(now.event, e.event);
                            assert_eq!(now.t, edit.map.map_start(e.t));
                        }
                    }
                }
            }

            let len = 1 + g.next(3 * (b - a));
            if let Ok(edit) = retime(&r, &(a..b), len, Subdivide::None) {
                let out = &edit.recording;
                sorted(out);
                balanced(out);
                let expected = if to_end { a + len } else { d - (b - a) + len };
                assert_eq!(
                    out.duration_us(),
                    expected,
                    "{a}..{b} to {len}: {:?} became {:?}",
                    r.events,
                    out.events
                );
                assert_eq!(out.events[..before], r.events[..before]);
                // Ties stay ties, and different times different.
                for (i, j) in (0..r.events.len()).zip(1..r.events.len()) {
                    if r.events[i].event.is_end_marker() || r.events[j].event.is_end_marker() {
                        continue;
                    }
                    let (ti, tj) = (
                        out.events[edit.map.event(i).unwrap()].t,
                        out.events[edit.map.event(j).unwrap()].t,
                    );
                    assert_eq!(
                        r.events[i].t == r.events[j].t,
                        ti == tj,
                        "{i},{j} {:?}",
                        r.events
                    );
                }
                let filled = retime(&r, &(a..b), len, Subdivide::Fill).unwrap();
                sorted(&filled.recording);
                balanced(&filled.recording);
                assert_eq!(filled.recording.duration_us(), expected);
            }

            let at = if g.next(2) == 0 {
                At::Before(a)
            } else {
                At::After(a)
            };
            let wait = 1 + g.next(100_000);
            let wider = insert_time(&r, at, wait).unwrap();
            sorted(&wider.recording);
            balanced(&wider.recording);
            let again = ripple(&wider.recording, later(at, wait), -(wait as i64)).unwrap();
            let strip = |r: &Recording| {
                r.events
                    .iter()
                    .filter(|e| !e.event.is_end_marker())
                    .copied()
                    .collect::<Vec<_>>()
            };
            assert_eq!(strip(&again.recording), strip(&r));
            assert_eq!(again.recording.duration_us(), d);
        }
    }

    #[test]
    fn cutting_many_ranges_at_once_keeps_scripts_sound() {
        let mut g = Lcg(11);
        for _ in 0..30_000 {
            let r = random(&mut g);
            let d = r.duration_us();
            if d < 4 {
                continue;
            }
            let mut cuts: Vec<u64> = (0..2 + 2 * g.next(3)).map(|_| g.next(d + 2)).collect();
            cuts.sort_unstable();
            cuts.dedup();
            let ranges: Vec<Range<u64>> = cuts
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[a, b]| a..b)
                .filter(|r| r.start < d)
                .collect();
            if ranges.is_empty() {
                continue;
            }
            for gap in [Gap::Close, Gap::Leave] {
                let Ok(edit) = cut_many(&r, &ranges, gap, Join::Meet) else {
                    assert!(ranges[0].start == 0 && ranges[0].end >= d);
                    continue;
                };
                let out = &edit.recording;
                sorted(out);
                balanced(out);
                let removed: u64 = ranges.iter().map(|x| x.end.min(d) - x.start).sum();
                let expected = match gap {
                    Gap::Close => d - removed,
                    Gap::Leave => d,
                };
                assert_eq!(
                    out.duration_us(),
                    expected,
                    "{ranges:?} {gap:?}: {:?} became {:?}",
                    r.events,
                    out.events
                );
                for range in &ranges {
                    // What's held when each part resumes is what was held there.
                    let Some(k) = r.events.iter().position(|e| e.t >= range.end) else {
                        continue;
                    };
                    // One inside a later cut was pressed again at its join.
                    if ranges
                        .iter()
                        .any(|x| x.start <= r.events[k].t && r.events[k].t < x.end)
                    {
                        continue;
                    }
                    let Some(to) = edit.map.event(k) else {
                        continue;
                    };
                    assert_eq!(
                        held_after(&out.events[..to]),
                        held_after(&r.events[..k]),
                        "{ranges:?} {gap:?}: {:?} became {:?}",
                        r.events,
                        out.events
                    );
                    if !r.events[k].event.is_motion() {
                        assert_eq!(out.events[to].t, edit.map.map_start(r.events[k].t));
                    }
                }
            }
        }
    }

    #[test]
    fn cutting_a_thousand_ranges_of_a_long_script_is_quick() {
        let r = made(
            (1..=500_000)
                .map(|i| (i * 2_000, rel(if i / 400 % 2 == 0 { 2 } else { -2 }, 1)))
                .collect(),
        );
        let ranges: Vec<Range<u64>> = (0..1_000)
            .map(|k| k * 900_000 + 100..k * 900_000 + 300_000)
            .collect();
        let started = std::time::Instant::now();
        let join = Join::Travel {
            counts_per_sec: 1e9,
        };
        let edit = cut_many(&r, &ranges, Gap::Close, join).unwrap();
        assert!(edit.recording.events.len() < r.events.len());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn retiming_many_ranges_at_once_keeps_scripts_sound() {
        let mut g = Lcg(23);
        for _ in 0..30_000 {
            let r = random(&mut g);
            let d = r.duration_us();
            if d < 4 {
                continue;
            }
            let mut cuts: Vec<u64> = (0..2 + 2 * g.next(3)).map(|_| g.next(d)).collect();
            cuts.sort_unstable();
            cuts.dedup();
            let changes: Vec<(Range<u64>, u64)> = cuts
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[a, b]| (a..b, 1 + g.next(3 * (b - a))))
                .collect();
            if changes.is_empty() {
                continue;
            }
            let Ok(edit) = retime_many(&r, &changes, Subdivide::Fill) else {
                continue;
            };
            let out = &edit.recording;
            sorted(out);
            balanced(out);
            let added: i64 = changes
                .iter()
                .map(|(x, len)| *len as i64 - (x.end - x.start) as i64)
                .sum();
            assert_eq!(out.duration_us() as i64, d as i64 + added);
            // Each kept its kind, in order, where the map says outside what changed.
            for (i, e) in r.events.iter().enumerate() {
                let now = out.events[edit.map.event(i).unwrap()];
                if !e.event.is_motion() {
                    assert_eq!(now.event, e.event);
                }
                if !changes.iter().any(|(x, _)| x.contains(&e.t)) {
                    assert_eq!(now.t, edit.map.map_start(e.t), "{changes:?} {:?}", r.events);
                }
            }
        }
    }

    /// Unlike cutting, retiming ranges that meet adds and drops nothing, so it
    /// can't tap what's held: it's the same as retiming one and then the other.
    #[test]
    fn retiming_ranges_that_meet_is_retiming_each_in_turn() {
        let r = made(vec![
            (100_000, ctrl(true)),
            (200_000, key(true)),
            (300_000, key(false)),
            (300_000, rel(1, 0)),
            (400_000, ctrl(false)),
        ]);
        let edit = retime_many(
            &r,
            &[(0..300_000, 150_000), (300_000..500_000, 400_000)],
            Subdivide::None,
        )
        .unwrap();
        assert_eq!(
            events(&edit.recording),
            vec![
                (50_000, ctrl(true)),
                (100_000, key(true)),
                (150_000, key(false)),
                (150_000, rel(1, 0)),
                (350_000, ctrl(false)),
                (550_000, InputEvent::END_MARKER),
            ]
        );
        assert_eq!(edit.map.map_start(300_000), 150_000);

        let mut g = Lcg(41);
        let mut tried = 0;
        for _ in 0..30_000 {
            let r = random(&mut g);
            let d = r.duration_us();
            if d < 3 {
                continue;
            }
            let a = g.next(d - 2);
            let b = a + 1 + g.next(d - a - 1);
            let c = b + 1 + g.next(d - b + 1);
            let (l1, l2) = (1 + g.next(3 * (b - a)), 1 + g.next(3 * (c - b)));
            let subdivide = [Subdivide::None, Subdivide::Fill][g.next(2) as usize];
            let Ok(both) = retime_many(&r, &[(a..b, l1), (b..c, l2)], subdivide) else {
                continue;
            };
            tried += 1;
            let first = retime(&r, &(a..b), l1, subdivide).unwrap();
            let moved = a + l1;
            let then = retime(&first.recording, &(moved..moved + c - b), l2, subdivide).unwrap();
            assert_eq!(
                events(&both.recording),
                events(&then.recording),
                "{a} {b} {c} {l1} {l2} {:?}",
                r.events
            );
            sorted(&both.recording);
            balanced(&both.recording);
            let presses = |r: &Recording| -> Vec<InputEvent> {
                r.events
                    .iter()
                    .map(|e| e.event)
                    .filter(|e| matches!(e, InputEvent::Key { .. } | InputEvent::Button { .. }))
                    .collect()
            };
            assert_eq!(presses(&both.recording), presses(&r));
        }
        assert!(tried > 1_000, "{tried}");
    }

    /// CLAUDE.md: time ranges are half-open, except one ending at the script's
    /// duration, which includes the events there.
    #[test]
    fn ranges_are_half_open_except_at_the_end() {
        let wheel = |dy| InputEvent::Wheel { dx: 0, dy };
        let r = made(vec![
            (100_000, wheel(1)),
            (200_000, wheel(2)),
            (300_000, wheel(3)),
        ]);
        let kept = |r: &Recording| -> Vec<(u64, InputEvent)> {
            events(r)
                .into_iter()
                .filter(|e| !e.1.is_end_marker())
                .collect()
        };

        let middle = cut(&r, &(100_000..200_000), Gap::Close, Join::Meet).unwrap();
        assert_eq!(
            kept(&middle.recording),
            [(100_000, wheel(2)), (200_000, wheel(3))]
        );
        let end = cut(&r, &(200_000..300_000), Gap::Close, Join::Meet).unwrap();
        assert_eq!(kept(&end.recording), [(100_000, wheel(1))]);
        assert_eq!(end.recording.duration_us(), 200_000);

        let slower = retime(&r, &(0..100_000), 200_000, Subdivide::None).unwrap();
        assert_eq!(kept(&slower.recording)[0], (200_000, wheel(1)), "moved on");
        let faster = retime(&r, &(200_000..300_000), 50_000, Subdivide::None).unwrap();
        assert_eq!(
            kept(&faster.recording)[1..],
            [(200_000, wheel(2)), (250_000, wheel(3))]
        );

        // A fast move at 88 ms, the end of a range that isn't the script's.
        let mut moves: Vec<(u64, InputEvent)> = (1..=10).map(|i| (i * 8_000, rel(4, 0))).collect();
        moves.push((88_000, rel(100, 0)));
        let ends_there = made(moves.clone());
        moves.push((200_000, wheel(1)));
        let goes_on = made(moves);
        assert!(fastest_motion(&goes_on, &(0..88_000)) < 600.0);
        assert!(fastest_motion(&goes_on, &(0..88_001)) > 2_000.0);
        assert!(fastest_motion(&ends_there, &(0..88_000)) > 2_000.0);
    }

    #[test]
    fn no_edit_makes_a_script_longer_than_the_limit() {
        let r = walk();
        let room = MAX_LENGTH_US - r.duration_us();
        assert!(insert_time(&r, At::Before(0), room).is_ok());
        assert!(insert_time(&r, At::Before(0), room + 1).is_err());
        assert!(retime(&r, &(0..1_000), room + 1_001, Subdivide::None).is_err());
    }

    #[test]
    fn the_fastest_motion_is_over_any_40_ms() {
        // 10 counts every 8 ms is 1,250 counts a second.
        let r = made((1..=100).map(|i| (i * 8_000, rel(10, 0))).collect());
        let fast = fastest_motion(&r, &(0..r.duration_us()));
        assert!((fast - 1_250.0).abs() < 1.0, "{fast}");
        let slow = retime(
            &r,
            &(0..r.duration_us()),
            r.duration_us() * 4,
            Subdivide::None,
        )
        .unwrap();
        let now = fastest_motion(&slow.recording, &(0..slow.recording.duration_us()));
        assert!(now < 400.0, "{now}");
    }

    /// A relative script as Windows records one, with positions too, a key,
    /// and steps that don't divide evenly at any scale.
    fn to_pin() -> Recording {
        let key = |down| InputEvent::Key {
            key: crate::keys::Key::from_name("KeyE").unwrap(),
            down,
        };
        let mut events = vec![
            (0, key(true)),
            (0, InputEvent::MoveAbs { x: 5, y: 5 }),
            (40_000, left(true)),
        ];
        for i in 1..=300u64 {
            let (dx, dy) = [(3, 1), (-1, 2), (2, -3)][(i % 3) as usize];
            events.push((i * 8_000, InputEvent::MoveRel { dx, dy }));
            events.push((i * 8_000, InputEvent::MoveAbs { x: 7, y: 7 }));
        }
        events.sort_by_key(|e| e.0);
        events.push((2_500_000, left(false)));
        events.push((2_600_000, key(false)));
        made(events)
    }

    /// Where the overlay draws a path point: its start, plus the point's
    /// counts at `scale` pixels each.
    fn drawn(at: (f64, f64), scale: f64, p: &crate::amend::PathPoint) -> (i64, i64) {
        (
            (at.0 + p.x * scale).round() as i64,
            (at.1 + p.y * scale).round() as i64,
        )
    }

    #[test]
    fn pinning_puts_every_position_where_it_was_drawn() {
        let r = to_pin();
        let shown = crate::amend::path(&r, false);
        for (at, scale) in [
            ((960.0, 540.0), 1.0),
            ((-1000.4, 300.6), 1.25),
            ((3.5, 7.5), 0.5),
        ] {
            let edit = pin(&r, at, scale, Pin::Absolute).unwrap();
            let out = &edit.recording;
            assert!(!out.header.homed);
            assert_eq!(out.duration_us(), r.duration_us(), "times stay");
            assert_eq!(
                out.events[0],
                TimedEvent {
                    t: 0,
                    event: InputEvent::MoveAbs {
                        x: at.0.round() as i32,
                        y: at.1.round() as i32
                    }
                },
                "it starts where the start is shown"
            );
            assert!(
                !out.events
                    .iter()
                    .any(|e| matches!(e.event, InputEvent::MoveRel { .. })),
                "only positions move it"
            );
            let pinned = crate::amend::path(out, true);
            assert_eq!(
                pinned.len(),
                shown.len(),
                "one position for each point drawn"
            );
            for (p, q) in shown.iter().zip(&pinned) {
                assert_eq!(p.t, q.t);
                assert_eq!(
                    drawn(at, scale, p),
                    (q.x as i64, q.y as i64),
                    "at {at:?}, {scale}"
                );
            }
            for (i, e) in r.events.iter().enumerate() {
                match e.event {
                    InputEvent::MoveAbs { .. } => assert_eq!(edit.map.event(i), None),
                    InputEvent::MoveRel { .. } => {}
                    event => {
                        let to = edit.map.event(i).unwrap();
                        assert_eq!(out.events[to], TimedEvent { t: e.t, event }, "unchanged");
                    }
                }
            }
        }
    }

    #[test]
    fn pinned_positions_add_up_however_long_it_goes() {
        let steps = (1..=10_000u64)
            .map(|i| (i * 1_000, InputEvent::MoveRel { dx: 1, dy: -1 }))
            .collect();
        let r = made(steps);
        let edit = pin(&r, (100.3, 5000.0), 0.3, Pin::Absolute).unwrap();
        let last = edit
            .recording
            .events
            .iter()
            .rev()
            .find_map(|e| match e.event {
                InputEvent::MoveAbs { x, y } => Some((x, y)),
                _ => None,
            });
        assert_eq!(last, Some((3100, 2000)), "100.3 + 3000, and 5000 - 3000");
    }

    #[test]
    fn a_homed_pin_starts_at_the_corner_and_travels_to_the_start() {
        let r = to_pin();
        let shown = crate::amend::path(&r, false);
        let corner = (-1920, -200);
        let (at, scale) = ((700.4, 300.0), 1.25);
        let how = Pin::Homed {
            corner,
            counts_per_sec: 600.0,
        };
        let edit = pin(&r, at, scale, how).unwrap();
        let out = &edit.recording;
        assert!(out.header.homed);
        assert!(
            !out.events
                .iter()
                .any(|e| matches!(e.event, InputEvent::MoveAbs { .. })),
            "this system can't place the pointer"
        );
        let lead = edit.map.lead();
        assert!(lead > 0);
        assert_eq!(out.duration_us(), r.duration_us() + lead);
        // The travel: small steps, slow, and nothing pressed on the way.
        let mut pointer = (i64::from(corner.0), i64::from(corner.1));
        let mut travel = 0;
        for e in out.events.iter().take_while(|e| e.t <= lead) {
            let InputEvent::MoveRel { dx, dy } = e.event else {
                assert_eq!(e.t, lead, "{e:?}");
                continue;
            };
            assert!(dx.abs() <= SAFE_STEP as i32 && dy.abs() <= SAFE_STEP as i32);
            pointer = (pointer.0 + i64::from(dx), pointer.1 + i64::from(dy));
            travel += 1;
        }
        assert!(travel > 1);
        assert_eq!(pointer, (700, 300), "it reaches the start");
        // Then each point where it's drawn, and keys as they were, later by the travel.
        let mut pointer = (i64::from(corner.0), i64::from(corner.1));
        let mut next = shown.iter().skip(1);
        for e in &out.events {
            if let InputEvent::MoveRel { dx, dy } = e.event {
                pointer = (pointer.0 + i64::from(dx), pointer.1 + i64::from(dy));
                if e.t > lead || (e.t == lead && pointer != (700, 300)) {
                    let p = next.next().unwrap();
                    assert_eq!(e.t, p.t + lead);
                    assert_eq!(pointer, drawn(at, scale, p));
                }
            }
        }
        assert!(next.next().is_none(), "every point");
        for (i, e) in r.events.iter().enumerate() {
            if let InputEvent::Key { .. } | InputEvent::Button { .. } = e.event {
                let to = edit.map.event(i).unwrap();
                assert_eq!(
                    out.events[to],
                    TimedEvent {
                        t: e.t + lead,
                        event: e.event
                    }
                );
            }
        }
        assert_eq!(edit.map.map_start(0), lead);
    }

    #[test]
    fn pinned_scripts_play_in_absolute_mode() {
        use crate::player::resolve_mouse;
        let r = to_pin();
        let placed = pin(&r, (10.0, 10.0), 1.0, Pin::Absolute).unwrap().recording;
        let (events, homes) = resolve_mouse(&placed, MouseMode::Absolute, true).unwrap();
        assert!(!homes);
        assert_eq!(events.len(), placed.events.len());
        let how = Pin::Homed {
            corner: (0, 0),
            counts_per_sec: 600.0,
        };
        let homed = pin(&r, (10.0, 10.0), 1.0, how).unwrap().recording;
        let (events, homes) = resolve_mouse(&homed, MouseMode::Absolute, false).unwrap();
        assert!(homes);
        assert_eq!(events.len(), homed.events.len());
        let text = homed.to_jsonl().unwrap();
        assert_eq!(
            Recording::parse(&text).unwrap(),
            homed,
            "an ordinary recording"
        );
    }

    #[test]
    fn a_travel_too_slow_to_fit_is_refused() {
        let how = Pin::Homed {
            corner: (0, 0),
            counts_per_sec: 1e-9,
        };
        assert!(pin(&walk(), (500.0, 10.0), 1.0, how).is_err());
        let mut r = walk();
        r.header.homed = true;
        let crawl = Join::Travel {
            counts_per_sec: 1e-9,
        };
        assert!(trim(&r, &(505_000..1_200_000), crawl).is_err());
    }

    #[test]
    fn an_end_marker_that_still_ends_the_script_keeps_its_place_in_the_map() {
        let r = made(vec![
            (100_000, key(true)),
            (200_000, key(false)),
            (900_000, InputEvent::END_MARKER),
        ]);
        let edit = insert_time(&r, At::Before(150_000), 50_000).unwrap();
        assert_eq!(edit.map.event(2), Some(2));
        assert_eq!(
            edit.recording.events[2],
            TimedEvent {
                t: 950_000,
                event: InputEvent::END_MARKER
            }
        );
    }

    #[test]
    fn pinning_refuses_what_it_cant_do() {
        let how = Pin::Homed {
            corner: (0, 0),
            counts_per_sec: 600.0,
        };
        assert!(pin(&made(Vec::new()), (0.0, 0.0), 1.0, Pin::Absolute).is_err());
        let err = pin(&walk(), (-5.0, 10.0), 1.0, how).unwrap_err();
        assert!(format!("{err}").contains("off the screen"));
        assert!(pin(&walk(), (5.0, 10.0), 0.0, Pin::Absolute).is_err());
        assert!(pin(&walk(), (f64::NAN, 10.0), 1.0, Pin::Absolute).is_err());
    }
}
