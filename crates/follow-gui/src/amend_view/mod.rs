//! The visual editor: draws a script like pen on paper, plays it through without
//! sending any input, and edits it with tools like a photo editor's.

mod cache;
mod canvas;
mod drawing;
mod edits;
mod selection_ops;
mod state;
mod timeline;
mod toolbar;

use crate::arrows::{nearest, Arrow, Frame, Layout, Obstacles, Run, Waypoint};
use crate::bar::{self, Bar, Hit, Lanes, Show, Side};
use crate::monitor;
use crate::preview::describe_net;
use crate::scene::{Item, Rgba, Scene};
use crate::theme::{self, paint_icon, Icon};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use follow_core::amend::{
    add_press, append_stroke, change_input, delete_event, drag_path_on, erase_ranges,
    exact_position_at, held_at, move_event, moves_between, path, points_before, position_at,
    presses, remove_jitter, split_segment, split_segments, uses_absolute, Input, PathPoint, Press,
    Smoothing,
};
use follow_core::event::{InputEvent, MouseButton};
use follow_core::history::Slice;
use follow_core::keys::{Key, KEYS};
use follow_core::math::{correct, MouseCorrection};
use follow_core::mathify::Style;
use follow_core::preset::MouseMode;
use follow_core::recording::Recording;
use follow_core::screens::{Border, Placed, Screens};
use follow_core::selection::{self, Selection};
use follow_core::timeops::{self, Edit, Gap, Join, Subdivide};
use follow_core::transform::{self, Affine};
use std::borrow::Cow;
use std::cell::RefCell;
use std::ops::Range;
use std::time::Instant;

const MAX_UNDO: usize = 100;
const MIN_SPEED: f64 = 0.1;
const MAX_SPEED: f64 = 10.0;
/// Presses shorter than this can be missed by games.
const SHORTEST_PRESS_US: u64 = 16_000;
const MAX_UNDO_BYTES: usize = 256 << 20;
const MAX_DRAWN: usize = 6000;
const GRAB_PX: f32 = 9.0;
/// How near a click must be to take a whole stroke: tighter than `GRAB_PX`, as
/// strokes cross and lie on each other.
const STROKE_GRAB_PX: f32 = 3.0;
/// The smallest the canvas gets before the bar shows fewer rows, and at all.
const CANVAS_MIN: f32 = 120.0;
const CANVAS_LEAST: f32 = 60.0;
const BAR_SHARE: f32 = 0.4;
/// Narrower than this, editing buttons go in an Edit menu.
const NARROW: f32 = 720.0;
/// The shortest that trimming leaves.
const SHORTEST_US: i64 = 1000;
/// The longest that dragging the end out makes.
const LONGEST_US: i64 = 24 * 3_600_000_000;
const DEFAULT_HOLD_US: u64 = 100_000;
const DRAG_THRESHOLD: f32 = 4.0;
const MAX_LABELLED_PRESSES: usize = 6;
const LABEL_HOVER_PX: f32 = 60.0;
/// Where a press's labels sit from it: either side, so a quick press's two
/// don't overlap.
const DOWN_LABEL: [f32; 2] = [9.0, -16.0];
const UP_LABEL: [f32; 2] = [9.0, 3.0];
/// About how much room a label takes, for keeping arrowheads out from under it.
const LABEL_CHAR_WIDTH: f32 = 6.5;
const LABEL_HEIGHT: f32 = 15.0;

const IDLE_WIDTH: f32 = 1.5;
const HELD_WIDTH: f32 = 3.5;

const STROKE_IDLE: Rgba = [120, 140, 170, 255];
const STROKE_HELD: Rgba = [232, 100, 60, 255];
const DRAFT: Rgba = [90, 150, 255, 255];
const MARKER: Rgba = [70, 130, 220, 255];
const SELECTED: Rgba = [235, 170, 40, 255];
const PLAYHEAD: Rgba = [60, 190, 110, 255];
/// What a trim under way would take away.
const DIMMED: Rgba = [128, 128, 128, 255];
const AS_PLAYED: Rgba = [170, 120, 220, 120];
/// Under selected lines, and the box being dragged.
const PICKED: Rgba = [235, 170, 40, 150];
/// Under what an erase would take out completely.
const DOOMED: Rgba = [226, 75, 74, 150];
/// How far outside a box a pass can stray without being split.
const BOX_SLACK_PX: f32 = 6.0;

fn colour32(c: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Box,
    Pen,
    Line,
    Eraser,
    ErasePath,
    Press,
}

const TOOLS: [(Tool, Icon, &str, egui::Key); 7] = [
    (
        Tool::Select,
        Icon::Select,
        "Select (V): drag lines and clicks. Hold Shift to slide a click along its line.",
        egui::Key::V,
    ),
    (
        Tool::Box,
        Icon::Box,
        "Box (B): drag a box to select what's in it, or click a stroke. Shift adds, Ctrl takes away",
        egui::Key::B,
    ),
    (
        Tool::Pen,
        Icon::Pen,
        "Pen (P): draw a new line, or click to place a click",
        egui::Key::P,
    ),
    (
        Tool::Line,
        Icon::Line,
        "Line (L): drag out a straight line",
        egui::Key::L,
    ),
    (
        Tool::Eraser,
        Icon::Eraser,
        "Eraser (E): rub out lines and clicks. Hold Alt to erase them completely",
        egui::Key::E,
    ),
    (
        Tool::ErasePath,
        Icon::ErasePath,
        "Erase path (D): click a stroke to take it away completely, with its time, or drag over what should go",
        egui::Key::D,
    ),
    (
        Tool::Press,
        Icon::Press,
        "Add press (K): click a point on a line to add a key or button press",
        egui::Key::K,
    ),
];

/// One end of a press, by its order among the input's, which retiming can't change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PressEnd {
    input: Input,
    nth: usize,
    down: bool,
    /// How many presses that input has. If that changes, this names nothing.
    of: usize,
}

struct Retime {
    end: PressEnd,
    index: usize,
}

enum BarDrag {
    Scrub,
    Thumb,
    /// The end of a single selected stretch, changing its speed.
    Stretch {
        end: u64,
    },
    Range {
        from: u64,
        to: u64,
        how: Combine,
    },
    Retime {
        grab: Grab,
        latest: i64,
    },
    Trim {
        side: Side,
        grab: Grab,
        /// What it would keep, on the shown script's times.
        kept: Range<i64>,
    },
}

struct Grab {
    x: f32,
    /// How far from the thing's own time it was grabbed.
    off: i64,
    from: i64,
    targets: Vec<u64>,
}

impl Grab {
    fn time(&self, bar: &Bar, g: &bar::Geometry, x: f32) -> i64 {
        if (x - self.x).abs() < 1.0 {
            self.from
        } else {
            bar.snapped(g, bar.time_at(g, x) - self.off, &self.targets)
        }
    }
}

/// How far the drawing and bar move when an edit changes where the script starts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Moved {
    t: i64,
    x: f64,
    y: f64,
}

impl Moved {
    fn back(self) -> Moved {
        Moved {
            t: -self.t,
            x: -self.x,
            y: -self.y,
        }
    }
}

/// What Undo puts back with the script after a trim, which moves everything.
struct Place {
    arrows: [Vec<f64>; 2],
    sample: Vec<usize>,
    selected: Option<PressEnd>,
    selection: Selection,
    playhead: u64,
    moved: Moved,
    splits: Vec<u64>,
}

/// A script to undo or redo to, kept as what differs from the one after it.
struct Past {
    slice: Slice,
    place: Option<Place>,
    /// The mouse mode it played with, where an edit changed that too.
    mode: Option<MouseMode>,
}

impl Past {
    fn bytes(&self) -> usize {
        self.slice.bytes()
            + self.place.as_ref().map_or(0, |p| {
                (p.arrows[0].len() + p.arrows[1].len()) * 8
                    + p.sample.len() * 8
                    + p.splits.len() * 8
            })
    }
}

struct EditBase {
    recording: Recording,
    points: Vec<PathPoint>,
    place: Place,
    selected: Option<usize>,
    splits: Vec<u64>,
}

/// Speeds typed or dragged in a row, each applied to the script before the
/// first. Any other edit ends the row.
struct SpeedSeries {
    base: EditBase,
    /// The speed now, against the base.
    factor: f64,
    revision: u64,
    /// The selection it left, which is still what it's changing if unchanged.
    left: Selection,
}

/// Trims in a row, each from the script the first began with. Any other edit
/// ends the row.
struct TrimSeries {
    base: Recording,
    /// What's kept of it now, and the travel before that.
    kept: Range<u64>,
    lead: u64,
    arrows: [Vec<f64>; 2],
    sample: Vec<usize>,
    selected: Option<usize>,
    revision: u64,
}

impl TrimSeries {
    /// The base's time for a time on the bar.
    fn base_time(&self, t: i64) -> u64 {
        let into = if t < 0 {
            t
        } else {
            (t - self.lead as i64).max(0)
        };
        (self.kept.start as i64).saturating_add(into).max(0) as u64
    }
}

enum Drag {
    /// All of a relative script, which moves where it's assumed to start.
    MoveAll {
        base_start: (f64, f64),
        base_pan: Vec2,
        grab: Pos2,
    },
    Path {
        base: Recording,
        /// The base's path, so each step only rewrites what it bends.
        base_points: Vec<PathPoint>,
        /// Whether the points shown are the base's but for what was bent, so a
        /// step can patch them rather than work the whole path out again.
        patched: bool,
        point: usize,
        grab: (f64, f64),
    },
    Event,
    Stroke {
        points: Vec<(f64, f64)>,
        straight: bool,
    },
    /// From where the brush last was.
    Erase {
        last: Pos2,
    },
    /// Erasing completely: what's been brushed so far, taken out on release.
    EraseWhole {
        last: Pos2,
        marked: Selection,
    },
    Shape {
        grip: Grip,
        grab: Pos2,
        frame: Rect,
        before: Recording,
        picked: Selection,
        now: Affine,
    },
    Box {
        from: Pos2,
        to: Pos2,
        how: Combine,
    },
    /// The monitor's cross, which changes where the script's assumed to start.
    Start {
        base: (f64, f64),
        grab: (f64, f64),
    },
    Pan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Labels {
    /// As many as fit without covering each other.
    All,
    NearPointer,
    /// Only what's selected.
    None,
}

struct PlacedLabel {
    index: usize,
    at: [f32; 2],
    text: String,
    rect: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grip {
    Inside,
    /// A corner or side: which way x and y each stretch, -1, 0 or 1.
    Handle(i8, i8),
    Turn,
}

/// Moves, resizes and turns in a row, each applied to the script before the
/// first. Any other edit ends the row.
struct ShapeSeries {
    base: EditBase,
    total: Affine,
    revision: u64,
    left: Selection,
}

/// How far out from the frame the turning knob is.
const KNOB_PX: f32 = 22.0;
const HANDLE_PX: f32 = 7.0;

/// How a new box or stroke joins what's already selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Combine {
    Replace,
    Add,
    Remove,
}

impl Combine {
    fn from_keys(shift: bool, ctrl: bool) -> Combine {
        if ctrl {
            Combine::Remove
        } else if shift {
            Combine::Add
        } else {
            Combine::Replace
        }
    }
}

/// What the next fit takes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FitTo {
    /// As a script opens: everything, except that a blank page is true size.
    Opened,
    Everything,
    Script,
}

pub enum Action {
    Save(Recording),
    Correct(MouseCorrection),
    ConvertSteps,
    ConvertMath(Style),
    OpenPreset(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OverlayMode {
    #[default]
    Off,
    /// Shows the script; clicks go through to whatever is underneath.
    View,
    /// Clicks go to the script's lines.
    Edit,
}

/// Pointer input, from egui or from the native overlay window.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pointer {
    pub pos: Option<Pos2>,
    pub press_origin: Option<Pos2>,
    pub started: bool,
    pub dragging: bool,
    pub stopped: bool,
    pub clicked: bool,
    pub delta: Vec2,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl Pointer {
    pub fn from_response_for_overlay(r: &egui::Response) -> Pointer {
        Self::from_response(r)
    }

    fn from_response(r: &egui::Response) -> Pointer {
        let (origin, shift, ctrl, alt) = r.ctx.input(|i| {
            (
                i.pointer.press_origin(),
                i.modifiers.shift,
                i.modifiers.command,
                i.modifiers.alt,
            )
        });
        Pointer {
            pos: r.interact_pointer_pos().or(r.hover_pos()),
            press_origin: origin.or(r.interact_pointer_pos()),
            // Only the left button edits, but anything can end that: Esc and the
            // other buttons stop a drag without the left one being let go.
            started: r.drag_started_by(egui::PointerButton::Primary),
            dragging: r.dragged_by(egui::PointerButton::Primary),
            stopped: r.drag_stopped(),
            clicked: r.clicked(),
            delta: r.drag_delta(),
            shift,
            ctrl,
            alt,
        }
    }
}

/// Turns the native overlay's raw press, move and release messages into the same
/// drags and clicks egui reports.
#[derive(Default)]
pub struct PointerTracker {
    origin: Option<Pos2>,
    last: Option<Pos2>,
    dragging: bool,
}

impl PointerTracker {
    pub fn press(&mut self, pos: Pos2) -> Pointer {
        self.origin = Some(pos);
        self.last = Some(pos);
        self.dragging = false;
        Pointer {
            pos: Some(pos),
            press_origin: Some(pos),
            ..Default::default()
        }
    }

    pub fn moved(&mut self, pos: Pos2, shift: bool) -> Pointer {
        let mut p = Pointer {
            pos: Some(pos),
            shift,
            ..Default::default()
        };
        let Some(origin) = self.origin else {
            self.last = Some(pos);
            return p;
        };
        p.press_origin = Some(origin);
        if !self.dragging && (pos - origin).length() >= DRAG_THRESHOLD {
            self.dragging = true;
            p.started = true;
        }
        if self.dragging {
            p.dragging = true;
            p.delta = pos - self.last.unwrap_or(pos);
        }
        self.last = Some(pos);
        p
    }

    pub fn release(&mut self, pos: Pos2) -> Pointer {
        let p = Pointer {
            pos: Some(pos),
            press_origin: self.origin,
            stopped: self.dragging,
            clicked: !self.dragging && self.origin.is_some(),
            ..Default::default()
        };
        self.origin = None;
        self.last = Some(pos);
        self.dragging = false;
        p
    }
}

pub struct AmendView {
    pub preset: String,
    /// What's on screen, including unsaved edits.
    recording: Recording,
    saved: Recording,
    editable: bool,
    absolute: bool,
    /// The mouse mode it plays with, which Pin to screen changes.
    mode: MouseMode,
    /// The preset's, as saved.
    saved_mode: MouseMode,
    /// Whether this system can play screen positions.
    places_positions: bool,
    undo: Vec<Past>,
    /// How deep in Undo a new recording took the script's place. Crossing that
    /// shows a different script, so the view has to fit it afresh.
    replaced_at: Option<usize>,
    redo: Vec<Past>,
    points: Vec<PathPoint>,
    presses: Vec<Press>,
    selected: Option<PressEnd>,
    /// Stretches of time chosen with the box, on the canvas and the bar.
    selection: Selection,
    /// Whether what follows an erased stretch keeps its place on screen.
    stays_put: bool,
    /// Shift and Ctrl, as the last click was made.
    click_keys: (bool, bool),
    /// Shift and Ctrl, as the last press on the bar was made.
    bar_keys: (bool, bool),
    /// Shift, as the drag under way last moved.
    drag_shift: bool,
    /// Whether cutting closes up the time, rather than leaving a wait.
    ripple: bool,
    /// Where the bar's been split, for choosing. Not saved.
    splits: Vec<u64>,
    /// How long a wait "Insert a wait" adds, in seconds.
    wait_secs: f64,
    speeds: Option<SpeedSeries>,
    /// The speed and length fields, which are applied when let go of.
    speed_field: f64,
    length_field: f64,
    /// The selection the fields were last filled in for.
    fields_for: Selection,
    /// Whether slowing down fills in movement that would become jerky.
    fill: bool,
    shapes: Option<ShapeSeries>,
    /// The Shape menu's scale, in percent.
    scale_field: f64,
    /// New lines go at the playhead rather than on the end.
    draw_at_playhead: bool,
    /// Another window, such as the template manager, has the keys.
    pub keys_elsewhere: bool,
    pub labels: Labels,
    /// A field had the keys last frame, so an Esc now was for leaving it.
    was_typing: bool,
    /// Alt, as the pointer last moved, which makes the Eraser erase completely.
    alt: bool,
    /// The script as it was when the gesture under way began.
    gesture: Option<Recording>,
    retime: Option<Retime>,
    bar: Bar,
    bar_drag: Option<BarDrag>,
    /// Where the bar was last drawn, for keys that zoom it.
    bar_area: Option<bar::Geometry>,
    lanes: Lanes,
    trims: Option<TrimSeries>,
    /// The points that are drawn, which a trim carries over.
    sample: Vec<usize>,
    /// The preset's Speed and Mouse correction, which change what plays.
    play_speed: f64,
    correction: MouseCorrection,
    show_as_played: bool,
    as_played: Vec<(f64, f64)>,
    playhead: u64,
    playing: bool,
    speed: f32,
    last_frame: Option<Instant>,
    reach: usize,
    zoom: f32,
    pan: Vec2,
    /// The fit to the canvas: its centre and scale, kept until Fit is pressed.
    fit: Option<((f64, f64), f64)>,
    drag: Option<Drag>,
    tool: Tool,
    /// Button held while drawing with the pen or line tool.
    pen_button: Option<MouseButton>,
    pub pen_speed: f64,
    pub show_arrows: bool,
    /// Kept apart, as the editor and overlay have their own scales.
    canvas_arrows: RefCell<Layout>,
    overlay_arrows: RefCell<Layout>,
    /// Changes whenever the path or presses do.
    revision: u64,
    caches: cache::Caches,
    overlay_shown: bool,
    paused: bool,
    eraser_size: f32,
    hover: Option<Pos2>,
    /// A run is using the screen.
    locked: bool,
    /// Where a relative script's assumed to start, in screen pixels from the
    /// monitor's centre. Not part of the script, so not in Undo.
    start: (f64, f64),
    screens: Option<Screens>,
    pub show_monitor: bool,
    on_screen_choice: Option<Rect>,
    fit_to: FitTo,
    /// Screen pixels per mouse count. 1 is true size.
    overlay_scale: f32,
    new_input: Input,
    error: Option<String>,
    note: Option<String>,
}

fn input_kinds() -> Vec<(Input, String)> {
    let buttons = [
        MouseButton::Left,
        MouseButton::Right,
        MouseButton::Middle,
        MouseButton::Back,
        MouseButton::Forward,
    ]
    .map(Input::Button);
    buttons
        .into_iter()
        .chain(KEYS.iter().map(|k| Input::Key(Key(k.hid))))
        .map(|i| (i, i.to_string()))
        .collect()
}

fn seconds(t: u64) -> f64 {
    t as f64 / 1e6
}

/// A stretch of path under the eraser: its segments, and how far along the first
/// and last the brush's edge is, where that's part-way.
struct Brushed {
    first: usize,
    last: usize,
    enters: Option<f64>,
    leaves: Option<f64>,
}

/// The eraser, swept from where it was to where it is.
struct Brush {
    from: Pos2,
    to: Pos2,
    radius: f32,
}

impl Brush {
    fn new(from: Pos2, to: Pos2, size: f32) -> Self {
        Brush {
            from,
            to,
            radius: size / 2.0,
        }
    }

    fn covers(&self, p: Pos2) -> bool {
        nearest(p, self.from, self.to).0 <= self.radius
    }

    /// The part of a segment it covers, as fractions along. The shape is convex,
    /// so that's one stretch: what's in either round end or the band between.
    fn along(&self, a: Pos2, b: Pos2) -> Option<(f64, f64)> {
        let r = self.radius;
        // Most segments are nowhere near it.
        if a.x.min(b.x) > self.from.x.max(self.to.x) + r
            || a.x.max(b.x) < self.from.x.min(self.to.x) - r
            || a.y.min(b.y) > self.from.y.max(self.to.y) + r
            || a.y.max(b.y) < self.from.y.min(self.to.y) - r
        {
            return None;
        }
        [
            inside_circle(self.from, r, a, b),
            inside_circle(self.to, r, a, b),
            self.inside_band(a, b),
        ]
        .into_iter()
        .flatten()
        .reduce(|x, y| (x.0.min(y.0), x.1.max(y.1)))
    }

    fn inside_band(&self, a: Pos2, b: Pos2) -> Option<(f64, f64)> {
        let axis = self.to - self.from;
        let length = axis.length();
        if length == 0.0 {
            return None;
        }
        let (forward, across) = (axis / length, (axis / length).rot90());
        let (mut enter, mut leave) = (0.0f64, 1.0f64);
        for (along, low, high) in [(forward, 0.0, length), (across, -self.radius, self.radius)] {
            let at = f64::from((a - self.from).dot(along));
            let step = f64::from((b - a).dot(along));
            let (low, high) = (f64::from(low), f64::from(high));
            if step == 0.0 {
                if at < low || at > high {
                    return None;
                }
                continue;
            }
            let (p, q) = ((low - at) / step, (high - at) / step);
            enter = enter.max(p.min(q));
            leave = leave.min(p.max(q));
        }
        (enter < leave).then_some((enter, leave))
    }
}

/// Whether points already go straight from the first to the last at a steady
/// speed, to within rounding.
fn is_straight_travel(points: &[PathPoint]) -> bool {
    let (a, b) = (points[0], points[points.len() - 1]);
    let span = b.t.saturating_sub(a.t).max(1) as f64;
    points.iter().all(|p| {
        let f = (p.t - a.t) as f64 / span;
        let off = |at: f64, from: f64, to: f64| (at - (from + (to - from) * f)).abs();
        off(p.x, a.x, b.x) <= 1.0 && off(p.y, a.y, b.y) <= 1.0
    })
}

/// Which of a path's points are drawn.
fn sampled(len: usize) -> Vec<usize> {
    let stride = (len / MAX_DRAWN).max(1);
    let mut out: Vec<usize> = (0..len).step_by(stride).collect();
    if len > 0 && out.last() != Some(&(len - 1)) {
        out.push(len - 1);
    }
    out
}

/// The drawn points, with the ones a trim would begin and end at.
fn with_cuts(sample: &[usize], points: &[PathPoint], kept: &Range<i64>) -> Vec<usize> {
    let mut out = sample.to_vec();
    let cuts = [
        points.partition_point(|p| p.event.is_none() || (p.t as i64) < kept.start),
        points.partition_point(|p| p.event.is_none() || p.t as i64 <= kept.end),
    ];
    for cut in cuts {
        let Some(i) = cut.checked_sub(1) else {
            continue;
        };
        if let Err(at) = out.binary_search(&i) {
            out.insert(at, i);
        }
    }
    out
}

/// Where what was selected went: from each stretch's first event to just past
/// its last, so the joins made to the rest aren't taken with it.
fn moved_selection(base: &EditBase, edit: &Edit) -> Selection {
    let old = &base.recording.events;
    let duration = base.recording.duration_us();
    let now = &edit.recording;
    let ranges = base.place.selection.ranges().iter().filter_map(|r| {
        let from = old.partition_point(|e| e.t < r.start);
        let times: Vec<u64> = (from..old.len())
            .take_while(|&i| {
                base.place.selection.contains(old[i].t, duration)
                    && old[i].t < r.end.max(r.start + 1)
                    || old[i].t == r.end && r.end == duration
            })
            .filter_map(|i| edit.map.event(i))
            .map(|i| now.events[i].t)
            .collect();
        let (lo, hi) = (times.iter().min()?, times.iter().max()?);
        Some(*lo..(*hi + 1).min(now.duration_us().max(*hi)))
    });
    let ranges: Vec<Range<u64>> = ranges.collect();
    Selection::new(ranges, now.duration_us().max(1))
}

/// How long each range becomes at a speed. With Close up off, what follows keeps
/// its time: the free time after each range grows or shrinks to match, and
/// slowing is refused where there isn't enough.
fn speed_changes(
    recording: &Recording,
    ranges: &[Range<u64>],
    factor: f64,
    ripple: bool,
) -> anyhow::Result<Vec<(Range<u64>, u64)>> {
    let duration = recording.duration_us();
    let mut out = Vec::new();
    for (i, r) in ranges.iter().enumerate() {
        let old = r.end - r.start;
        let len = ((old as f64 / factor).round() as u64).max(1);
        out.push((r.clone(), len));
        if ripple || r.end >= duration || len == old {
            continue;
        }
        let next_event = recording.events[recording.events.partition_point(|e| e.t < r.end)..]
            .first()
            .map_or(duration, |e| e.t);
        let free_to = ranges
            .get(i + 1)
            .map_or(next_event, |n| n.start.min(next_event));
        let free = free_to - r.end;
        let grows = len.saturating_sub(old);
        if grows >= free {
            let most = (old + free.saturating_sub(1)) as f64 / old as f64;
            anyhow::bail!(
                "there's only {:.2} s free after it, so with Close up off it can slow to {:.2}x at most",
                free as f64 / 1e6,
                1.0 / most
            );
        }
        if free == 0 {
            anyhow::bail!(
                "something happens right where it ends, so with Close up off there's nowhere to put the wait. Turn Close up on, or select a little less"
            );
        }
        out.push((r.end..free_to, free + old - len));
    }
    Ok(out)
}

/// The drawn points after a trim: where each of the old ones went among them,
/// and the new ones.
fn carry_sample(
    old: &[usize],
    old_points: &[PathPoint],
    points: &[PathPoint],
    from: u64,
    map: &timeops::TimeMap,
) -> (Vec<Option<usize>>, Vec<usize>) {
    if points.is_empty() {
        return (vec![None; old.len()], Vec::new());
    }
    let before = old_points.partition_point(|p| p.event.is_none() || p.t < from);
    let begins_at = before.saturating_sub(1);
    let went = |i: usize| -> Option<usize> {
        let point = old_points.get(i)?;
        // Without travel, the point before the cut is where it now begins.
        if i == begins_at && map.lead() == 0 && points[0].event.is_none() {
            return Some(0);
        }
        let event = map.event(point.event?)?;
        let at = points_before(points, event);
        (points.get(at)?.event == Some(event)).then_some(at)
    };
    let landed: Vec<Option<usize>> = old.iter().map(|&i| went(i)).collect();
    let travel = points
        .partition_point(|p| p.t <= map.lead())
        .min(points.len());
    let mut kept = sampled(if map.lead() > 0 { travel } else { 0 });
    kept.extend(landed.iter().flatten());
    kept.extend([0, points.len() - 1]);
    kept.sort_unstable();
    kept.dedup();
    let carried = landed
        .iter()
        .map(|at| at.and_then(|at| kept.binary_search(&at).ok()))
        .collect();
    (carried, kept)
}

/// When any button is held, in order and joined up, as it's looked up for every
/// point that's drawn.
fn held_spans(presses: &[Press]) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::new();
    for press in presses
        .iter()
        .filter(|p| matches!(p.input, Input::Button(_)))
    {
        match out.last_mut() {
            Some(span) if press.down_t <= span.1 => span.1 = span.1.max(press.up_t),
            _ => out.push((press.down_t, press.up_t)),
        }
    }
    out
}

/// A single row that scrolls sideways rather than wrapping or widening the Editor.
fn one_row(ui: &mut egui::Ui, id: &str, height: f32, add: impl FnOnce(&mut egui::Ui)) {
    let size = Vec2::new(ui.available_width(), height);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    egui::ScrollArea::horizontal()
        .id_salt(id)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(&mut row, |ui| {
            ui.set_min_height(height);
            ui.horizontal_centered(add);
        });
}

/// Whether a script plays as screen positions, or would if drawn on: it has some,
/// or it's in absolute mode with no movement yet to say otherwise.
fn plays_absolute(recording: &Recording, mode: MouseMode) -> bool {
    let moves = |e: &follow_core::event::TimedEvent| matches!(e.event, InputEvent::MoveRel { dx, dy } if dx != 0 || dy != 0);
    uses_absolute(recording, mode)
        || (mode == MouseMode::Absolute
            && !recording.header.homed
            && !recording.events.iter().any(moves))
}

/// The part of a segment inside a circle, as fractions along it.
fn inside_circle(centre: Pos2, radius: f32, a: Pos2, b: Pos2) -> Option<(f64, f64)> {
    let (d, from) = (b - a, a - centre);
    let (qa, qb) = (f64::from(d.length_sq()), f64::from(from.dot(d)));
    let qc = f64::from(from.length_sq()) - f64::from(radius * radius);
    if qa == 0.0 {
        return (qc <= 0.0).then_some((0.0, 1.0));
    }
    let under = qb * qb - qa * qc;
    if under < 0.0 {
        return None;
    }
    let root = under.sqrt();
    let enter = ((-qb - root) / qa).max(0.0);
    let leave = ((-qb + root) / qa).min(1.0);
    (enter < leave).then_some((enter, leave))
}

/// The stretches of drawn path whose segments are `picked`, each as a line on
/// screen. A segment runs from one drawn point to the next.
fn bands(
    points: &[PathPoint],
    sample: &[usize],
    picked: &dyn Fn(PathPoint, PathPoint) -> bool,
    at: impl Fn(f64, f64) -> [f32; 2],
) -> Vec<Vec<[f32; 2]>> {
    let mut out = Vec::new();
    let mut band: Vec<[f32; 2]> = Vec::new();
    for pair in sample.windows(2) {
        let (a, b) = (points[pair[0]], points[pair[1]]);
        if picked(a, b) {
            if band.is_empty() {
                band.push(at(a.x, a.y));
            }
            band.push(at(b.x, b.y));
        } else if !band.is_empty() {
            out.push(std::mem::take(&mut band));
        }
    }
    if !band.is_empty() {
        out.push(band);
    }
    out
}

fn corners(r: Rect) -> [[f32; 2]; 4] {
    [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
    ]
    .map(|p| [p.x, p.y])
}

fn outline(r: Rect, colour: Rgba) -> Item {
    let [first, ..] = corners(r);
    Item::Line {
        points: [corners(r).as_slice(), &[first]].concat(),
        width: 1.0,
        colour,
    }
}

/// Where a path's coordinates appear on a surface.
pub struct View {
    pub anchor: Pos2,
    pub centre: (f64, f64),
    pub scale: f64,
    /// The part of the surface that can be seen.
    pub visible: Rect,
    on_overlay: bool,
}

impl View {
    fn to_screen(&self, x: f64, y: f64) -> Pos2 {
        self.anchor
            + Vec2::new(
                ((x - self.centre.0) * self.scale) as f32,
                ((y - self.centre.1) * self.scale) as f32,
            )
    }

    fn to_world(&self, p: Pos2) -> (f64, f64) {
        let v = p - self.anchor;
        (
            f64::from(v.x) / self.scale + self.centre.0,
            f64::from(v.y) / self.scale + self.centre.1,
        )
    }
}

/// What's being drawn on, which decides what dragging empty space does.
#[derive(Clone, Copy)]
pub enum Surface {
    Canvas,
    Overlay { px_per_unit: f32 },
}

fn save_button(dirty: bool) -> egui::Button<'static> {
    if dirty {
        egui::Button::new(RichText::new("Save").color(Color32::WHITE)).fill(theme::ACCENT)
    } else {
        egui::Button::new("Saved")
    }
}

fn sticky_menu(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::containers::menu::MenuButton::new(title)
        .config(
            egui::containers::menu::MenuConfig::new()
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
        )
        .ui(ui, add);
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests;
