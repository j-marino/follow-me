//! What's worked out from the script and kept until it changes, as a long
//! recording is too much to go through every frame. Each is kept with the
//! [`AmendView::revision`] it was made for, which every change to the path or
//! presses moves on.

use super::*;
use std::cell::Cell;
use std::rc::Rc;

/// Checks every answer against one worked out afresh, in debug tests.
const CHECK: bool = cfg!(all(test, debug_assertions));

/// A segment whose box spans more cells than this is looked at every time
/// rather than filed under each.
const LONG_CELLS: usize = 64;
const MOST_CELLS_A_SIDE: usize = 512;

/// Where the path was last looked for, and what was found.
#[derive(Clone, Copy, PartialEq)]
struct HitKey {
    revision: u64,
    pos: Pos2,
    anchor: Pos2,
    centre: (f64, f64),
    scale: f64,
    on_overlay: bool,
}

type Bounds = Option<((f64, f64), (f64, f64))>;
type PathHit = Option<(usize, Option<f64>)>;
/// Something worked out, with the revision it's for.
type Kept<T> = RefCell<Option<(u64, T)>>;
/// Positions by time.
type Places = Rc<[(u64, (f64, f64))]>;

#[derive(Default)]
pub(super) struct Caches {
    /// Whether the script is the saved one. Also reset when that changes.
    same_as_saved: Cell<Option<(u64, bool)>>,
    strokes: Kept<Rc<[Range<u64>]>>,
    grid: Kept<Rc<Grid>>,
    /// The revision a search was last made in without the grid.
    searched: Cell<Option<u64>>,
    hit: Cell<Option<(HitKey, PathHit)>>,
    bounds: RefCell<Option<(u64, Selection, Bounds)>>,
    /// Where the path is at each press and release, by time.
    places: Kept<Places>,
}

impl Caches {
    /// After the saved script changes, which doesn't move the revision on.
    pub(super) fn saved_changed(&self) {
        self.same_as_saved.set(None);
    }
}

/// The path's segments filed by the square cells of world space they cross.
pub(super) struct Grid {
    origin: (f64, f64),
    cell: f64,
    side: usize,
    /// Where each cell's segments begin in `items`, and one past the last.
    starts: Vec<u32>,
    items: Vec<u32>,
    long: Vec<u32>,
}

impl Grid {
    fn new(points: &[PathPoint]) -> Grid {
        let segments = points.len().saturating_sub(1);
        let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
        for p in points {
            lo = (lo.0.min(p.x), lo.1.min(p.y));
            hi = (hi.0.max(p.x), hi.1.max(p.y));
        }
        let side = (((segments / 2) as f64).sqrt() as usize).clamp(1, MOST_CELLS_A_SIDE);
        let span = (hi.0 - lo.0).max(hi.1 - lo.1);
        let cell = if span.is_finite() && span > 0.0 {
            span / side as f64
        } else {
            1.0
        };
        let mut grid = Grid {
            origin: if segments > 0 { lo } else { (0.0, 0.0) },
            cell,
            side,
            starts: vec![0; side * side + 1],
            items: Vec::new(),
            long: Vec::new(),
        };
        let cells_of = |g: &Grid, w: &[PathPoint]| {
            let xs = g.span(w[0].x.min(w[1].x), w[0].x.max(w[1].x), g.origin.0);
            let ys = g.span(w[0].y.min(w[1].y), w[0].y.max(w[1].y), g.origin.1);
            (xs, ys)
        };
        // Counted first, so each cell's list is one stretch of `items`.
        let mut counts = vec![0u32; side * side];
        for (i, w) in points.windows(2).enumerate() {
            let (xs, ys) = cells_of(&grid, w);
            if xs.len() * ys.len() > LONG_CELLS {
                grid.long.push(i as u32);
                continue;
            }
            for y in ys {
                for x in xs.clone() {
                    counts[y * side + x] += 1;
                }
            }
        }
        let mut total = 0u32;
        for (start, count) in grid.starts.iter_mut().zip(&counts) {
            *start = total;
            total += count;
        }
        grid.starts[side * side] = total;
        let mut next = grid.starts[..side * side].to_vec();
        grid.items = vec![0; total as usize];
        for (i, w) in points.windows(2).enumerate() {
            let (xs, ys) = cells_of(&grid, w);
            if xs.len() * ys.len() > LONG_CELLS {
                continue;
            }
            for y in ys {
                for x in xs.clone() {
                    let at = &mut next[y * side + x];
                    grid.items[*at as usize] = i as u32;
                    *at += 1;
                }
            }
        }
        grid
    }

    /// The cells from `lo` to `hi` along one axis. Clamped, so anything off the
    /// grid's edge goes in its edge cells.
    fn span(&self, lo: f64, hi: f64, origin: f64) -> Range<usize> {
        // Truncating what's been kept from below zero floors it, without the
        // call to `floor` that x86-64 without SSE4.1 makes.
        let at = |v: f64| (((v - origin) / self.cell).max(0.0) as usize).min(self.side - 1);
        at(lo)..at(hi) + 1
    }

    /// Every segment whose box comes within `r` of a point, in order, and some
    /// that don't. None where that's most of them anyway.
    fn near(&self, (x, y): (f64, f64), r: f64) -> Option<Vec<usize>> {
        let xs = self.span(x - r, x + r, self.origin.0);
        let ys = self.span(y - r, y + r, self.origin.1);
        if xs.len() * ys.len() > (self.side * self.side / 4).max(16) {
            return None;
        }
        let mut out: Vec<usize> = self.long.iter().map(|&i| i as usize).collect();
        for y in ys {
            for x in xs.clone() {
                let cell = y * self.side + x;
                let (from, to) = (self.starts[cell] as usize, self.starts[cell + 1] as usize);
                out.extend(self.items[from..to].iter().map(|&i| i as usize));
            }
        }
        out.sort_unstable();
        out.dedup();
        Some(out)
    }
}

impl AmendView {
    pub(super) fn same_as_saved(&self) -> bool {
        if let Some((revision, same)) = self.caches.same_as_saved.get() {
            if revision == self.revision {
                if CHECK {
                    assert_eq!(same, self.recording == self.saved, "stale");
                }
                return same;
            }
        }
        let same = self.recording == self.saved;
        self.caches.same_as_saved.set(Some((self.revision, same)));
        same
    }

    /// The strokes of [`selection::strokes`], in order.
    pub(super) fn strokes(&self) -> Rc<[Range<u64>]> {
        let mut cached = self.caches.strokes.borrow_mut();
        if let Some((revision, strokes)) = cached.as_ref() {
            if *revision == self.revision {
                if CHECK {
                    let fresh = selection::strokes(&self.recording, &self.points);
                    assert_eq!(**strokes, fresh[..], "stale");
                }
                return strokes.clone();
            }
        }
        let strokes: Rc<[Range<u64>]> = selection::strokes(&self.recording, &self.points).into();
        *cached = Some((self.revision, strokes.clone()));
        strokes
    }

    /// The grid for what's shown, once it's been searched more than once: it
    /// takes several searches' time to make, and an edit's often followed by
    /// one search and then another edit.
    fn grid(&self) -> Option<Rc<Grid>> {
        let mut cached = self.caches.grid.borrow_mut();
        match cached.as_ref() {
            Some((revision, grid)) if *revision == self.revision => Some(grid.clone()),
            _ if self.caches.searched.get() != Some(self.revision) => {
                self.caches.searched.set(Some(self.revision));
                None
            }
            _ => {
                let grid = Rc::new(Grid::new(&self.points));
                *cached = Some((self.revision, grid.clone()));
                Some(grid)
            }
        }
    }

    /// The segments within `px` of a screen position, in order, as
    /// [`nearest`] measures on screen. Segment `i` runs from point `i`.
    pub(super) fn segments_near(&self, view: &View, pos: Pos2, px: f32) -> Vec<usize> {
        let screen = |i: usize| view.to_screen(self.points[i].x, self.points[i].y);
        let near = |&i: &usize| nearest(pos, screen(i), screen(i + 1)).0 <= px;
        let segments = self.points.len().saturating_sub(1);
        // With room for rounding to f32 on screen, so nothing near is missed.
        let r = f64::from(px + 1.0) / view.scale * 1.01;
        let (x, y) = view.to_world(pos);
        let found = match self.grid().and_then(|g| g.near((x, y), r)) {
            Some(candidates) => candidates.into_iter().filter(near).collect(),
            None => {
                // Boxes first, which rules most out without the square root.
                let boxed = |&i: &usize| {
                    let (a, b) = (&self.points[i], &self.points[i + 1]);
                    a.x.min(b.x) <= x + r
                        && a.x.max(b.x) >= x - r
                        && a.y.min(b.y) <= y + r
                        && a.y.max(b.y) >= y - r
                };
                (0..segments).filter(boxed).filter(near).collect()
            }
        };
        if CHECK {
            let every: Vec<usize> = (0..segments).filter(near).collect();
            assert_eq!(found, every, "the grid missed some");
        }
        found
    }

    /// The path point or segment at a screen position.
    pub(super) fn path_hit(&self, view: &View, pos: Pos2) -> PathHit {
        let key = HitKey {
            revision: self.revision,
            pos,
            anchor: view.anchor,
            centre: view.centre,
            scale: view.scale,
            on_overlay: view.on_overlay,
        };
        if let Some((at, hit)) = self.caches.hit.get() {
            if at == key {
                if CHECK {
                    assert_eq!(hit, self.path_hit_afresh(view, pos), "stale");
                }
                return hit;
            }
        }
        let hit = self.path_hit_afresh(view, pos);
        self.caches.hit.set(Some((key, hit)));
        hit
    }

    fn path_hit_afresh(&self, view: &View, pos: Pos2) -> PathHit {
        let screen = |i: usize| view.to_screen(self.points[i].x, self.points[i].y);
        let mut best: Option<(usize, f32, f32)> = None;
        for i in self.segments_near(view, pos, GRAB_PX) {
            let (d, f) = nearest(pos, screen(i), screen(i + 1));
            if best.is_none_or(|(_, bd, _)| d < bd) {
                best = Some((i, d, f));
            }
        }
        let (segment, _, f) = best?;
        let (a, b) = (screen(segment), screen(segment + 1));
        // Close to an existing point: use it. Otherwise a new one is needed.
        if (a - pos).length() <= GRAB_PX && segment > 0 {
            Some((segment, None))
        } else if (b - pos).length() <= GRAB_PX {
            Some((segment + 1, None))
        } else {
            Some((segment, Some(f64::from(f))))
        }
    }

    /// Where the path is at `t`, as [`exact_position_at`] says, looked up for
    /// the times of presses and releases.
    pub(super) fn press_place(&self, t: u64) -> (f64, f64) {
        let places = {
            let mut cached = self.caches.places.borrow_mut();
            match cached.as_ref() {
                Some((revision, places)) if *revision == self.revision => places.clone(),
                _ => {
                    let mut times: Vec<u64> = self
                        .presses
                        .iter()
                        .flat_map(|p| [p.down_t, p.up_t])
                        .collect();
                    times.sort_unstable();
                    times.dedup();
                    let places: Places = times
                        .into_iter()
                        .map(|t| (t, exact_position_at(&self.points, t)))
                        .collect();
                    *cached = Some((self.revision, places.clone()));
                    places
                }
            }
        };
        let place = match places.binary_search_by_key(&t, |(t, _)| *t) {
            Ok(i) => places[i].1,
            Err(_) => exact_position_at(&self.points, t),
        };
        if CHECK {
            assert_eq!(place, exact_position_at(&self.points, t), "stale");
        }
        place
    }

    /// The selection's box in path coordinates, from [`transform::bounds`].
    pub(super) fn selection_bounds(&self) -> Bounds {
        let fresh =
            || transform::bounds(&self.points, &self.selection, self.recording.duration_us());
        let mut cached = self.caches.bounds.borrow_mut();
        if let Some((revision, selection, bounds)) = cached.as_ref() {
            if *revision == self.revision && *selection == self.selection {
                if CHECK {
                    assert_eq!(*bounds, fresh(), "stale");
                }
                return *bounds;
            }
        }
        let bounds = fresh();
        *cached = Some((self.revision, self.selection.clone(), bounds));
        bounds
    }
}
