//! Arrowheads on a script's lines, to show which way the mouse moves.
//!
//! An arrowhead belongs to a moment in the script, not to a share of its line.
//! Once placed, it stays on that point of the line through drawing, bending,
//! zooming and panning, as placing them afresh each frame makes them jerk along
//! the line. So a [`Layout`] only ever adds arrowheads where there's room, and
//! takes away those that zooming out has crowded.

use eframe::egui::{Pos2, Rect, Vec2};

/// The usual distance between arrowheads along a line, on screen.
const SPACING: f64 = 180.0;
/// Shorter stretches have no room for one.
const MIN_LEG: f64 = 28.0;
/// Movement smaller than this is hand shake or rounding, so has no direction.
const SHAKE: f32 = 4.0;
/// How far each side of an arrowhead decides which way it points.
const AIM_REACH: f32 = 10.0;
/// How far each side of a point is looked at to tell whether it's a corner.
const CORNER_REACH: f64 = 12.0;
/// The cosine of the sharpest turn that isn't a corner: 55 degrees.
const CORNER_COS: f32 = 0.57;
/// How much of the distance travelled must be progress, to count as straight.
const STRAIGHT: f32 = 0.94;
/// How far a new arrowhead slides at a time to find a clear place, and at most.
const SLIDE: f64 = 6.0;
const MAX_SLIDE: f64 = 60.0;
/// Room between arrowheads pointing the same way, and between any others.
const GAP_SAME_WAY: f32 = 70.0;
const GAP: f32 = 22.0;
/// The cosine within which two arrowheads point the same way.
const SAME_WAY: f32 = 0.8;
/// A repeat lap is this close to the one before, so needs no more arrowheads.
const SAME_PLACE: f32 = 3.0;
/// Arrowheads only go when this much closer than new ones are allowed to be, so
/// they don't flicker at the limit.
const CROWDED: f32 = 0.75;
/// Arrowheads this close, pointing the same way, have been bunched up by an edit
/// that squashed their line, so one of them goes.
const BUNCHED: f32 = GAP_SAME_WAY / 2.0;
/// The cosine within which bunched arrowheads are saying the same thing.
const BUNCHED_WAY: f32 = 0.9;
/// The size of the press, start and end marks that are kept clear.
const MARK_RADIUS: f32 = 6.0;
/// Placing carries on this far off screen, so panning doesn't show it happening.
const MARGIN: f32 = 150.0;
/// How far a zoom goes before arrowheads are added or thinned for it, so
/// scrolling to and fro doesn't blink them.
const ZOOM_STEP: f64 = 1.15;
/// Tells apart points at the same microsecond.
const TIE_US: f64 = 0.001;

/// A point on a drawn line, and when the mouse is there.
#[derive(Clone, Copy, Debug)]
pub struct Waypoint {
    pub at: Pos2,
    pub t: u64,
}

/// A stretch drawn in one style. Each starts where the one before ends.
pub struct Run {
    pub points: Vec<Waypoint>,
    pub width: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Arrow {
    pub centre: Pos2,
    /// Unit length, the way the mouse moves.
    pub direction: Vec2,
    length: f32,
    /// The run it's on.
    pub run: usize,
    /// When the mouse has passed it.
    pub t: u64,
}

impl Arrow {
    /// The tip, then the two back corners.
    pub fn triangle(&self) -> [[f32; 2]; 3] {
        let along = self.direction * (self.length / 2.0);
        let across = self.direction.rot90() * (self.length * 0.45);
        let back = self.centre - along;
        [self.centre + along, back + across, back - across].map(|p| [p.x, p.y])
    }
}

/// What a layout is being shown on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub visible: Rect,
    /// Where the path's zero is on screen, which changes as it's panned.
    pub origin: Pos2,
    pub scale: f64,
    /// Changes whenever the path or presses do.
    pub revision: u64,
}

/// What new arrowheads keep clear of.
#[derive(Default)]
pub struct Obstacles {
    pub marks: Vec<Pos2>,
    pub labels: Vec<Rect>,
}

/// What's happened since arrowheads were last placed.
struct Change {
    zoomed_out: bool,
    edited: bool,
    /// What was already in view, if that's all that's different.
    known: Option<Rect>,
}

fn head_length(width: f32) -> f32 {
    8.0 + width * 1.5
}

/// A waypoint's key, which tells it apart from others at the same microsecond.
fn key_after(last: Option<f64>, t: u64) -> f64 {
    last.map_or(t as f64, |last| (t as f64).max(last + TIE_US))
}

fn keys_of(times: &[u64]) -> Vec<f64> {
    let mut keys: Vec<f64> = Vec::with_capacity(times.len());
    for &t in times {
        keys.push(key_after(keys.last().copied(), t));
    }
    keys
}

/// The arrowheads of one surface, each kept as its moment in the script.
#[derive(Default)]
pub struct Layout {
    /// In time order.
    anchors: Vec<f64>,
    placed_for: Option<Frame>,
    /// The scale they were last added or thinned for.
    spaced_at: f64,
    /// The stroke being drawn: the scale it's at, and its arrowheads measured
    /// from where it began.
    drawn: Option<(f64, Vec<Arrow>)>,
}

impl Layout {
    /// The arrowheads to draw. While `editing`, none are added or taken away.
    pub fn update(
        &mut self,
        runs: &[Run],
        frame: Frame,
        editing: bool,
        obstacles: impl FnOnce() -> Obstacles,
    ) -> Vec<Arrow> {
        let line = Line::new(runs);
        if !editing && self.placed_for != Some(frame) {
            let before = self.placed_for;
            let zoom = frame.scale / self.spaced_at;
            let zoomed = before.is_none() || !(1.0 / ZOOM_STEP..=ZOOM_STEP).contains(&zoom);
            let zoomed_out = before.is_some() && zoomed && zoom < 1.0;
            if zoomed {
                self.spaced_at = frame.scale;
            }
            // When it's only been moved, just what has come into view needs any.
            let known = before
                .filter(|b| !zoomed && b.revision == frame.revision)
                .map(|b| {
                    let grown = (frame.scale / b.scale) as f32;
                    let area = b.visible.expand(MARGIN);
                    let map = |p: Pos2| frame.origin + (p - b.origin) * grown;
                    Rect::from_min_max(map(area.min), map(area.max))
                });
            // Only an edit can squash a line. Zooming in turns the aim a little,
            // which mustn't count as one.
            let edited = before.is_some_and(|b| b.revision != frame.revision);
            let change = Change {
                zoomed_out,
                edited,
                known,
            };
            self.settle(&line, frame.visible, change, obstacles());
            self.placed_for = Some(frame);
        }
        let shown = frame.visible.expand(AIM_REACH * 2.0);
        self.anchors
            .iter()
            .filter_map(|&key| {
                let spot = line.spot(key)?;
                if !shown.contains(spot.at) {
                    return None;
                }
                let (back, front) = line.aim(spot);
                let chord = front - back;
                let run = line.run_of(spot.segment);
                (chord.length() >= 1.0).then(|| Arrow {
                    centre: spot.at,
                    direction: chord.normalized(),
                    length: head_length(runs[run].width),
                    run,
                    t: line.times[spot.segment + 1],
                })
            })
            .collect()
    }

    fn settle(&mut self, line: &Line, visible: Rect, change: Change, obstacles: Obstacles) {
        let Change {
            zoomed_out,
            edited,
            known,
        } = change;
        if line.points.len() < 2 {
            self.anchors.clear();
            return;
        }
        let area = visible.expand(MARGIN);
        let mut room = Room::new(area, obstacles);
        // What was undone or deleted takes its arrowheads with it.
        let (first, last) = (line.keys[0], line.keys[line.keys.len() - 1]);
        self.anchors.retain(|k| (first..=last).contains(k));

        let mut legs = Vec::new();
        let mut keys = self.anchors.iter().copied().peekable();
        let mut keep = Vec::new();
        for run in 0..line.runs.len() {
            let trail = Trail::new(line, run);
            for ends in trail.corners().windows(2) {
                let (from, to) = (trail.distance[ends[0]], trail.distance[ends[1]]);
                let until = line.keys[trail.source[ends[1]]];
                let mut held: Vec<f64> = Vec::new();
                let mut thinned = false;
                while let Some(key) = keys.next_if(|k| *k <= until) {
                    let Some(spot) = line.spot(key) else {
                        continue;
                    };
                    let s = trail.along(line, key);
                    let (back, front) = line.aim(spot);
                    let (into, out) = (spot.at - back, front - spot.at);
                    let direction = (front - back).normalized();
                    let in_area = area.contains(spot.at);
                    let bunched = edited && in_area && room.bunched(spot.at, direction);
                    let squeezed = zoomed_out
                        && (to - from < MIN_LEG * f64::from(CROWDED)
                            || held.last().is_some_and(|p| s - p < SPACING / 2.0)
                            || into.normalized().dot(out.normalized()) < 0.5
                            || in_area && room.crowded(spot.at, direction));
                    if bunched || squeezed {
                        thinned = true;
                        continue;
                    }
                    if in_area {
                        room.take(spot.at, direction);
                    }
                    held.push(s);
                    keep.push(key);
                }
                // Filling in what was just thinned would look like it moved.
                if !thinned && to - from >= MIN_LEG {
                    legs.push((run, ends[0], ends[1], held));
                }
            }
            // Past the run's last corner there's only shake, which keeps what it has.
            let end = line.keys[line.runs[run].1];
            while let Some(key) = keys.next_if(|k| *k <= end) {
                keep.push(key);
            }
        }
        self.anchors = keep;

        let mut current: Option<(usize, Trail)> = None;
        for (run, first, last, held) in legs {
            if current.as_ref().is_none_or(|(r, _)| *r != run) {
                current = Some((run, Trail::new(line, run)));
            }
            let Some((_, trail)) = &current else { continue };
            let length = head_length(line.widths[run]);
            let seen = trail.visible(area, first, last);
            let bounds = (trail.distance[first], trail.distance[last]);
            for gap in gaps(bounds, &held) {
                let mut next = 0u64;
                for &(enter, leave) in &seen {
                    let start = ((enter - gap.first) / gap.step).ceil().max(0.0) as u64;
                    let mut k = start.max(next);
                    while k < gap.count {
                        let middle = gap.first + k as f64 * gap.step;
                        if middle > leave {
                            break;
                        }
                        k += 1;
                        let near = trail.distance.partition_point(|d| *d < middle);
                        if known.is_some_and(|r| r.contains(trail.at(middle, near).0)) {
                            continue;
                        }
                        let slack = (gap.step / 2.0).min(MAX_SLIDE);
                        let found = room.find(line, trail, middle, bounds, slack, length);
                        self.anchors.extend(found);
                    }
                    next = k;
                }
            }
        }
        self.anchors.sort_by(f64::total_cmp);
    }

    /// The arrowheads on a stroke that's still being drawn, which keep off the
    /// ones already `shown`.
    pub fn drawing(
        &mut self,
        points: &[Pos2],
        width: f32,
        scale: f64,
        shown: &[Arrow],
    ) -> Vec<Arrow> {
        let heads = along_stroke(points, width, shown);
        if let Some(start) = points.first() {
            let from_start = heads.iter().map(|head| Arrow {
                centre: (head.centre - *start).to_pos2(),
                ..*head
            });
            self.drawn = Some((scale, from_start.collect()));
        }
        heads
    }

    /// Drops the arrowheads of movement that's gone, as by Undo or Discard. It
    /// can't wait until they're next shown: by then a new stroke may have taken
    /// those moments, and they'd bundle up on it.
    pub fn forget_beyond(&mut self, end: Option<u64>, points: usize) {
        match end {
            Some(end) if points >= 2 => {
                let last = end as f64 + TIE_US * points as f64;
                self.anchors.retain(|key| *key <= last);
            }
            _ => self.anchors.clear(),
        }
    }

    pub fn anchors(&self) -> Vec<f64> {
        self.anchors.clone()
    }

    pub fn restore(&mut self, anchors: Vec<f64>) {
        self.anchors = anchors;
    }

    /// Follows an edit to time. An arrowhead stays the same fraction of the way
    /// between the waypoints either side of it, and goes if either did. A map of
    /// times alone isn't exact enough where waypoints share a microsecond.
    pub fn remap(&mut self, old_times: &[u64], new_times: &[u64], carried: &[Option<usize>]) {
        let (old, new) = (keys_of(old_times), keys_of(new_times));
        self.anchors = std::mem::take(&mut self.anchors)
            .into_iter()
            .filter_map(|key| {
                let after = old.partition_point(|k| *k < key);
                let before = after.checked_sub(1)?;
                let (from, to) = (
                    carried.get(before).copied()??,
                    carried.get(after).copied()??,
                );
                let f = (key - old[before]) / (old[after] - old[before]);
                (to > from).then(|| new[from] + (new[to] - new[from]) * f)
            })
            .collect();
    }

    /// Carries a pen stroke's arrowheads into the script as it's added, so they
    /// don't move on release. `stroke` is what was drawn and `added` the path
    /// from where the stroke was added, both in path coordinates.
    pub fn adopt(&mut self, stroke: &[(f64, f64)], added: &[(f64, f64, u64)]) {
        let Some((scale, heads)) = self.drawn.take() else {
            return;
        };
        let Some(&start) = stroke.first() else { return };
        // Relative to the stroke, as large coordinates lose precision.
        let on_screen = |x: f64, y: f64| {
            Pos2::new(
                ((x - start.0) * scale) as f32,
                ((y - start.1) * scale) as f32,
            )
        };
        let run = Run {
            points: added
                .iter()
                .map(|&(x, y, t)| Waypoint {
                    at: on_screen(x, y),
                    t,
                })
                .collect(),
            width: 0.0,
        };
        let line = Line::new(std::slice::from_ref(&run));
        // Recorded points are whole counts, so can be this far from what was drawn.
        let tolerance = (scale as f32).max(2.0);
        // The pen first travels to the stroke, and that part has no arrowheads.
        let Some(mut from) = line
            .points
            .iter()
            .position(|p| p.to_vec2().length() <= tolerance)
        else {
            return;
        };
        for arrow in heads {
            let mut best: Option<(usize, f32, f32)> = None;
            for i in from..line.points.len() - 1 {
                let (a, b) = (line.points[i], line.points[i + 1]);
                let (distance, f) = nearest(arrow.centre, a, b);
                let onward = (b - a).dot(arrow.direction) > 0.0;
                match best {
                    // It's been passed, and a later crossing isn't the same moment.
                    Some(_) if distance > tolerance * 2.0 => break,
                    Some((_, nearest_yet, _)) if distance >= nearest_yet => {}
                    _ if onward && distance <= tolerance * 2.0 => best = Some((i, distance, f)),
                    _ => {}
                }
            }
            if let Some((i, _, f)) = best {
                self.anchors.push(line.key_between(i, f));
                from = i;
            }
        }
        self.anchors.sort_by(f64::total_cmp);
    }
}

/// The arrowheads on a stroke as it's drawn. They're counted from where it began,
/// so none move as it grows. Only progress counts towards the next one: a slow or
/// resting hand travels a long way by shaking without getting anywhere.
fn along_stroke(points: &[Pos2], width: f32, shown: &[Arrow]) -> Vec<Arrow> {
    let mut out: Vec<Arrow> = Vec::new();
    let mut target = SPACING / 2.0;
    let mut travelled = 0.0;
    let mut from = 0;
    for i in 1..points.len() {
        let (a, b) = (points[from], points[i]);
        if (b - a).length() < SHAKE {
            continue;
        }
        let span = f64::from((b - a).length());
        while target <= travelled + span {
            let middle = a + (b - a) * ((target - travelled) / span) as f32;
            target += SPACING;
            // On the real line, rather than the one without its shake.
            let mut best = (f32::MAX, from, middle);
            for k in from..i {
                let (distance, f) = nearest(middle, points[k], points[k + 1]);
                if distance < best.0 {
                    best = (distance, k, points[k] + (points[k + 1] - points[k]) * f);
                }
            }
            let (_, k, centre) = best;
            let Some(back) = exit(centre, points[..=k].iter().rev()) else {
                continue;
            };
            // Until the line goes far enough on to say which way it points, this
            // and any later ones wait, so those showing never change.
            let Some(front) = exit(centre, points[k + 1..].iter()) else {
                return out;
            };
            if (centre - back).dot(front - centre) <= 0.0 {
                continue;
            }
            let direction = (front - back).normalized();
            let taken = shown.iter().chain(&out).any(|other| {
                let gap = if other.direction.dot(direction) > SAME_WAY {
                    GAP_SAME_WAY
                } else {
                    GAP
                };
                (other.centre - centre).length() < gap
            });
            if !taken {
                out.push(Arrow {
                    centre,
                    direction,
                    length: head_length(width),
                    run: 0,
                    t: 0,
                });
            }
        }
        travelled += span;
        from = i;
    }
    out
}

/// Where a line leaving `centre` first gets `AIM_REACH` away.
fn exit<'a>(centre: Pos2, points: impl Iterator<Item = &'a Pos2>) -> Option<Pos2> {
    let mut inside = centre;
    for &p in points {
        if (p - centre).length() >= AIM_REACH {
            // Exactly on that circle, so the aim turns smoothly as points pass it.
            let (d, f) = (p - inside, inside - centre);
            let (a, b) = (d.length_sq(), f.dot(d));
            let c = f.length_sq() - AIM_REACH * AIM_REACH;
            let along = ((-b + (b * b - a * c).max(0.0).sqrt()) / a).clamp(0.0, 1.0);
            return Some(inside + d * along);
        }
        inside = p;
    }
    None
}

/// The distance to a segment, and how far along it the nearest point is.
fn nearest(p: Pos2, a: Pos2, b: Pos2) -> (f32, f32) {
    let ab = b - a;
    let f = if ab.length_sq() > 0.0 {
        ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((a + ab * f - p).length(), f)
}

/// A moment's place on the line.
#[derive(Clone, Copy)]
struct Spot {
    segment: usize,
    at: Pos2,
}

/// All the runs as one line, by time.
struct Line {
    points: Vec<Pos2>,
    times: Vec<u64>,
    /// The times, nudged apart where they tie.
    keys: Vec<f64>,
    /// Each run's first and last point.
    runs: Vec<(usize, usize)>,
    widths: Vec<f32>,
}

impl Line {
    fn new(runs: &[Run]) -> Self {
        let total = runs.iter().map(|r| r.points.len()).sum();
        let mut line = Line {
            points: Vec::with_capacity(total),
            times: Vec::with_capacity(total),
            keys: Vec::with_capacity(total),
            runs: Vec::with_capacity(runs.len()),
            widths: runs.iter().map(|r| r.width).collect(),
        };
        for run in runs {
            let shared = usize::from(!line.points.is_empty());
            let first = line.points.len() - shared;
            for p in run.points.iter().skip(shared) {
                let key = key_after(line.keys.last().copied(), p.t);
                line.points.push(p.at);
                line.times.push(p.t);
                line.keys.push(key);
            }
            line.runs.push((first, line.points.len().saturating_sub(1)));
        }
        line
    }

    fn spot(&self, key: f64) -> Option<Spot> {
        let after = self.keys.partition_point(|k| *k < key);
        if after == 0 || after == self.keys.len() {
            return None;
        }
        let segment = after - 1;
        let (start, end) = (self.keys[segment], self.keys[after]);
        let f = ((key - start) / (end - start)) as f32;
        let at = self.points[segment] + (self.points[after] - self.points[segment]) * f;
        Some(Spot { segment, at })
    }

    fn key_between(&self, segment: usize, f: f32) -> f64 {
        let (start, end) = (self.keys[segment], self.keys[segment + 1]);
        // Never quite at either end, so it's always within one segment.
        start + (end - start) * f64::from(f.clamp(0.001, 0.999))
    }

    fn run_of(&self, segment: usize) -> usize {
        self.runs.partition_point(|r| r.1 <= segment)
    }

    /// The points either side that set which way an arrowhead points.
    fn aim(&self, spot: Spot) -> (Pos2, Pos2) {
        let (behind, ahead) = self.points.split_at(spot.segment + 1);
        (
            exit(spot.at, behind.iter().rev()).unwrap_or(self.points[0]),
            exit(spot.at, ahead.iter()).unwrap_or(self.points[self.points.len() - 1]),
        )
    }
}

/// Evenly spaced places for new arrowheads, in one empty stretch.
struct Gap {
    first: f64,
    step: f64,
    count: u64,
}

/// Where a side has room for more, around the arrowheads it already has.
fn gaps((from, to): (f64, f64), held: &[f64]) -> Vec<Gap> {
    let (Some(&head), Some(&tail)) = (held.first(), held.last()) else {
        let count = ((to - from) / SPACING).round().max(1.0);
        let step = (to - from) / count;
        return vec![Gap {
            first: from + step / 2.0,
            step,
            count: count as u64,
        }];
    };
    let beyond = |room: f64| ((room - SPACING / 2.0) / SPACING).floor().max(0.0) as u64;
    let before = beyond(head - from);
    let mut out = vec![Gap {
        first: head - before as f64 * SPACING,
        step: SPACING,
        count: before,
    }];
    for w in held.windows(2) {
        let parts = ((w[1] - w[0]) / SPACING).floor().max(1.0);
        let step = (w[1] - w[0]) / parts;
        out.push(Gap {
            first: w[0] + step,
            step,
            count: parts as u64 - 1,
        });
    }
    out.push(Gap {
        first: tail + SPACING,
        step: SPACING,
        count: beyond(to - tail),
    });
    out.retain(|g| g.count > 0);
    out
}

/// What's already on one square of the surface.
#[derive(Clone, Default)]
struct Square {
    marks: Vec<Pos2>,
    heads: Vec<(Pos2, Vec2)>,
}

/// What's taken on the surface, in squares, so only what's near a point is
/// compared with it.
struct Room {
    origin: Pos2,
    columns: usize,
    rows: usize,
    squares: Vec<Square>,
    labels: Vec<Rect>,
}

impl Room {
    fn new(area: Rect, obstacles: Obstacles) -> Self {
        let count = |span: f32| (span / GAP_SAME_WAY).max(0.0) as usize + 1;
        let (columns, rows) = (count(area.width()), count(area.height()));
        let mut room = Room {
            origin: area.min,
            columns,
            rows,
            squares: vec![Square::default(); columns * rows],
            labels: obstacles.labels,
        };
        for mark in obstacles.marks.into_iter().filter(|m| area.contains(*m)) {
            let list = &mut room.square_mut(mark).marks;
            // Repeated clicks in one place only need keeping clear once.
            if list.iter().all(|m| (*m - mark).length_sq() >= 1.0) {
                list.push(mark);
            }
        }
        room
    }

    /// The column and row holding a point. Points outside go in the edge squares.
    fn locate(&self, p: Pos2) -> (usize, usize) {
        let v = (p - self.origin) / GAP_SAME_WAY;
        (
            (v.x as usize).min(self.columns - 1),
            (v.y as usize).min(self.rows - 1),
        )
    }

    fn square_mut(&mut self, p: Pos2) -> &mut Square {
        let (column, row) = self.locate(p);
        &mut self.squares[row * self.columns + column]
    }

    /// The squares holding anything within `GAP_SAME_WAY` of a point.
    fn around(&self, p: Pos2) -> impl Iterator<Item = &Square> {
        let (column, row) = self.locate(p);
        let columns = column.saturating_sub(1)..(column + 2).min(self.columns);
        (row.saturating_sub(1)..(row + 2).min(self.rows)).flat_map(move |r| {
            self.squares[r * self.columns + columns.start..r * self.columns + columns.end].iter()
        })
    }

    fn take(&mut self, at: Pos2, direction: Vec2) {
        self.square_mut(at).heads.push((at, direction));
    }

    fn bunched(&self, at: Pos2, direction: Vec2) -> bool {
        self.around(at).flat_map(|s| &s.heads).any(|(other, way)| {
            way.dot(direction) > BUNCHED_WAY && (*other - at).length() < BUNCHED
        })
    }

    fn crowded(&self, at: Pos2, direction: Vec2) -> bool {
        self.around(at).flat_map(|s| &s.heads).any(|(other, way)| {
            let gap = if way.dot(direction) > SAME_WAY {
                GAP_SAME_WAY
            } else {
                GAP
            };
            (*other - at).length() < gap * CROWDED
        })
    }

    /// The nearest clear, straight place to `middle`, as its moment.
    fn find(
        &mut self,
        line: &Line,
        trail: &Trail,
        middle: f64,
        (from, to): (f64, f64),
        slack: f64,
        length: f32,
    ) -> Option<f64> {
        let near = trail.distance.partition_point(|d| *d < middle);
        let reach = f64::from(length) / 2.0 + 1.0;
        let clear = (MARK_RADIUS + length / 2.0).powi(2);
        let mut under_label = None;
        let mut offset = 0.0;
        while offset < slack {
            let sides = [middle + offset, middle - offset];
            'side: for &s in &sides[..if offset == 0.0 { 1 } else { 2 }] {
                if s - reach < from || s + reach > to {
                    continue;
                }
                let (at, _) = trail.at(s, near);
                let chord = trail.at(s + reach, near).0 - trail.at(s - reach, near).0;
                // On a tight bend or shake, a straight head would point off the line.
                if chord.length() < 2.0 * reach as f32 * STRAIGHT {
                    continue;
                }
                let direction = chord.normalized();
                let mut taken = false;
                for square in self.around(at) {
                    for (other, way) in &square.heads {
                        let distance = (*other - at).length_sq();
                        if distance >= GAP_SAME_WAY * GAP_SAME_WAY {
                            continue;
                        }
                        if way.dot(direction) > SAME_WAY {
                            // An earlier lap already shows this, right here.
                            if distance < SAME_PLACE * SAME_PLACE {
                                return None;
                            }
                            taken = true;
                        } else if distance < GAP * GAP {
                            taken = true;
                        }
                    }
                    if taken || square.marks.iter().any(|m| (*m - at).length_sq() < clear) {
                        continue 'side;
                    }
                }
                let half = Vec2::splat(length / 2.0);
                if self.labels.iter().any(|l| l.expand2(half).contains(at)) {
                    under_label.get_or_insert((s, at, direction));
                    continue;
                }
                self.take(at, direction);
                return Some(trail.key(line, s, near));
            }
            offset += SLIDE;
        }
        // Half a head looks broken, so it's only used where it's the side's only one.
        let (s, at, direction) = under_label.filter(|_| to - from <= SPACING * 1.5)?;
        self.take(at, direction);
        Some(trail.key(line, s, near))
    }
}

/// A run without its shake, measured by the distance along it. It decides where
/// new arrowheads go.
struct Trail {
    points: Vec<Pos2>,
    /// Each point's index in the line.
    source: Vec<usize>,
    distance: Vec<f64>,
}

impl Trail {
    fn new(line: &Line, run: usize) -> Self {
        let (first, last) = line.runs[run];
        let mut trail = Trail {
            points: vec![line.points[first]],
            source: vec![first],
            distance: vec![0.0],
        };
        for i in first + 1..=last {
            let p = line.points[i];
            let kept = trail.points[trail.points.len() - 1];
            if (p - kept).length() < SHAKE {
                continue;
            }
            // A long move keeps where it began, so heads stay exactly on it.
            let before = line.points[i - 1];
            if (p - before).length() >= SHAKE && before != kept {
                trail.push(before, i - 1);
            }
            trail.push(p, i);
        }
        trail
    }

    fn push(&mut self, p: Pos2, source: usize) {
        let last = self.points.len() - 1;
        let step = f64::from((p - self.points[last]).length());
        self.distance.push(self.distance[last] + step);
        self.points.push(p);
        self.source.push(source);
    }

    /// Where the trail is `s` along, and the segment that's on. It walks from
    /// `near`, as searching the whole line each time is slow on long recordings.
    fn at(&self, s: f64, near: usize) -> (Pos2, usize) {
        let last = self.points.len() - 1;
        let mut after = near.min(last);
        while after > 1 && self.distance[after - 1] >= s {
            after -= 1;
        }
        while after < last && self.distance[after] < s {
            after += 1;
        }
        let after = after.max(1);
        let (a, b) = (self.points[after - 1], self.points[after]);
        let (start, end) = (self.distance[after - 1], self.distance[after]);
        let f = ((s - start) / (end - start)).clamp(0.0, 1.0) as f32;
        (a + (b - a) * f, after - 1)
    }

    /// The moment of the real line's point beside `s` along the trail.
    fn key(&self, line: &Line, s: f64, near: usize) -> f64 {
        let (at, k) = self.at(s, near);
        let mut best = (f32::MAX, self.source[k], 0.0);
        for i in self.source[k]..self.source[k + 1] {
            let (distance, f) = nearest(at, line.points[i], line.points[i + 1]);
            if distance < best.0 {
                best = (distance, i, f);
            }
        }
        line.key_between(best.1, best.2)
    }

    /// How far along the trail a moment is.
    fn along(&self, line: &Line, key: f64) -> f64 {
        let after = self.source.partition_point(|&i| line.keys[i] < key);
        if after == 0 || after == self.source.len() {
            return self.distance[after.saturating_sub(1)];
        }
        let (start, end) = (
            line.keys[self.source[after - 1]],
            line.keys[self.source[after]],
        );
        let f = (key - start) / (end - start);
        self.distance[after - 1] + (self.distance[after] - self.distance[after - 1]) * f
    }

    /// The stretches of a side inside `area`, as distances along. Only these are
    /// visited, as a zoomed-in line can be vast.
    fn visible(&self, area: Rect, first: usize, last: usize) -> Vec<(f64, f64)> {
        let mut out: Vec<(f64, f64)> = Vec::new();
        for i in first..last {
            let Some((enter, leave)) = clip(area, self.points[i], self.points[i + 1]) else {
                continue;
            };
            let (start, span) = (self.distance[i], self.distance[i + 1] - self.distance[i]);
            let (enter, leave) = (start + span * enter, start + span * leave);
            match out.last_mut() {
                Some(stretch) if enter <= stretch.1 => stretch.1 = leave,
                _ => out.push((enter, leave)),
            }
        }
        out
    }

    /// The points that split the run into sides: both ends, and each corner.
    fn corners(&self) -> Vec<usize> {
        if self.points.len() < 2 {
            return Vec::new();
        }
        let last = self.points.len() - 1;
        let straight = CORNER_REACH as f32 * STRAIGHT;
        let mut corners = vec![0];
        // The sharpest point so far of the corner being passed, and its cosine.
        let mut sharpest: Option<(usize, f32)> = None;
        for i in 1..last {
            let s = self.distance[i];
            if s < CORNER_REACH || s + CORNER_REACH > self.distance[last] {
                continue;
            }
            let into = self.points[i] - self.at(s - CORNER_REACH, i).0;
            let out = self.at(s + CORNER_REACH, i).0 - self.points[i];
            // Both sides must be straight, or it's shake rather than a corner.
            if into.length() < straight || out.length() < straight {
                continue;
            }
            let cos = into.normalized().dot(out.normalized());
            if cos >= CORNER_COS {
                continue;
            }
            match sharpest {
                Some((at, best)) if s - self.distance[at] < CORNER_REACH => {
                    if cos < best {
                        sharpest = Some((i, cos));
                    }
                }
                _ => {
                    corners.extend(sharpest.map(|(at, _)| at));
                    sharpest = Some((i, cos));
                }
            }
        }
        corners.extend(sharpest.map(|(at, _)| at));
        corners.push(last);
        corners
    }
}

/// The part of a segment inside `area`, as fractions along it.
fn clip(area: Rect, a: Pos2, b: Pos2) -> Option<(f64, f64)> {
    let (mut enter, mut leave) = (0.0f64, 1.0f64);
    for (from, to, low, high) in [
        (a.x, b.x, area.left(), area.right()),
        (a.y, b.y, area.top(), area.bottom()),
    ] {
        let [from, to, low, high] = [from, to, low, high].map(f64::from);
        if from == to {
            if from < low || from > high {
                return None;
            }
            continue;
        }
        let (p, q) = ((low - from) / (to - from), (high - from) / (to - from));
        enter = enter.max(p.min(q));
        leave = leave.min(p.max(q));
    }
    (enter <= leave).then_some((enter, leave))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(points: &[(f32, f32)]) -> Run {
        Run {
            points: points
                .iter()
                .enumerate()
                .map(|(i, &(x, y))| Waypoint {
                    at: Pos2::new(x, y),
                    t: i as u64 * 1000,
                })
                .collect(),
            width: 1.5,
        }
    }

    fn frame(scale: f64, revision: u64) -> Frame {
        Frame {
            visible: Rect::from_min_max(Pos2::ZERO, Pos2::new(800.0, 600.0)),
            origin: Pos2::ZERO,
            scale,
            revision,
        }
    }

    fn show(layout: &mut Layout, runs: &[Run], frame: Frame) -> Vec<Arrow> {
        layout.update(runs, frame, false, Obstacles::default)
    }

    fn fresh(points: &[(f32, f32)]) -> Vec<Arrow> {
        show(&mut Layout::default(), &[line(points)], frame(1.0, 0))
    }

    #[test]
    fn they_point_the_way_the_mouse_moves() {
        let (a, b) = ((100.0, 100.0), (400.0, 300.0));
        let forward = Vec2::new(300.0, 200.0).normalized();
        for (points, expected) in [([a, b], forward), ([b, a], -forward)] {
            let found = fresh(&points);
            assert!(!found.is_empty());
            assert!(found.iter().all(|f| f.direction.dot(expected) > 0.999));
        }
    }

    #[test]
    fn every_side_of_a_shape_gets_one_in_its_middle() {
        let found = fresh(&[
            (100.0, 100.0),
            (220.0, 100.0),
            (220.0, 220.0),
            (100.0, 220.0),
            (100.0, 100.0),
        ]);
        let middles = [
            (160.0, 100.0),
            (220.0, 160.0),
            (160.0, 220.0),
            (100.0, 160.0),
        ];
        assert_eq!(found.len(), middles.len());
        for (a, (x, y)) in found.iter().zip(middles) {
            assert!((a.centre - Pos2::new(x, y)).length() < 0.1, "{a:?}");
        }
    }

    #[test]
    fn they_go_by_distance_not_by_event() {
        let dense: Vec<(f32, f32)> = (0..=500).map(|i| (100.0 + i as f32, 50.0)).collect();
        let few = fresh(&[(100.0, 50.0), (600.0, 50.0)]);
        assert_eq!(few.len(), fresh(&dense).len());
    }

    #[test]
    fn there_and_back_shows_both_ways() {
        let found = fresh(&[(100.0, 50.0), (300.0, 50.0), (100.0, 50.0)]);
        assert!(found.iter().any(|a| a.direction.x > 0.9));
        assert!(found.iter().any(|a| a.direction.x < -0.9));
        for (i, a) in found.iter().enumerate() {
            for b in &found[i + 1..] {
                assert!((a.centre - b.centre).length() >= GAP);
            }
        }
    }

    #[test]
    fn shake_and_standing_still_get_none() {
        let shake: Vec<(f32, f32)> = (0..2000)
            .map(|i| (50.0 + (i % 3) as f32, 50.0 + (i % 2) as f32))
            .collect();
        assert!(fresh(&shake).is_empty());
        assert!(fresh(&[(50.0, 50.0)]).is_empty());
        assert!(show(&mut Layout::default(), &[], frame(1.0, 0)).is_empty());
    }

    #[test]
    fn a_repeat_lap_adds_none() {
        let lap = [(100.0, 50.0), (500.0, 50.0)];
        let twice = [lap[0], lap[1], lap[0], lap[1]];
        let there_and_back = [lap[0], lap[1], lap[0]];
        assert_eq!(fresh(&twice).len(), fresh(&there_and_back).len());
    }

    #[test]
    fn marks_and_labels_stay_uncovered() {
        let mark = Pos2::new(200.0, 50.0);
        let label = Rect::from_min_max(Pos2::new(186.0, 34.0), Pos2::new(226.0, 49.0));
        let found = Layout::default().update(
            &[line(&[(140.0, 50.0), (260.0, 50.0)])],
            frame(1.0, 0),
            false,
            || Obstacles {
                marks: vec![mark],
                labels: vec![label],
            },
        );
        assert_eq!(found.len(), 1);
        assert!((found[0].centre - mark).length() >= MARK_RADIUS + found[0].length / 2.0);
        assert!(!label.contains(found[0].centre));
    }

    #[test]
    fn a_line_that_grows_leaves_them_where_they_were() {
        let mut before: Vec<Arrow> = Vec::new();
        for end in 20..700 {
            let now = along_stroke(&[Pos2::ZERO, Pos2::new(end as f32, 0.0)], 3.0, &[]);
            assert!(now.len() >= before.len());
            for (a, b) in before.iter().zip(&now) {
                assert!((a.centre - b.centre).length() < 0.01);
            }
            before = now;
        }
        assert!(before.len() >= 3);
    }

    #[test]
    fn a_bend_carries_them_without_sliding() {
        let mut layout = Layout::default();
        let flat: Vec<(f32, f32)> = (0..=60).map(|i| (100.0 + i as f32 * 10.0, 300.0)).collect();
        let before = show(&mut layout, &[line(&flat)], frame(1.0, 0));
        for lift in 1..120 {
            let bent: Vec<(f32, f32)> = flat
                .iter()
                .map(|&(x, y)| (x, y - lift as f32 * (1.0 - (x - 400.0).abs() / 300.0)))
                .collect();
            let now = layout.update(&[line(&bent)], frame(1.0, lift), true, Obstacles::default);
            assert_eq!(now.len(), before.len());
            for (a, b) in before.iter().zip(&now) {
                assert!((a.centre.x - b.centre.x).abs() < 0.01, "slid along");
            }
        }
    }

    #[test]
    fn zooming_in_adds_between_and_moves_none() {
        let mut layout = Layout::default();
        let at = |scale: f32| line(&[(10.0 * scale, 300.0), (260.0 * scale, 300.0)]);
        let mut before: Vec<f32> = Vec::new();
        for step in 0..=200 {
            let scale = 1.0 + step as f32 / 100.0;
            let now: Vec<f32> = show(&mut layout, &[at(scale)], frame(scale.into(), 0))
                .iter()
                .map(|a| a.centre.x / scale)
                .collect();
            for x in &before {
                assert!(
                    now.iter().any(|n| (n - x).abs() < 0.05),
                    "{x} moved at {scale}"
                );
            }
            before = now;
        }
        assert!(before.len() > 1);
    }

    #[test]
    fn scrolling_to_and_fro_doesnt_blink_them() {
        let mut layout = Layout::default();
        let at = |scale: f32| line(&[(10.0 * scale, 300.0), (360.0 * scale, 300.0)]);
        show(&mut layout, &[at(2.0)], frame(2.0, 0));
        let count = show(&mut layout, &[at(1.95)], frame(1.95, 0)).len();
        for scale in [2.1f32, 1.9, 2.05, 1.95, 2.2, 1.8] {
            let now = show(&mut layout, &[at(scale)], frame(scale.into(), 0));
            assert_eq!(now.len(), count, "at {scale}");
        }
    }

    #[test]
    fn squashing_a_line_thins_the_bunch_on_release() {
        let mut layout = Layout::default();
        let wide: Vec<(f32, f32)> = (0..=70).map(|i| (20.0 + i as f32 * 10.0, 300.0)).collect();
        assert!(show(&mut layout, &[line(&wide)], frame(1.0, 0)).len() > 2);
        let narrow: Vec<(f32, f32)> = wide.iter().map(|&(x, y)| (x * 0.15, y)).collect();
        let left = show(&mut layout, &[line(&narrow)], frame(1.0, 1));
        for pair in left.windows(2) {
            assert!((pair[0].centre - pair[1].centre).length() >= BUNCHED);
        }
    }

    #[test]
    fn only_the_visible_part_of_a_vast_line_is_worked_on() {
        let found = fresh(&[(-1e8, 300.0), (1e8, 300.0)]);
        assert!((2..10).contains(&found.len()), "{}", found.len());
    }
}
