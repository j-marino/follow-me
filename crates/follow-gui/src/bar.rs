//! The playback bar under the Editor's canvas: a ruler, the trim handles, where
//! the mouse moves, and a row for each key and button.
//!
//! It only knows times and pixels. What a drag does to the script is the
//! editor's, in amend_view/timeline.rs.

use crate::theme;
use eframe::egui::{
    emath::GuiRounding, Align2, Color32, FontId, Mesh, Pos2, Rect, Shape, Stroke, Ui,
};
use follow_core::amend::{Input, PathPoint, Press};
use follow_core::event::InputEvent;
use follow_core::recording::Recording;
use std::collections::BTreeMap;
use std::ops::Range;

pub const LABEL_WIDTH: f32 = 110.0;
pub const ROW_HEIGHT: f32 = 16.0;
/// Room after the end, so its handle can be grabbed.
pub const END_ROOM: f32 = 8.0;
const RULER: f32 = 16.0;
const RANGE: f32 = 12.0;
const MOTION: f32 = 12.0;
const THUMB: f32 = 5.0;
const HANDLE_GRAB_PX: f32 = 8.0;
const EDGE_GRAB_PX: f32 = 5.0;
const SNAP_PX: f64 = 6.0;
const MAX_ROWS: usize = 8;
const MIN_ROWS: usize = 2;
/// The closest zoom: 1 ms in 10 pixels.
const CLOSEST_US_PER_PX: f64 = 100.0;
/// A longer gap than this is the mouse stopping and starting again.
const STILL_US: u64 = 32_000;
/// Panning while a drag is held past an edge, as a share of how far past.
const EDGE_PAN: f64 = 0.15;

const WHEEL: Color32 = Color32::from_rgb(210, 170, 80);
const MOVING: Color32 = Color32::from_rgb(110, 180, 120);
pub const TRIM: Color32 = Color32::from_rgb(230, 120, 60);

pub struct Row {
    pub input: Input,
    label: String,
    /// By time, not overlapping.
    pub presses: Vec<Press>,
}

/// What's on the bar, worked out when the script changes rather than each frame.
#[derive(Default)]
pub struct Lanes {
    pub rows: Vec<Row>,
    moves: Vec<u64>,
    wheels: Vec<u64>,
}

impl Lanes {
    pub fn new(recording: &Recording, points: &[PathPoint], presses: &[Press]) -> Self {
        let mut rows: BTreeMap<String, Row> = BTreeMap::new();
        for press in presses {
            let label = press.input.to_string();
            rows.entry(label.clone())
                .or_insert(Row {
                    input: press.input,
                    label,
                    presses: Vec::new(),
                })
                .presses
                .push(*press);
        }
        let moves = points
            .iter()
            .filter(|p| p.event.is_some())
            .map(|p| p.t)
            .collect();
        let wheels = recording
            .events
            .iter()
            .filter(|e| matches!(e.event, InputEvent::Wheel { .. }) && !e.event.is_end_marker())
            .map(|e| e.t)
            .collect();
        let rows: Vec<Row> = rows.into_values().collect();
        debug_assert!(rows
            .iter()
            .all(|row| row.presses.windows(2).all(|w| w[0].up_t <= w[1].down_t)));
        Lanes {
            rows,
            moves,
            wheels,
        }
    }

    /// What a drag can snap to, in order, apart from `except`.
    pub fn targets(&self, playhead: u64, duration: u64, except: Option<u64>) -> Vec<u64> {
        let mut all = vec![0, playhead, duration];
        for press in self.rows.iter().flat_map(|row| &row.presses) {
            all.extend([press.down_t, press.up_t]);
        }
        if let (Some(&first), Some(&last)) = (self.moves.first(), self.moves.last()) {
            all.extend([first, last]);
        }
        for pair in self.moves.windows(2) {
            if pair[1] - pair[0] > STILL_US {
                all.extend([pair[0], pair[1]]);
            }
        }
        all.retain(|t| Some(*t) != except);
        all.sort_unstable();
        all.dedup();
        all
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Start,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Time,
    Trim(Side),
    /// One end of a row's nth press.
    End {
        row: usize,
        nth: usize,
        down: bool,
    },
    /// A press's middle, which selects it.
    Press {
        row: usize,
        nth: usize,
    },
    Thumb,
    Nothing,
}

pub struct Show {
    pub duration: u64,
    pub playhead: u64,
    pub selected: Option<(Input, usize)>,
    /// What a trim under way would keep.
    pub kept: Option<Range<i64>>,
    pub can_trim: bool,
    pub selection: Vec<Range<u64>>,
    pub splits: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub rect: Rect,
    /// Where time is: right of the labels.
    pub area: Rect,
    shown_rows: usize,
}

impl Geometry {
    pub fn new(rect: Rect, shown_rows: usize) -> Self {
        let area = Rect::from_min_max(
            Pos2::new(rect.left() + LABEL_WIDTH, rect.top()),
            Pos2::new(rect.right() - END_ROOM, rect.bottom()),
        );
        Geometry {
            rect,
            area,
            shown_rows,
        }
    }

    fn range_top(&self) -> f32 {
        self.rect.top() + RULER
    }

    fn motion_top(&self) -> f32 {
        self.range_top() + RANGE
    }

    fn rows_top(&self) -> f32 {
        self.motion_top() + MOTION
    }

    fn rows_bottom(&self) -> f32 {
        self.rows_top() + ROW_HEIGHT * self.shown_rows as f32
    }

    pub fn on_ruler(&self, pos: Pos2) -> bool {
        self.rect.contains(pos) && pos.y < self.range_top()
    }

    /// The strip under the ruler, where the trim handles and splits are.
    pub fn on_strip(&self, pos: Pos2) -> bool {
        self.rect.contains(pos) && (self.range_top()..self.motion_top()).contains(&pos.y)
    }

    pub fn on_rows(&self, pos: Pos2) -> bool {
        self.rect.contains(pos) && (self.rows_top()..self.rows_bottom()).contains(&pos.y)
    }

    fn width(&self) -> f64 {
        f64::from(self.area.width().max(1.0))
    }
}

/// The bar's zoom and scroll, which only zoom, Fit and panning change.
pub struct Bar {
    /// The time at the left edge. It's negative where a trim has left room to
    /// drag back out into.
    start: i64,
    span: u64,
    first_row: usize,
    shown_rows: usize,
    pub snap: bool,
}

impl Bar {
    pub fn new() -> Self {
        Bar {
            start: 0,
            span: 0,
            first_row: 0,
            shown_rows: MIN_ROWS,
            snap: true,
        }
    }

    pub fn fit(&mut self, duration: u64) {
        self.start = 0;
        self.span = duration;
    }

    pub fn shows_all(&self, duration: u64) -> bool {
        self.start <= 0 && self.start.saturating_add(self.span as i64) >= duration as i64
    }

    pub fn begin(&mut self, duration: u64) {
        if self.span == 0 {
            self.fit(duration);
        }
    }

    /// Moves with what's shown, as when a trim moves everything earlier.
    pub fn shift(&mut self, by: i64) {
        self.start = self.start.saturating_add(by);
    }

    /// How many rows fit in `room`, and so the bar's height.
    pub fn layout(&mut self, rows: usize, room: f32) -> f32 {
        let fit = ((room - RULER - RANGE - MOTION - THUMB) / ROW_HEIGHT).max(0.0) as usize;
        self.shown_rows = rows.min(fit.clamp(MIN_ROWS, MAX_ROWS)).max(1);
        self.first_row = self.first_row.min(rows.saturating_sub(self.shown_rows));
        RULER + RANGE + MOTION + ROW_HEIGHT * self.shown_rows as f32 + THUMB
    }

    pub fn geometry(&self, rect: Rect) -> Geometry {
        Geometry::new(rect, self.shown_rows)
    }

    pub fn scroll_rows(&mut self, rows: usize, by: i64) {
        let most = rows.saturating_sub(self.shown_rows) as i64;
        self.first_row = (self.first_row as i64 + by).clamp(0, most) as usize;
    }

    pub fn reveal_row(&mut self, row: usize) {
        self.first_row = self
            .first_row
            .min(row)
            .max((row + 1).saturating_sub(self.shown_rows));
    }

    fn span(&self) -> f64 {
        self.span.max(1) as f64
    }

    pub fn us_per_px(&self, g: &Geometry) -> f64 {
        self.span() / g.width()
    }

    pub fn x_at(&self, g: &Geometry, t: i64) -> f32 {
        let into = (t as f64 - self.start as f64) / self.us_per_px(g);
        // Kept near the bar, as huge coordinates lose precision when painted.
        g.area.left() + into.clamp(-1e5, 1e5) as f32
    }

    pub fn time_at(&self, g: &Geometry, x: f32) -> i64 {
        let into = f64::from(x - g.area.left()) * self.us_per_px(g);
        self.start.saturating_add(into.round() as i64)
    }

    /// `factor` over 1 zooms in, keeping time `about` where it is.
    pub fn zoom(&mut self, g: &Geometry, factor: f64, about: i64, duration: u64) {
        let before = self.span();
        let closest = (g.width() * CLOSEST_US_PER_PX).min(duration.max(1) as f64);
        let furthest = (duration as f64)
            .max(closest)
            .max(before.min(duration as f64));
        let span = (before / factor).clamp(closest, furthest);
        let share = ((about as f64 - self.start as f64) / before).clamp(0.0, 1.0);
        let start = about as f64 - share * span;
        self.span = span.round() as u64;
        self.start = start.round() as i64;
        if self.span >= duration {
            self.start = self
                .start
                .clamp(0.min(duration as i64 - self.span as i64), 0);
        }
    }

    /// Pans by `us`, as far as there's something to see.
    pub fn pan(&mut self, us: i64, duration: u64) {
        let low = self.start.min(0);
        let high = self.start.max(duration as i64 - self.span as i64);
        self.start = self.start.saturating_add(us).clamp(low, high.max(low));
    }

    /// Pans while a drag is held past either edge. Returns whether it did.
    pub fn pan_at_edge(&mut self, g: &Geometry, x: f32, duration: u64) -> bool {
        let past = if x > g.rect.right() {
            x - g.rect.right()
        } else if x < g.area.left() {
            x - g.area.left()
        } else {
            return false;
        };
        let before = self.start;
        self.pan(
            (f64::from(past) * EDGE_PAN * self.us_per_px(g)) as i64,
            duration,
        );
        self.start != before
    }

    pub fn thumb_to(&mut self, g: &Geometry, x: f32, duration: u64) {
        let middle = f64::from(x - g.area.left()) / g.width() * duration as f64;
        let start = (middle - self.span() / 2.0) as i64;
        self.pan(start.saturating_sub(self.start), duration);
    }

    /// Turns the page when the playhead leaves what's shown.
    pub fn follow(&mut self, t: u64) {
        let t = t as i64;
        if t < self.start || t > self.start.saturating_add(self.span as i64) {
            self.start = t;
        }
    }

    pub fn snapped(&self, g: &Geometry, t: i64, targets: &[u64]) -> i64 {
        if !self.snap {
            return t;
        }
        let after = targets.partition_point(|&target| (target as i64) < t);
        let near = (SNAP_PX * self.us_per_px(g)) as u64;
        targets[after.saturating_sub(1)..(after + 1).min(targets.len())]
            .iter()
            .map(|&target| target as i64)
            .filter(|target| target.abs_diff(t) <= near)
            .min_by_key(|target| target.abs_diff(t))
            .unwrap_or(t)
    }

    pub fn hit(&self, g: &Geometry, lanes: &Lanes, show: &Show, pos: Pos2) -> Hit {
        if !g.rect.contains(pos) {
            return Hit::Nothing;
        }
        if pos.y >= g.rows_bottom() {
            return if self.shows_all(show.duration) {
                Hit::Nothing
            } else {
                Hit::Thumb
            };
        }
        if show.can_trim && (g.range_top()..g.motion_top()).contains(&pos.y) {
            let ends = [(Side::End, show.duration as i64), (Side::Start, 0)];
            let nearest = ends
                .map(|(side, t)| (side, (self.x_at(g, t) - pos.x).abs()))
                .into_iter()
                .filter(|(_, off)| *off <= HANDLE_GRAB_PX)
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((side, _)) = nearest {
                return Hit::Trim(side);
            }
        }
        if pos.y >= g.rows_top() {
            let row = self.first_row + ((pos.y - g.rows_top()) / ROW_HEIGHT) as usize;
            if let Some(hit) = lanes
                .rows
                .get(row)
                .and_then(|r| self.press_hit(g, r, row, pos.x))
            {
                return hit;
            }
        }
        if pos.x < g.area.left() {
            Hit::Nothing
        } else {
            Hit::Time
        }
    }

    fn press_hit(&self, g: &Geometry, row: &Row, index: usize, x: f32) -> Option<Hit> {
        let from = self.time_at(g, x - EDGE_GRAB_PX - 3.0);
        let to = self.time_at(g, x + EDGE_GRAB_PX);
        let first = row.presses.partition_point(|p| (p.up_t as i64) < from);
        let mut best: Option<(f32, Hit)> = None;
        let mut body = None;
        for (nth, press) in row.presses.iter().enumerate().skip(first) {
            if press.down_t as i64 > to {
                break;
            }
            let (left, right) = self.bar_of(g, press);
            // Each end keeps to its own half of a short bar.
            let down = x <= (left + right) / 2.0;
            let end = if down { left } else { right };
            if (down || press.up.is_some()) && (x - end).abs() <= EDGE_GRAB_PX {
                let hit = Hit::End {
                    row: index,
                    nth,
                    down,
                };
                if best.is_none_or(|(off, _)| (x - end).abs() < off) {
                    best = Some(((x - end).abs(), hit));
                }
            } else if (left..=right).contains(&x) {
                body = Some(Hit::Press { row: index, nth });
            }
        }
        best.map(|(_, hit)| hit).or(body)
    }

    fn bar_of(&self, g: &Geometry, press: &Press) -> (f32, f32) {
        let left = self.x_at(g, press.down_t as i64);
        (left, self.x_at(g, press.up_t as i64).max(left + 3.0))
    }

    pub fn paint(&self, ui: &Ui, g: &Geometry, lanes: &Lanes, show: &Show, colours: Colours) {
        let visuals = ui.visuals();
        let painter = ui.painter_at(g.rect);
        let timed = ui.painter_at(Rect::from_min_max(
            Pos2::new(g.area.left(), g.rect.top()),
            g.rect.max,
        ));
        let text = FontId::proportional(11.0);
        let weak = visuals.weak_text_color();
        let label = |top: f32, height: f32, words: &str, colour: Color32| {
            let cell = Rect::from_min_max(
                Pos2::new(g.rect.left(), top),
                Pos2::new(g.area.left() - 4.0, top + height),
            );
            ui.painter_at(cell.intersect(g.rect)).text(
                cell.left_center(),
                Align2::LEFT_CENTER,
                words,
                text.clone(),
                colour,
            );
        };

        self.paint_ruler(&timed, g, &text, weak, visuals.faint_bg_color);
        timed.rect_filled(
            Rect::from_x_y_ranges(
                self.x_at(g, 0)..=self.x_at(g, show.duration as i64),
                g.range_top() + 3.0..=g.motion_top() - 3.0,
            ),
            2.0,
            visuals.widgets.inactive.bg_fill,
        );

        label(g.motion_top(), MOTION, "Mouse motion", weak);
        let (top, bottom) = (g.motion_top() + 1.0, g.rows_top() - 1.0);
        self.ticks(&timed, g, &lanes.moves, (top, bottom), MOVING);
        self.ticks(&timed, g, &lanes.wheels, (top, bottom), WHEEL);

        if lanes.rows.is_empty() {
            label(g.rows_top(), ROW_HEIGHT, "No presses", weak);
        }
        let shown = lanes.rows.iter().skip(self.first_row).take(g.shown_rows);
        for (i, row) in shown.enumerate() {
            let top = g.rows_top() + ROW_HEIGHT * i as f32;
            label(top, ROW_HEIGHT, &row.label, visuals.text_color());
            let from = self.time_at(g, g.area.left() - 4.0);
            let to = self.time_at(g, g.rect.right());
            let first = row.presses.partition_point(|p| (p.up_t as i64) < from);
            let mut covered = f32::MIN;
            for (nth, press) in row.presses.iter().enumerate().skip(first) {
                if press.down_t as i64 > to {
                    break;
                }
                let selected = show.selected == Some((row.input, nth));
                let (left, right) = self.bar_of(g, press);
                // Thousands in a few pixels are one bar's worth of drawing.
                if !selected && right <= covered {
                    continue;
                }
                covered = right;
                timed.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(left, top + 2.0),
                        Pos2::new(right, top + ROW_HEIGHT - 2.0),
                    ),
                    2.0,
                    if selected {
                        colours.selected
                    } else {
                        colours.press
                    },
                );
            }
        }
        let hidden = lanes.rows.len().saturating_sub(g.shown_rows);
        if hidden > 0 {
            let track = g.rows_bottom() - g.rows_top();
            let length = track * g.shown_rows as f32 / lanes.rows.len() as f32;
            let top = g.rows_top() + (track - length) * self.first_row as f32 / hidden as f32;
            let x = g.rect.right();
            painter.rect_filled(
                Rect::from_x_y_ranges(x - 3.0..=x, top..=top + length),
                1.5,
                weak,
            );
        }

        for r in &show.selection {
            let (from, to) = (self.x_at(g, r.start as i64), self.x_at(g, r.end as i64));
            if to < g.area.left() || from > g.rect.right() {
                continue;
            }
            timed.rect_filled(
                Rect::from_x_y_ranges(from..=to.max(from + 1.0), g.range_top()..=g.rows_bottom()),
                0.0,
                colours.selected.gamma_multiply(0.25),
            );
        }
        for &t in &show.splits {
            let x = self.x_at(g, t as i64);
            if !(g.area.left()..=g.rect.right()).contains(&x) {
                continue;
            }
            let mut y = g.range_top();
            while y < g.rows_bottom() {
                let to = (y + 4.0).min(g.rows_bottom());
                timed.line_segment(
                    [Pos2::new(x, y), Pos2::new(x, to)],
                    Stroke::new(1.5_f32, colours.selected),
                );
                y += 7.0;
            }
        }
        if let Some(kept) = &show.kept {
            let (from, to) = (self.x_at(g, kept.start), self.x_at(g, kept.end));
            let shade = Color32::from_black_alpha(110);
            let ys = g.range_top()..=g.rows_bottom();
            timed.rect_filled(
                Rect::from_x_y_ranges(g.area.left()..=from.max(g.area.left()), ys.clone()),
                0.0,
                shade,
            );
            timed.rect_filled(
                Rect::from_x_y_ranges(to.min(g.rect.right())..=g.rect.right(), ys),
                0.0,
                shade,
            );
        }
        if show.can_trim {
            let whole = 0..show.duration as i64;
            let kept = show.kept.as_ref().unwrap_or(&whole);
            for (t, inward) in [(kept.start, 5.0), (kept.end, -5.0)] {
                let x = self.x_at(g, t);
                // Not clipped to the area, or the start's would be half there.
                if x < g.area.left() - 1.0 || x > g.rect.right() {
                    continue;
                }
                let (top, bottom) = (g.range_top(), g.motion_top());
                let stroke = Stroke::new(3.0_f32, TRIM);
                painter.line_segment([Pos2::new(x, top), Pos2::new(x, bottom)], stroke);
                for y in [top + 1.5, bottom - 1.5] {
                    painter.line_segment([Pos2::new(x, y), Pos2::new(x + inward, y)], stroke);
                }
            }
        }

        let x = self.x_at(g, show.playhead as i64);
        timed.line_segment(
            [Pos2::new(x, g.rect.top()), Pos2::new(x, g.rows_bottom())],
            Stroke::new(2.0_f32, colours.playhead),
        );

        if show.duration > 0 && !self.shows_all(show.duration) {
            let along = |t: f64| {
                let share = (t / show.duration as f64).clamp(0.0, 1.0);
                g.area.left() + (share * g.width()) as f32
            };
            let (from, to) = (self.start as f64, self.start as f64 + self.span());
            timed.rect_filled(
                Rect::from_x_y_ranges(
                    along(from)..=along(to).max(along(from) + 8.0),
                    g.rows_bottom() + 1.0..=g.rows_bottom() + THUMB,
                ),
                2.0,
                theme::ACCENT,
            );
        }
    }

    /// One line a pixel at most, however many there are. They go in one mesh,
    /// with the lines in neighbouring columns joined, as a long recording has a
    /// line in most of them.
    fn ticks(
        &self,
        painter: &eframe::egui::Painter,
        g: &Geometry,
        times: &[u64],
        (top, bottom): (f32, f32),
        colour: Color32,
    ) {
        // Where egui would draw each as a line a point wide.
        let stroke = Stroke::new(1.0_f32, colour);
        let ppp = painter.pixels_per_point();
        let quarter = 0.25 / ppp;
        let (top, bottom) = (
            (top + quarter).round_to_pixel_center(ppp) - 0.5 / ppp,
            (bottom - quarter).round_to_pixel_center(ppp) + 0.5 / ppp,
        );
        let mut mesh = Mesh::default();
        let mut add = |columns: &Range<f64>| {
            let centre = |column: f64| {
                let mut x = g.area.left() + column as f32;
                stroke.round_center_to_pixel(ppp, &mut x);
                x
            };
            let (from, to) = (centre(columns.start), centre(columns.end - 1.0));
            mesh.add_colored_rect(
                Rect::from_x_y_ranges(from - 0.5..=to + 0.5, top..=bottom),
                colour,
            );
        };
        let mut run: Option<Range<f64>> = None;
        let per_px = self.us_per_px(g);
        let mut at = times.partition_point(|&t| (t as i64) < self.start);
        while let Some(&t) = times.get(at) {
            let column = ((t as f64 - self.start as f64) / per_px).floor();
            if column > g.width() + f64::from(END_ROOM) {
                break;
            }
            match &mut run {
                Some(r) if r.end == column => r.end = column + 1.0,
                _ => {
                    if let Some(r) = run.take() {
                        add(&r);
                    }
                    run = Some(column..column + 1.0);
                }
            }
            let next = self.start as f64 + (column + 1.0) * per_px;
            at += after(&times[at..], next).max(1);
        }
        if let Some(r) = run {
            add(&r);
        }
        if !mesh.is_empty() {
            painter.add(Shape::mesh(mesh));
        }
    }

    fn paint_ruler(
        &self,
        painter: &eframe::egui::Painter,
        g: &Geometry,
        text: &FontId,
        colour: Color32,
        line: Color32,
    ) {
        let step = nice_step(self.span() / 1e6, (g.width() / 75.0).max(1.0));
        // Milliseconds at most, including an empty script's zero span.
        let decimals = (-step.log10().floor()).clamp(0.0, 3.0) as usize;
        let from = self.start as f64 / 1e6;
        let mut n = (from / step).ceil().max(0.0);
        while n * step <= from + self.span() / 1e6 {
            let second = n * step;
            let x = self.x_at(g, (second * 1e6).round() as i64);
            painter.line_segment(
                [Pos2::new(x, g.rect.top()), Pos2::new(x, g.rows_bottom())],
                Stroke::new(1.0_f32, line),
            );
            if x + 20.0 < g.rect.right() {
                painter.text(
                    Pos2::new(x + 3.0, g.rect.top() + 1.0),
                    Align2::LEFT_TOP,
                    format!("{second:.decimals$}s"),
                    text.clone(),
                    colour,
                );
            }
            n += 1.0;
        }
    }
}

#[derive(Clone, Copy)]
pub struct Colours {
    pub press: Color32,
    pub selected: Color32,
    pub playhead: Color32,
}

/// How many of sorted `times` are before `next`. Galloping from the start, as
/// that's usually near: a search of all that follows would reach all over it,
/// once for each pixel.
fn after(times: &[u64], next: f64) -> usize {
    let before = |t: &u64| (*t as f64) < next;
    let mut step = 1;
    while step < times.len() && before(&times[step]) {
        step *= 2;
    }
    let from = step / 2;
    let to = (step + 1).min(times.len());
    from + times[from..to].partition_point(before)
}

/// A round interval giving around `marks` of them across `seconds`.
fn nice_step(seconds: f64, marks: f64) -> f64 {
    let rough = (seconds / marks).max(1e-6);
    let magnitude = 10f64.powf(rough.log10().floor());
    let scaled = rough / magnitude;
    let nice = [1.0, 2.0, 5.0]
        .into_iter()
        .find(|nice| scaled <= nice + 1e-9)
        .unwrap_or(10.0);
    nice * magnitude
}

#[cfg(test)]
mod tests {
    use super::*;
    use follow_core::event::MouseButton;

    fn press(down_t: u64, up_t: u64) -> Press {
        Press {
            input: Input::Button(MouseButton::Left),
            down: 0,
            up: Some(1),
            down_t,
            up_t,
        }
    }

    fn lanes(presses: Vec<Press>) -> Lanes {
        Lanes {
            rows: vec![Row {
                input: Input::Button(MouseButton::Left),
                label: "Mouse left".into(),
                presses,
            }],
            ..Default::default()
        }
    }

    fn ready(duration: u64) -> (Bar, Geometry, Show) {
        let mut bar = Bar::new();
        bar.fit(duration);
        let height = bar.layout(1, 200.0);
        let rect = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(618.0, height));
        let show = Show {
            duration,
            playhead: 0,
            selected: None,
            kept: None,
            can_trim: true,
            selection: Vec::new(),
            splits: Vec::new(),
        };
        let g = bar.geometry(rect);
        (bar, g, show)
    }

    #[test]
    fn zooming_holds_the_time_under_the_pointer() {
        let (mut bar, g, show) = ready(12_000_000);
        let x = 400.0;
        for factor in [1.3, 1.3, 5.0, 0.7, 40.0, 0.5] {
            let t = bar.time_at(&g, x);
            bar.zoom(&g, factor, t, show.duration);
            assert!((bar.x_at(&g, t) - x).abs() < 1.0, "{factor}");
        }
        bar.zoom(&g, 1e12, 0, show.duration);
        assert!((bar.us_per_px(&g) - CLOSEST_US_PER_PX).abs() < 1.0);
        bar.zoom(&g, 1e-12, 0, show.duration);
        assert_eq!(
            (bar.start, bar.span),
            (0, show.duration),
            "out to all of it"
        );
    }

    #[test]
    fn both_ends_of_a_short_press_and_both_handles_can_be_grabbed() {
        let (bar, g, show) = ready(1_000_000);
        let lanes = lanes(vec![press(500_000, 505_000)]);
        let y = g.rows_top() + 8.0;
        let hit = |x: f32, y: f32| bar.hit(&g, &lanes, &show, Pos2::new(x, y));
        let x = bar.x_at(&g, 500_000);
        let end = |down| Hit::End {
            row: 0,
            nth: 0,
            down,
        };
        assert_eq!(hit(x - 1.0, y), end(true));
        assert_eq!(hit(x + 4.0, y), end(false));
        let range = g.range_top() + 6.0;
        assert_eq!(hit(g.area.left(), range), Hit::Trim(Side::Start));
        assert_eq!(hit(g.area.right(), range), Hit::Trim(Side::End));
    }

    #[test]
    fn a_presss_middle_is_selected_rather_than_dragged() {
        let (bar, g, show) = ready(1_000_000);
        let lanes = lanes(vec![press(100_000, 900_000)]);
        let at = Pos2::new(bar.x_at(&g, 500_000), g.rows_top() + 8.0);
        assert_eq!(
            bar.hit(&g, &lanes, &show, at),
            Hit::Press { row: 0, nth: 0 }
        );
    }

    #[test]
    fn snapping_takes_the_nearest_within_six_pixels() {
        let (mut bar, g, _) = ready(1_000_000);
        let targets = [0, 500_000, 504_000, 1_000_000];
        assert_eq!(bar.snapped(&g, 503_000, &targets), 504_000);
        assert_eq!(bar.snapped(&g, 530_000, &targets), 530_000);
        bar.snap = false;
        assert_eq!(bar.snapped(&g, 503_000, &targets), 503_000);
    }

    #[test]
    fn every_row_can_be_scrolled_to() {
        let mut bar = Bar::new();
        bar.layout(14, 0.0);
        bar.reveal_row(13);
        assert_eq!(bar.first_row, 12);
        bar.scroll_rows(14, -100);
        assert_eq!(bar.first_row, 0);
    }

    #[test]
    fn snap_targets_are_in_order_once_each_and_skip_what_is_dragged() {
        let mut lanes = lanes(vec![press(100, 300), press(300, 500)]);
        // Two bursts of motion with a stop between.
        lanes.moves = vec![50, 60, 70, 70 + STILL_US + 1, 70 + STILL_US + 10];
        let targets = lanes.targets(200, 1_000_000, Some(300));
        let expected = [
            0,
            50,
            70,
            100,
            200,
            500,
            70 + STILL_US + 1,
            70 + STILL_US + 10,
        ];
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        expected.push(1_000_000);
        assert_eq!(targets, expected);
    }

    #[test]
    fn galloping_finds_what_a_search_does() {
        let times: Vec<u64> = [0, 0, 3, 5, 5, 5, 9, 20, 21, 40, 41, 100]
            .into_iter()
            .collect();
        for from in 0..times.len() {
            for next in -1..110 {
                let next = f64::from(next) + 0.5 * f64::from(next % 2);
                let rest = &times[from..];
                assert_eq!(
                    after(rest, next),
                    rest.partition_point(|&t| (t as f64) < next),
                    "{from} {next}"
                );
            }
        }
        assert_eq!(after(&[], 5.0), 0);
    }

    #[test]
    fn ruler_steps_are_round() {
        assert!((nice_step(8.0, 8.0) - 1.0).abs() < 1e-9);
        assert!((nice_step(60.0, 8.0) - 10.0).abs() < 1e-6);
        assert!(nice_step(0.0, 8.0) > 0.0);
    }
}
