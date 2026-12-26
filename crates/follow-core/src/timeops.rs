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
    /// A homed script first travels from the corner, as one jump gets
    /// accelerated or clamped.
    Travel { counts_per_sec: f64 },
}

impl Join {
    /// How trimming a script's start joins on. `play_speed` is the preset's
    /// Speed, which the travel is played at too.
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
}

impl Join {
    /// How much time travelling to `to` adds.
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
    /// Nothing's there any more.
    Clamp,
    /// Moved along with the end.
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

/// Where an edit moved each time and event. Times inside something cut out go
/// to where it was cut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeMap {
    stages: Vec<Stage>,
}

impl TimeMap {
    /// Where a range starting at `t` now starts. Where time was added at `t`,
    /// this is after it.
    pub fn map_start(&self, t: u64) -> u64 {
        self.stages.iter().fold(t, |t, s| s.map_start(t))
    }

    /// Where a range ending at `t` now ends. Where time was added at `t`, this
    /// is before it.
    pub fn map_end(&self, t: u64) -> u64 {
        self.stages.iter().fold(t, |t, s| s.map_end(t))
    }

    /// Where an event went, if it's still there. Movement skipped over becomes
    /// the point it starts from, or the last step of the travel across.
    pub fn event(&self, old: usize) -> Option<usize> {
        self.stages
            .iter()
            .try_fold(old, |i, s| s.events.get(i).copied().flatten())
    }

    /// Time added to travel from the corner before a trimmed start.
    pub fn lead(&self) -> u64 {
        self.stages.first().map_or(0, |s| s.lead)
    }

    /// This edit, then `next`, made on what this one gave.
    pub fn then(&self, next: &TimeMap) -> TimeMap {
        let mut stages = self.stages.clone();
        stages.extend(next.stages.iter().cloned());
        TimeMap { stages }
    }

    fn one(stage: Stage) -> TimeMap {
        TimeMap {
            stages: vec![stage],
        }
    }
}

/// A map that moves no time and keeps every event where it is.
pub fn identity_map(events: usize) -> TimeMap {
    TimeMap::one(Stage::identity(events))
}

/// A map that moves no time, with events renumbered as given.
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
            map: TimeMap::one(Stage::identity(recording.events.len())),
        }
    }
}

/// Where time is added or taken away, and so whether the events at that
/// microsecond move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// Events at this time move.
    Before(u64),
    /// Events at this time stay.
    After(u64),
}

impl At {
    /// The first time that moves.
    fn first_moved(self) -> u64 {
        match self {
            At::Before(t) => t,
            At::After(t) => t.saturating_add(1),
        }
    }
}

/// What a cut leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gap {
    /// Later events move earlier.
    Close,
    /// A wait as long as what was cut.
    Leave,
}

/// What slowing down does to movement that was continuous.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subdivide {
    None,
    /// Points every 8 ms along the same line, where gaps grew past 16 ms.
    Fill,
}

/// Keeps a range, exactly as long as the range. One ending at or past the
/// duration includes the events at the very end, and past it adds a wait.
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

/// Adds a wait. Nothing held changes, so a hold across it just lasts longer.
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

/// Moves everything from `at` on by `delta`. Going earlier only closes time
/// with nothing in it, so no two events come to share a time.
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

/// Removes a range. What was held going in is let go where it was cut, and
/// what was held coming out is pressed there, after any travel, except what
/// stayed held right through. A press let go exactly where the rest begins is
/// neither pressed nor let go, as that would be a click.
///
/// With `Join::Travel`, relative movement that was cut out is made up with a
/// slow line, so what follows stays where it was. Absolute movement always
/// jumps to the last position cut out.
pub fn cut(recording: &Recording, range: &Range<u64>, gap: Gap, join: Join) -> Result<Edit> {
    cut_many(recording, std::slice::from_ref(range), gap, join)
}

/// [`cut`] for several ranges at once, in order and apart, in one pass over
/// the script however many there are.
pub fn cut_many(
    recording: &Recording,
    ranges: &[Range<u64>],
    gap: Gap,
    join: Join,
) -> Result<Edit> {
    let duration = recording.duration_us();
    ensure!(!ranges.is_empty(), "there's nothing to cut");
    for (i, range) in ranges.iter().enumerate() {
        ensure!(range.end > range.start, "the end must be after the start");
        ensure!(range.start < duration, "that's past the end of the script");
        if let Some(next) = ranges.get(i + 1) {
            ensure!(
                range.end <= next.start,
                "the ranges must be in order and apart"
            );
        }
    }
    ensure!(
        ranges[0].start > 0 || ranges[0].end < duration,
        "that would cut the whole script"
    );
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
                timed.push((at((e.t as i64 + delta) as u64, e.event), Some(i)));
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
        // Held right through: down before, down after, and never let go between.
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
        // Leaving a gap with travel crosses it with every button up, as Rub out.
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

        // A release exactly where the rest begins, before anything's pressed or
        // scrolled there, cancels pressing it at the join.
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
            timed.push((at((e.t as i64 + delta) as u64, e.event), Some(i)));
        }
    }

    // A cut to the end closes what's left after its join; Leave adds nothing.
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

/// Makes a range `len` long, moving what follows with it. Equal times stay
/// equal and different ones different, so it's refused if the range can't
/// hold them all. What's held doesn't change.
pub fn retime(
    recording: &Recording,
    range: &Range<u64>,
    len: u64,
    subdivide: Subdivide,
) -> Result<Edit> {
    retime_many(recording, &[(range.clone(), len)], subdivide)
}

/// [`retime`] for several ranges at once, each to its own length, in order and
/// apart, in one pass over the script.
pub fn retime_many(
    recording: &Recording,
    changes: &[(Range<u64>, u64)],
    subdivide: Subdivide,
) -> Result<Edit> {
    let duration = recording.duration_us();
    ensure!(!changes.is_empty(), "there's nothing to change");
    for (i, (range, len)) in changes.iter().enumerate() {
        ensure!(range.end > range.start, "the end must be after the start");
        ensure!(range.start < duration, "that's past the end of the script");
        ensure!(*len > 0, "the new length must be more than nothing");
        if let Some((next, _)) = changes.get(i + 1) {
            ensure!(
                range.end <= next.start,
                "the ranges must be in order and apart"
            );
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
        // Events at the very end of a range that ends the script stay at its end.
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

fn shifted(e: &TimedEvent, delta: i64) -> TimedEvent {
    TimedEvent {
        t: (e.t as i64 + delta) as u64,
        event: e.event,
    }
}

/// The fastest relative movement in a range, in counts a second over any
/// 40 ms: past about 600, Windows may accelerate it.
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

/// Longest a script can be made, so times can't overflow: about 11 days.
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
    match (from, to) {
        (InputEvent::MoveRel { .. }, InputEvent::MoveRel { dx, dy }) => {
            let (dx, dy) = (i64::from(dx), i64::from(dy));
            // No more steps than counts, so none is empty.
            let parts = parts.min(dx.abs().max(dy.abs()));
            if parts <= 1 {
                return None;
            }
            let part = |total: i64, j: i64| (total as f64 * j as f64 / parts as f64).round() as i64;
            let mut sent = (0, 0);
            let steps = (1..=parts)
                .map(|j| {
                    let at = (part(dx, j), part(dy, j));
                    let step = InputEvent::MoveRel {
                        dx: (at.0 - sent.0) as i32,
                        dy: (at.1 - sent.1) as i32,
                    };
                    sent = at;
                    step
                })
                .filter(|e| *e != InputEvent::MoveRel { dx: 0, dy: 0 })
                .collect::<Vec<_>>();
            // Where the counts run out first, the last step must still be the
            // event itself, at its time.
            (steps.len() as i64 == parts).then_some(steps)
        }
        (InputEvent::MoveAbs { x: x0, y: y0 }, InputEvent::MoveAbs { x, y }) => {
            let (dx, dy) = (i64::from(x) - i64::from(x0), i64::from(y) - i64::from(y0));
            let part = |total: i64, j: i64| (total as f64 * j as f64 / parts as f64).round() as i64;
            Some(
                (1..=parts)
                    .map(|j| InputEvent::MoveAbs {
                        x: (i64::from(x0) + part(dx, j)) as i32,
                        y: (i64::from(y0) + part(dy, j)) as i32,
                    })
                    .collect(),
            )
        }
        _ => None,
    }
}

/// The recording, without end markers except one at `length` where it's
/// needed: where nothing else ends there, or only movement does, which a
/// mouse mode may drop. Also where each old event went.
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
    if events
        .last()
        .is_none_or(|e: &TimedEvent| e.t < length || e.event.is_motion())
    {
        events.push(TimedEvent {
            t: length,
            event: InputEvent::END_MARKER,
        });
    }
    // The old end marker is the new one, where it ended the script.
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

    #[test]
    fn inserting_and_closing_time_undo_each_other() {
        let r = walk();
        for at in [At::Before(505_000), At::After(500_000), At::Before(0)] {
            let wider = insert_time(&r, at, 250_000).unwrap();
            assert_eq!(wider.recording.duration_us(), r.duration_us() + 250_000);
            let back = match at {
                At::Before(t) => At::Before(t + 250_000),
                At::After(t) => At::After(t + 250_000),
            };
            let again = ripple(&wider.recording, back, -250_000).unwrap();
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
    fn cutting_with_travel_keeps_later_positions() {
        let r = walk();
        let join = Join::Travel {
            counts_per_sec: 600.0,
        };
        let edit = cut(&r, &(200_000..700_000), Gap::Close, join).unwrap();
        let total = |r: &Recording| {
            r.events
                .iter()
                .fold((0i64, 0i64), |(x, y), e| match e.event {
                    InputEvent::MoveRel { dx, dy } => (x + i64::from(dx), y + i64::from(dy)),
                    _ => (x, y),
                })
        };
        assert_eq!(total(&edit.recording), total(&r));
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
        let net = |r: &Recording| {
            r.events
                .iter()
                .fold((0i64, 0i64), |(x, y), e| match e.event {
                    InputEvent::MoveRel { dx, dy } => (x + i64::from(dx), y + i64::from(dy)),
                    _ => (x, y),
                })
        };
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
        let both = a.map.then(&b.map);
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
                        let mut was = Vec::new();
                        r.events[..k].iter().for_each(|e| track(&mut was, e.event));
                        let mut now = Vec::new();
                        out.events[..to]
                            .iter()
                            .for_each(|e| track(&mut now, e.event));
                        was.sort_by_key(|e| format!("{e:?}"));
                        now.sort_by_key(|e| format!("{e:?}"));
                        assert_eq!(
                            now, was,
                            "{a}..{b} {gap:?} {join:?}: {:?} became {:?}",
                            r.events, out.events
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
            let back = match at {
                At::Before(t) => At::Before(t + wait),
                At::After(t) => At::After(t + wait),
            };
            let again = ripple(&wider.recording, back, -(wait as i64)).unwrap();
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
                .chunks_exact(2)
                .map(|c| c[0]..c[1])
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
                    let mut was = Vec::new();
                    r.events[..k].iter().for_each(|e| track(&mut was, e.event));
                    let mut now = Vec::new();
                    out.events[..to]
                        .iter()
                        .for_each(|e| track(&mut now, e.event));
                    was.sort_by_key(|e| format!("{e:?}"));
                    now.sort_by_key(|e| format!("{e:?}"));
                    assert_eq!(
                        now, was,
                        "{ranges:?} {gap:?}: {:?} became {:?}",
                        r.events, out.events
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
                .chunks_exact(2)
                .map(|c| (c[0]..c[1], 1 + g.next(3 * (c[1] - c[0]))))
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
}
