//! The visual editor: draws a script like pen on paper, plays it through without
//! sending any input, and edits it with tools like a photo editor's.

use crate::arrows::{Arrow, Frame, Layout, Obstacles, Run, Waypoint};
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
/// The most the history keeps, dropping the oldest first.
const MAX_UNDO_BYTES: usize = 256 << 20;
const MAX_DRAWN: usize = 6000;
const GRAB_PX: f32 = 9.0;
/// The smallest the canvas gets before the bar shows fewer rows, and at all.
const CANVAS_MIN: f32 = 120.0;
const CANVAS_LEAST: f32 = 60.0;
/// The most of the Editor that's the bar.
const BAR_SHARE: f32 = 0.4;
/// Narrower than this, editing buttons go in an Edit menu.
const NARROW: f32 = 720.0;
/// The shortest that trimming leaves.
const SHORTEST_US: i64 = 1000;
/// The longest that dragging the end out makes.
const LONGEST_US: i64 = 24 * 3_600_000_000;
const DEFAULT_HOLD_US: u64 = 100_000;
/// How far the pointer must move before a press counts as a drag.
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

/// The editing tools, as on a photo editor's tool rail.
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

/// One end of a press. Unlike an event's index, it stays the same as the press
/// moves, as a press can't pass another of the same input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PressEnd {
    input: Input,
    nth: usize,
    down: bool,
    /// How many presses that input has. If that changes, this names nothing.
    of: usize,
}

/// A press's time being changed. It's always worked out from the gesture's
/// start, so that what was passed on the way makes no difference.
struct Retime {
    end: PressEnd,
    index: usize,
}

/// What's being dragged on the bar.
enum BarDrag {
    Scrub,
    Thumb,
    /// The end of a single selected stretch, changing its speed.
    Stretch {
        end: u64,
    },
    /// Choosing a stretch of time, from where it began to the pointer.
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

/// Where on the bar a drag began.
struct Grab {
    x: f32,
    /// How far from the thing's own time it was grabbed.
    off: i64,
    from: i64,
    targets: Vec<u64>,
}

impl Grab {
    /// The time it's been dragged to: exactly the one it began at until it moves.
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
    /// Splits go with the script, as edits move them.
    splits: Vec<u64>,
}

/// A script to undo or redo to, kept as what differs from the one after it.
struct Past {
    slice: Slice,
    place: Option<Place>,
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

/// The script and what follows it, as an edit began from it.
struct EditBase {
    recording: Recording,
    points: Vec<PathPoint>,
    place: Place,
    selected: Option<usize>,
    splits: Vec<u64>,
}

/// Speeds typed or dragged in a row, each from the script before the first, so
/// going back to 1x restores it exactly. Any other edit ends the row.
struct SpeedSeries {
    base: EditBase,
    /// The speed now, against the base.
    factor: f64,
    revision: u64,
    /// The selection it left, which is still what it's changing if unchanged.
    left: Selection,
}

/// Trims in a row each work from the script the first began with, so dragging a
/// handle back out restores it exactly. Any other edit ends the row.
struct TrimSeries {
    base: Recording,
    /// What's kept of it now, and the travel before that.
    kept: Range<u64>,
    lead: u64,
    arrows: [Vec<f64>; 2],
    sample: Vec<usize>,
    selected: Option<usize>,
    /// The revision it left the script at.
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

/// What's being dragged.
enum Drag {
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
    /// The selection being moved, resized or turned, from where it was grabbed.
    Shape {
        grip: Grip,
        grab: Pos2,
        /// The selection's frame on screen when it began.
        frame: Rect,
        /// The script and selection before the drag, which it goes back to on
        /// release before making the change for real.
        before: Recording,
        picked: Selection,
        now: Affine,
    },
    /// A box being dragged out, from where it began to the pointer.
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

/// Which presses are labelled on the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Labels {
    /// As many as fit without covering each other.
    All,
    NearPointer,
    /// Only what's selected.
    None,
}

/// A press's label, placed where it covers no other.
struct PlacedLabel {
    index: usize,
    at: [f32; 2],
    text: String,
    rect: Rect,
}

/// What part of the selection's frame was grabbed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grip {
    Inside,
    /// A corner or side: which way x and y each stretch, -1, 0 or 1.
    Handle(i8, i8),
    Turn,
}

/// Moves, resizes and turns in a row, each from the script before the first, so
/// eight eighths of a turn come back exactly. Any other edit ends the row.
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
    /// Save the changes.
    Save(Recording),
    Correct(MouseCorrection),
    ConvertSteps,
    ConvertMath(Style),
    OpenPreset(String),
}

/// Where the overlay is, and how it behaves.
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
    mode: MouseMode,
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
    /// Where the bar's been split. They only divide it up for choosing, and
    /// last for the session.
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
    /// The script as it was when the gesture under way began. A gesture is one
    /// undo, and none if it ends where it began.
    gesture: Option<Recording>,
    retime: Option<Retime>,
    bar: Bar,
    bar_drag: Option<BarDrag>,
    /// Where the bar was last drawn, for keys that zoom it.
    bar_area: Option<bar::Geometry>,
    lanes: Lanes,
    trims: Option<TrimSeries>,
    /// The points that are drawn. A trim carries them over, as sampling afresh
    /// would shift the lines on release.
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
    /// The fit to the canvas: its centre and scale. Kept until Fit is pressed, so
    /// the drawing doesn't jump while it's being edited.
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
    /// The overlay is showing, so a first line mustn't jump there either.
    overlay_shown: bool,
    /// A question is waiting to be answered, so nothing can be changed.
    paused: bool,
    eraser_size: f32,
    hover: Option<Pos2>,
    /// Stops edits while a run is using the screen.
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
        nearest_on_segment(p, self.from, self.to).0 <= self.radius * self.radius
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

/// The drawn points, with the ones a trim would begin and end at, so that what
/// is shown while it's dragged is what's shown once it's let go.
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
    /// `px_per_unit`: screen pixels per unit of pointer movement.
    Overlay {
        px_per_unit: f32,
    },
}

/// The nearest point of a line segment to `p`: its squared distance and how far
/// along the segment it is.
fn nearest_on_segment(p: Pos2, a: Pos2, b: Pos2) -> (f32, f32) {
    let ab = b - a;
    let len = ab.length_sq();
    let f = if len <= f32::EPSILON {
        0.0
    } else {
        ((p - a).dot(ab) / len).clamp(0.0, 1.0)
    };
    ((a + ab * f - p).length_sq(), f)
}

impl AmendView {
    /// `editable` is false for steps and chains, which are edited elsewhere.
    pub fn new(preset: String, recording: Recording, mode: MouseMode, editable: bool) -> Self {
        let blank = recording.events.is_empty();
        let absolute = plays_absolute(&recording, mode);
        let mut view = AmendView {
            preset,
            saved: recording.clone(),
            recording,
            editable,
            absolute,
            mode,
            places_positions: follow_backend::supports_absolute(),
            undo: Vec::new(),
            replaced_at: None,
            redo: Vec::new(),
            points: Vec::new(),
            presses: Vec::new(),
            selected: None,
            selection: Selection::default(),
            stays_put: true,
            click_keys: (false, false),
            bar_keys: (false, false),
            drag_shift: false,
            ripple: true,
            splits: Vec::new(),
            wait_secs: 0.5,
            speeds: None,
            speed_field: 1.0,
            length_field: 0.0,
            fields_for: Selection::default(),
            fill: true,
            shapes: None,
            scale_field: 100.0,
            draw_at_playhead: false,
            keys_elsewhere: false,
            labels: Labels::All,
            was_typing: false,
            alt: false,
            gesture: None,
            retime: None,
            bar: Bar::new(),
            bar_drag: None,
            bar_area: None,
            lanes: Lanes::default(),
            trims: None,
            sample: Vec::new(),
            play_speed: 1.0,
            correction: MouseCorrection::None,
            show_as_played: false,
            as_played: Vec::new(),
            playhead: 0,
            playing: false,
            speed: 1.0,
            last_frame: None,
            reach: 25,
            zoom: 1.0,
            pan: Vec2::ZERO,
            fit: None,
            drag: None,
            // A blank page is for drawing on.
            tool: if blank { Tool::Pen } else { Tool::Select },
            pen_button: Some(MouseButton::Left),
            pen_speed: 500.0,
            show_arrows: true,
            canvas_arrows: RefCell::default(),
            overlay_arrows: RefCell::default(),
            revision: 0,
            overlay_shown: false,
            paused: false,
            eraser_size: 24.0,
            hover: None,
            locked: false,
            start: (0.0, 0.0),
            screens: None,
            show_monitor: true,
            on_screen_choice: None,
            fit_to: FitTo::Opened,
            overlay_scale: 1.0,
            new_input: Input::Key(Key::from_name("KeyE").expect("KeyE is in the key table")),
            error: None,
            note: None,
        };
        view.analyse();
        view
    }

    pub fn is_dirty(&self) -> bool {
        self.recording != self.saved
    }

    /// After the changes were written to disk.
    pub fn mark_saved(&mut self) {
        self.saved = self.recording.clone();
    }

    /// Follows a preset that's been renamed, keeping its edits and Undo.
    pub fn renamed(&mut self, name: &str) {
        self.preset = name.to_string();
    }

    /// Shows a recording made while there were unsaved edits, which Undo brings
    /// back. Without this, the next Save would write them over it.
    pub fn take_new_recording(&mut self, recording: Recording, mode: MouseMode) {
        self.drag = None;
        self.selected = None;
        self.mode = mode;
        self.absolute = plays_absolute(&recording, mode);
        self.saved = recording.clone();
        self.apply(recording);
        self.replaced_at = Some(self.undo.len());
        self.show_afresh();
        self.canvas_arrows = RefCell::default();
        self.overlay_arrows = RefCell::default();
    }

    pub fn revert(&mut self) {
        self.apply(self.saved.clone());
    }

    /// Follows a change of Mouse mode in the Playback tab.
    pub fn set_mode(&mut self, mode: MouseMode) {
        if mode == self.mode {
            return;
        }
        self.finish_gesture();
        self.drag = None;
        self.mode = mode;
        self.analyse();
    }

    fn analyse(&mut self) {
        // Undo can bring back, or take away, the positions that would play.
        let absolute = plays_absolute(&self.recording, self.mode);
        if absolute != self.absolute {
            self.absolute = absolute;
            self.fit = None;
            self.canvas_arrows = RefCell::default();
            self.overlay_arrows = RefCell::default();
        }
        self.revision += 1;
        self.points = path(&self.recording, self.absolute);
        self.sample = sampled(self.points.len());
        self.presses = presses(&self.recording);
        let end = self.points.last().map(|p| p.t);
        for layout in [&mut self.canvas_arrows, &mut self.overlay_arrows] {
            layout.get_mut().forget_beyond(end, self.points.len());
        }
        self.lanes = Lanes::new(&self.recording, &self.points, &self.presses);
        self.bar.begin(self.recording.duration_us());
        self.work_out_as_played();
        if self
            .selected
            .is_some_and(|end| self.index_of(end).is_none())
        {
            self.selected = None;
        }
        self.playhead = self.playhead.min(self.recording.duration_us());
        self.selection = self.selection.within(self.recording.duration_us());
        let duration = self.recording.duration_us();
        self.splits.retain(|&t| t < duration);
    }

    /// Replaces the recording, keeping the old one for undo.
    fn apply(&mut self, next: Recording) {
        self.finish_gesture();
        if next == self.recording {
            return;
        }
        let old = std::mem::replace(&mut self.recording, next);
        self.remember(old, None);
        self.new_edit();
        self.analyse();
    }

    fn begin_gesture(&mut self) {
        self.finish_gesture();
        self.gesture = Some(self.recording.clone());
    }

    fn finish_gesture(&mut self) {
        self.retime = None;
        let Some(base) = self.gesture.take() else {
            return;
        };
        if base != self.recording {
            self.remember(base, None);
            self.new_edit();
        }
    }

    fn end_at(&self, index: usize) -> Option<PressEnd> {
        let p = self
            .presses
            .iter()
            .find(|p| p.down == index || p.up == Some(index))?;
        let same = || self.presses.iter().filter(|q| q.input == p.input);
        Some(PressEnd {
            input: p.input,
            nth: same().take_while(|q| q.down < p.down).count(),
            down: p.down == index,
            of: same().count(),
        })
    }

    fn index_of(&self, end: PressEnd) -> Option<usize> {
        let same = || self.presses.iter().filter(|q| q.input == end.input);
        if same().count() != end.of {
            return None;
        }
        let press = same().nth(end.nth)?;
        if end.down {
            Some(press.down)
        } else {
            press.up
        }
    }

    fn begin_retime(&mut self, end: PressEnd) {
        self.begin_gesture();
        if let Some(index) = self.index_of(end) {
            self.selected = Some(end);
            self.retime = Some(Retime { end, index });
        }
    }

    fn retime_to(&mut self, t: u64) {
        let (Some(retime), Some(base)) = (&self.retime, &self.gesture) else {
            return;
        };
        let (next, at) = move_event(base, retime.index, t);
        self.playhead = next.events[at].t;
        self.selected = Some(retime.end);
        if next != self.recording {
            self.recording = next;
            self.analyse();
        }
    }

    /// Puts `old` in Undo, as the way back from what's shown now.
    fn remember(&mut self, old: Recording, place: Option<Place>) {
        self.undo.push(Past {
            slice: Slice::back_to(&old, &self.recording),
            place,
        });
    }

    /// Tidies the history after something was added to it.
    fn new_edit(&mut self) {
        self.replaced_at = self.replaced_at.filter(|at| *at < self.undo.len());
        self.redo.clear();
        let mut bytes: usize = self.undo.iter().map(Past::bytes).sum();
        while self.undo.len() > 1 && (self.undo.len() > MAX_UNDO || bytes > MAX_UNDO_BYTES) {
            bytes -= self.undo.remove(0).bytes();
            self.replaced_at = self.replaced_at.and_then(|at| at.checked_sub(1));
        }
    }

    /// Ends a drag that's changing the script, as Undo or Redo mid-drag does.
    fn end_editing_drag(&mut self) {
        match self.drag {
            Some(Drag::Path { .. }) => {
                self.drag = None;
                self.analyse();
            }
            Some(Drag::Event | Drag::Erase { .. }) => self.drag = None,
            _ => {}
        }
        self.finish_gesture();
    }

    fn show_afresh(&mut self) {
        self.fit_view(FitTo::Opened);
        self.bar.fit(self.recording.duration_us());
        self.playhead = 0;
        self.playing = false;
    }

    /// A change still under way, such as a time being typed, can be undone too.
    fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.gesture.as_ref().is_some_and(|g| *g != self.recording)
    }

    pub fn undo(&mut self) {
        self.end_editing_drag();
        // What they said was about the change being undone.
        self.note = None;
        self.error = None;
        if let Some(previous) = self.undo.pop() {
            let now = self.go_to(previous);
            self.redo.push(now);
            if self.replaced_at == Some(self.undo.len() + 1) {
                self.show_afresh();
            }
        }
    }

    pub fn redo(&mut self) {
        self.end_editing_drag();
        self.note = None;
        self.error = None;
        if let Some(next) = self.redo.pop() {
            let now = self.go_to(next);
            self.undo.push(now);
            if self.replaced_at == Some(self.undo.len()) {
                self.show_afresh();
            }
        }
    }

    /// Goes to a script in the history, returning the way back.
    fn go_to(&mut self, past: Past) -> Past {
        let back = past
            .place
            .as_ref()
            .map(|place| self.place(place.moved.back()));
        let restored = past.slice.restore(&self.recording);
        let recording = std::mem::replace(&mut self.recording, restored);
        if let Some(place) = past.place {
            let [canvas, overlay] = place.arrows;
            self.canvas_arrows.get_mut().restore(canvas);
            self.overlay_arrows.get_mut().restore(overlay);
            self.analyse();
            self.sample = place.sample;
            self.selected = place.selected;
            self.selection = place.selection;
            self.playhead = place.playhead.min(self.recording.duration_us());
            self.splits = place.splits;
            self.move_with(place.moved);
        } else {
            self.analyse();
        }
        Past {
            slice: Slice::back_to(&recording, &self.recording),
            place: back,
        }
    }

    /// What putting this moment back needs.
    fn place(&self, moved: Moved) -> Place {
        Place {
            arrows: [
                self.canvas_arrows.borrow().anchors(),
                self.overlay_arrows.borrow().anchors(),
            ],
            sample: self.sample.clone(),
            selected: self.selected,
            selection: self.selection.clone(),
            playhead: self.playhead,
            moved,
            splits: self.splits.clone(),
        }
    }

    /// Keeps what's shown still when the script's start moves under it.
    fn move_with(&mut self, moved: Moved) {
        self.bar.shift(moved.t);
        if let Some((centre, _)) = &mut self.fit {
            centre.0 += moved.x;
            centre.1 += moved.y;
        }
        let scale = f64::from(self.overlay_scale);
        self.start.0 -= moved.x * scale;
        self.start.1 -= moved.y * scale;
    }

    fn series(&self) -> Option<&TrimSeries> {
        self.trims
            .as_ref()
            .filter(|series| series.revision == self.revision)
    }

    fn trim_join(&self, recording: &Recording) -> Join {
        Join::for_trim(recording, self.mode, self.play_speed)
    }

    /// Keeps `kept` of what's shown, which can reach back out into what the
    /// trims before took away.
    fn trim_to(&mut self, kept: Range<i64>) {
        let duration = self.recording.duration_us();
        if !self.can_edit() || kept == (0..duration as i64) {
            return;
        }
        self.finish_gesture();
        self.error = None;
        self.note = None;
        let series = match self.trims.take().filter(|s| s.revision == self.revision) {
            Some(series) => series,
            None => {
                let now = self.place(Moved::default());
                TrimSeries {
                    base: self.recording.clone(),
                    kept: 0..duration,
                    lead: 0,
                    arrows: now.arrows,
                    sample: now.sample,
                    selected: self.selected.and_then(|end| self.index_of(end)),
                    revision: self.revision,
                }
            }
        };
        let base_duration = series.base.duration_us();
        let whole = series.kept == (0..base_duration);
        let from = if kept.start == 0 {
            series.kept.start
        } else {
            series.base_time(kept.start)
        };
        let until = if kept.end == duration as i64 {
            series.kept.end
        } else if whole {
            kept.end.max(0) as u64
        } else {
            series.base_time(kept.end)
        };
        let edit = match timeops::trim(&series.base, &(from..until), self.trim_join(&series.base)) {
            Ok(edit) => edit,
            Err(e) => {
                self.error = Some(format!("Not trimmed: {e:#}"));
                self.trims = Some(series);
                return;
            }
        };
        if edit.recording == self.recording {
            self.trims = Some(series);
            return;
        }

        let lead = edit.map.lead();
        let base_points = path(&series.base, self.absolute);
        let starts_at = |start: u64| -> (f64, f64) {
            if self.is_fixed() {
                return (0.0, 0.0);
            }
            let before = base_points.partition_point(|p| p.event.is_none() || p.t < start);
            base_points
                .get(before.saturating_sub(1))
                .map_or((0.0, 0.0), |p| (p.x, p.y))
        };
        let (was, now) = (starts_at(series.kept.start), starts_at(from));
        let moved = Moved {
            t: (series.kept.start as i64 - series.lead as i64) - (from as i64 - lead as i64),
            x: was.0 - now.0,
            y: was.1 - now.1,
        };
        let back = self.place(moved.back());
        let playhead = series.base_time(self.playhead as i64);

        let points = path(&edit.recording, self.absolute);
        let drawn = with_cuts(&series.sample, &base_points, &(from as i64..until as i64));
        let (carried, sample) = carry_sample(&drawn, &base_points, &points, from, &edit.map);
        let times = |points: &[PathPoint], sample: &[usize]| -> Vec<u64> {
            sample.iter().map(|&i| points[i].t).collect()
        };
        let (old_times, new_times) = (times(&base_points, &drawn), times(&points, &sample));
        for (layout, anchors) in [&mut self.canvas_arrows, &mut self.overlay_arrows]
            .into_iter()
            .zip(&series.arrows)
        {
            let layout = layout.get_mut();
            layout.restore(anchors.clone());
            layout.remap(&old_times, &new_times, &carried);
        }

        let previous = std::mem::replace(&mut self.recording, edit.recording);
        self.remember(previous, Some(back));
        self.new_edit();
        self.analyse();
        self.sample = sample;
        self.move_with(moved);
        self.playhead = edit
            .map
            .map_start(playhead)
            .min(self.recording.duration_us());
        self.selected = series
            .selected
            .and_then(|base| edit.map.event(base))
            .and_then(|index| self.end_at(index));
        if lead > series.lead {
            self.note = Some(format!(
                "It first travels from the corner to where it starts, which adds {:.2} s.",
                seconds(lead)
            ));
        }
        self.trims = Some(TrimSeries {
            kept: from..until,
            lead,
            revision: self.revision,
            ..series
        });
    }

    /// The start or end of the trim at the playhead.
    fn trim_at_playhead(&mut self, side: Side) {
        let (t, end) = (self.playhead as i64, self.recording.duration_us() as i64);
        let kept = match side {
            Side::Start => t..end,
            Side::End => 0..t,
        };
        if kept.end - kept.start < SHORTEST_US {
            self.error = Some("That would leave nothing, so it wasn't trimmed.".into());
        } else {
            self.trim_to(kept);
        }
    }

    /// Follows the preset's Speed and Mouse correction.
    pub fn set_playback(&mut self, speed: f64, correction: MouseCorrection) {
        self.play_speed = speed;
        if correction != self.correction {
            self.correction = correction;
            self.work_out_as_played();
        }
    }

    fn work_out_as_played(&mut self) {
        self.as_played.clear();
        // Steps and chains are shown as they play already.
        if !self.show_as_played || !self.editable || self.correction == MouseCorrection::None {
            return;
        }
        let played = path(&correct(&self.recording, self.correction), self.absolute);
        let kept = sampled(played.len());
        self.as_played = kept
            .into_iter()
            .map(|i| (played[i].x, played[i].y))
            .collect();
    }

    pub fn advance_playback(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.playing {
            if let Some(last) = self.last_frame {
                let step = now.duration_since(last).as_secs_f64() * f64::from(self.speed);
                self.playhead += (step * 1e6) as u64;
            }
            let end = self.recording.duration_us();
            if self.playhead >= end {
                self.playhead = end;
                self.playing = false;
            }
            self.bar.follow(self.playhead);
            ctx.request_repaint();
        }
        self.last_frame = Some(now);
    }

    /// Whether this is showing exactly `recording`, with no edits.
    pub fn matches(&self, recording: &Recording) -> bool {
        self.saved == *recording
    }

    pub fn current(&self) -> &Recording {
        &self.recording
    }

    pub fn set_screens(&mut self, screens: Screens) {
        self.screens = Some(screens);
    }

    pub fn start(&self) -> (f64, f64) {
        self.start
    }

    pub fn set_start(&mut self, start: (f64, f64)) {
        self.start = start;
    }

    fn borders(&self) -> Vec<Border> {
        let Some(screens) = self.screens.as_ref().filter(|_| self.show_monitor) else {
            return Vec::new();
        };
        screens.borders(if self.absolute {
            Placed::Absolute
        } else if self.is_fixed() {
            Placed::Homed
        } else {
            Placed::Relative {
                start: self.start,
                scale: f64::from(self.overlay_scale),
            }
        })
    }

    /// The cross, where it can be dragged to say where the script starts.
    fn cross_at(&self, view: &View, pos: Pos2) -> bool {
        if view.on_overlay || self.is_fixed() || self.tool != Tool::Select {
            return false;
        }
        self.borders().first().is_some_and(|border| {
            let (x, y) = border.centre();
            (view.to_screen(x, y) - pos).length() <= monitor::CROSS_PX
        })
    }

    /// Where a click is shown in a script with no positions, which clicks
    /// wherever the pointer is.
    fn unplaced(&self, view: &View) -> (f64, f64) {
        if view.on_overlay {
            return view.to_world(view.visible.center());
        }
        self.borders()
            .first()
            .map_or((0.0, 0.0), |border| border.centre())
    }

    fn fit_view(&mut self, to: FitTo) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.fit = None;
        self.fit_to = to;
    }

    pub fn set_tool(&mut self, tool: Tool) {
        self.tool = tool;
    }

    pub fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
    }

    /// Where the On screen choice was last drawn, if it was.
    pub fn take_on_screen_choice(&mut self) -> Option<Rect> {
        self.on_screen_choice.take()
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn can_edit(&self) -> bool {
        self.editable && !self.locked
    }

    pub fn has_motion(&self) -> bool {
        self.points.len() >= 2
    }

    fn add_press_at(&mut self, t: u64) {
        match add_press(&self.recording, self.new_input, t, DEFAULT_HOLD_US) {
            Ok(next) => {
                self.error = None;
                self.apply(next);
                self.playhead = t;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    /// Smooths the path. The change is unsaved and can be undone.
    pub fn remove_jitter(&mut self, strength: Smoothing) {
        if !self.has_motion() {
            self.note = Some("This script has no mouse movement to smooth.".into());
            return;
        }
        let next = remove_jitter(&self.recording, self.absolute, strength);
        self.note = Some(if next == self.recording {
            "There was no jitter to remove.".into()
        } else {
            "Jitter removed. Save to keep it, or Undo.".into()
        });
        self.apply(next);
    }

    /// The tool rail, drawn down the left of the canvas or across the overlay's
    /// toolbar.
    fn tool_buttons(&mut self, ui: &mut egui::Ui) {
        for (tool, icon, tip, _) in TOOLS {
            let selected = self.tool == tool;
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
            let visuals = ui.visuals();
            let (fill, colour) = if selected {
                (theme::ACCENT, Color32::WHITE)
            } else if response.hovered() {
                (visuals.widgets.hovered.bg_fill, visuals.text_color())
            } else {
                (Color32::TRANSPARENT, visuals.text_color())
            };
            let painter = ui.painter();
            painter.rect_filled(rect, 6.0, fill);
            paint_icon(painter, rect.shrink(9.0), icon, colour);
            if response.on_hover_text(tip).clicked() {
                self.choose_tool(tool);
            }
        }
    }

    /// Its options are shown in place of a selected press's, so that goes.
    fn choose_tool(&mut self, tool: Tool) {
        self.tool = tool;
        self.selected = None;
    }

    /// Settings for the current tool.
    fn tool_options(&mut self, ui: &mut egui::Ui) {
        match self.tool {
            Tool::Select => {
                ui.label("Bend width");
                ui.add(
                    egui::DragValue::new(&mut self.reach)
                        .range(1..=2000)
                        .suffix(" pts"),
                )
                .on_hover_text("How many points each side move along with the one you drag");
                ui.weak("Drag a line or a click to move it. Shift-drag a click to slide it along the line.");
            }
            Tool::Box => {
                ui.weak("Drag a box around part of the path, or click a stroke. Shift adds, Ctrl takes away, Ctrl+A takes everything.");
            }
            Tool::Pen | Tool::Line => {
                ui.label("While drawing, hold");
                egui::ComboBox::from_id_salt("pen-button")
                    .selected_text(match self.pen_button {
                        None => "nothing",
                        Some(MouseButton::Right) => "right button",
                        Some(_) => "left button",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.pen_button,
                            Some(MouseButton::Left),
                            "left button",
                        );
                        ui.selectable_value(
                            &mut self.pen_button,
                            Some(MouseButton::Right),
                            "right button",
                        );
                        ui.selectable_value(&mut self.pen_button, None, "nothing");
                    });
                ui.label("Speed");
                ui.add(
                    egui::DragValue::new(&mut self.pen_speed)
                        .range(10.0..=100_000.0)
                        .speed(10.0)
                        .suffix(" px/s"),
                );
                ui.label("New lines go");
                egui::ComboBox::from_id_salt("draw-where")
                    .selected_text(if self.draw_at_playhead { "at the playhead" } else { "on the end" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.draw_at_playhead, false, "on the end");
                        ui.selectable_value(&mut self.draw_at_playhead, true, "at the playhead")
                            .on_hover_text("What follows moves later. With After it on stays put, the pointer goes back to where it was");
                    });
            }
            Tool::ErasePath => {
                ui.label("Size");
                ui.add(egui::Slider::new(&mut self.eraser_size, 6.0..=120.0).show_value(false));
                ui.weak("Click a stroke to take it away completely, with its clicks and time, or drag over what should go.");
            }
            Tool::Eraser => {
                ui.label("Size");
                ui.add(egui::Slider::new(&mut self.eraser_size, 6.0..=120.0).show_value(false));
                ui.weak(
                    "The mouse still crosses an erased gap, in a straight line with its button up. Hold Alt to erase completely.",
                );
            }
            Tool::Press => {
                ui.label("Press");
                self.input_combo(ui);
                if ui
                    .button("Add at playhead")
                    .on_hover_text("Adds this press at the current point in the timeline")
                    .clicked()
                {
                    self.add_press_at(self.playhead);
                }
                ui.weak("Click a point on a line to add it there.");
            }
        }
    }

    /// What's selected, and what can be done with it.
    fn selection_options(&mut self, ui: &mut egui::Ui) {
        let ranges = self.selection.ranges().to_vec();
        let long: u64 = ranges.iter().map(|r| r.end - r.start).sum();
        // The fields show the selection's own speed and length until changed.
        if self.fields_for != self.selection {
            self.speed_field = self.current_speed();
            self.length_field = seconds(long);
            self.fields_for = self.selection.clone();
        }
        let passes = match ranges.len() {
            1 => String::new(),
            n => format!(" in {n} passes"),
        };
        ui.label(format!("Selected {:.2} s{passes}", seconds(long)));
        if ui.button("Cut").on_hover_text("Removes it (Del)").clicked() {
            self.erase_selection();
        }
        ui.label("Speed");
        let speed = ui.add(
            egui::DragValue::new(&mut self.speed_field)
                .range(MIN_SPEED..=MAX_SPEED)
                .speed(0.01)
                .max_decimals(2)
                .suffix("x"),
        );
        // Taken once it's let go of: typing, Enter and dragging all end up here.
        let idle = |r: &egui::Response| !r.has_focus() && !r.dragged();
        if idle(&speed) && (self.speed_field - self.current_speed()).abs() > 1e-9 {
            self.set_speed(self.speed_field);
            self.fields_for = Selection::default();
        }
        sticky_menu(ui, "Shape", |ui| {
            ui.weak("Or drag the frame's handles. Arrow keys nudge it.");
            let pivot = self.shape_pivot();
            let mut step = None;
            if ui.button("Flip left to right").clicked() {
                step = Some(Affine::scale(-1.0, 1.0, pivot));
            }
            if ui.button("Flip top to bottom").clicked() {
                step = Some(Affine::scale(1.0, -1.0, pivot));
            }
            if ui.button("Turn 90° clockwise").clicked() {
                step = Some(Affine::rotate(90.0, pivot));
            }
            if ui.button("Turn 90° anticlockwise").clicked() {
                step = Some(Affine::rotate(-90.0, pivot));
            }
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut self.scale_field)
                        .range(5.0..=2000.0)
                        .suffix(" %"),
                );
                if ui.button("Resize").clicked() {
                    let f = self.scale_field / 100.0;
                    step = Some(Affine::scale(f, f, pivot));
                }
            });
            if let Some(step) = step {
                self.shape_by(step);
                ui.close();
            }
        });
        sticky_menu(ui, "Options", |ui| {
            ui.set_min_width(240.0);
            ui.horizontal(|ui| {
                ui.label("Length");
                if ranges.len() != 1 {
                    ui.weak("(one stretch at a time)");
                } else {
                    let length = ui
                        .add(
                            egui::DragValue::new(&mut self.length_field)
                                .range(0.001..=86_400.0)
                                .speed(0.01)
                                .max_decimals(3)
                                .suffix(" s"),
                        )
                        .on_hover_text("How long it takes: changing it changes its speed");
                    let now = seconds(long);
                    if !length.has_focus()
                        && !length.dragged()
                        && self.length_field > 0.0
                        && (self.length_field - now).abs() > 5e-7
                    {
                        self.set_speed(self.current_speed() * now / self.length_field);
                        self.fields_for = Selection::default();
                    }
                }
            });
            ui.checkbox(&mut self.fill, "Fill in movement")
                .on_hover_text(
                    "When slowing down, adds points along lines that would otherwise jump",
                );
            ui.checkbox(&mut self.ripple, "Close up").on_hover_text(
                "On: what follows moves earlier into the gap. Off: the gap stays, as a wait",
            );
            ui.horizontal(|ui| {
            ui.label("After it");
            egui::ComboBox::from_id_salt("after-it")
                .selected_text(if self.stays_put { "stays put" } else { "follows" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.stays_put, true, "stays put")
                        .on_hover_text("What follows keeps its place on screen: the mouse moves back across the gap");
                    ui.selectable_value(&mut self.stays_put, false, "follows")
                        .on_hover_text("What follows carries on from where the erased part began, as suits camera turns");
                });
            });
        });
        if ui
            .button("Clear")
            .on_hover_text("Selects nothing (Esc)")
            .clicked()
        {
            self.selection = Selection::default();
        }
    }

    fn input_combo(&mut self, ui: &mut egui::Ui) {
        egui::ComboBox::from_id_salt("new-input")
            .selected_text(self.new_input.to_string())
            .height(300.0)
            .show_ui(ui, |ui| {
                for (input, label) in input_kinds() {
                    ui.selectable_value(&mut self.new_input, input, label);
                }
            });
    }

    fn shortcuts(&mut self, ui: &egui::Ui, action: &mut Option<Action>, overlay_on: bool) {
        let ctx = ui.ctx();
        // A field that had the keys when this frame began, and let go of them
        // with Enter in it, was sent whatever else was typed with that Enter.
        let escape_only = self.was_typing;
        if self.paused || ctx.wants_keyboard_input() || self.keys_elsewhere {
            return;
        }
        if escape_only && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        self.bar_shortcuts(ctx);
        if !self.can_edit() {
            return;
        }
        for (tool, _, _, key) in TOOLS {
            if ctx.input(|i| i.key_pressed(key) && i.modifiers.is_none()) {
                self.choose_tool(tool);
            }
        }
        let (undo, redo, save) = ctx.input_mut(|i| {
            let mut pressed = |key| {
                i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, key))
            };
            (
                pressed(egui::Key::Z),
                pressed(egui::Key::Y),
                pressed(egui::Key::S),
            )
        });
        if undo {
            self.undo();
        }
        if redo {
            self.redo();
        }
        if save && self.is_dirty() {
            *action = Some(Action::Save(self.recording.clone()));
        }
        let all = ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::A,
            ))
        });
        if all {
            self.select_all();
        }
        let (delete, escape) = ctx.input(|i| {
            (
                i.modifiers.is_none() && i.key_pressed(egui::Key::Delete),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if delete && self.has_selection() {
            self.erase_selection();
        }
        if self.has_selection() {
            let nudge = ctx.input(|i| {
                let by = if i.modifiers.shift { 10.0 } else { 1.0 };
                let mut d = (0.0, 0.0);
                for (key, dx, dy) in [
                    (egui::Key::ArrowLeft, -by, 0.0),
                    (egui::Key::ArrowRight, by, 0.0),
                    (egui::Key::ArrowUp, 0.0, -by),
                    (egui::Key::ArrowDown, 0.0, by),
                ] {
                    if i.key_pressed(key) && !i.modifiers.command {
                        d = (d.0 + dx, d.1 + dy);
                    }
                }
                d
            });
            if nudge != (0.0, 0.0) {
                self.shape_by(Affine::translate(nudge.0, nudge.1));
            }
        }
        // On the overlay, Esc leaves it instead, and just after typing in a field
        // it only leaves the field.
        if escape
            && !overlay_on
            && !self.was_typing
            && self.drag.is_none()
            && self.bar_drag.is_none()
        {
            self.selection = Selection::default();
        }
        for (side, keys) in [
            (Side::Start, [egui::Key::I, egui::Key::OpenBracket]),
            (Side::End, [egui::Key::O, egui::Key::CloseBracket]),
        ] {
            let pressed =
                ctx.input(|i| i.modifiers.is_none() && keys.iter().any(|k| i.key_pressed(*k)));
            if pressed && self.bar_drag.is_none() {
                self.trim_at_playhead(side);
            }
        }
    }

    /// Those that change nothing, so work for steps and chains, and during a run.
    fn bar_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::Key as K;
        let pressed = |key: K| ctx.input(|i| i.key_pressed(key) && i.modifiers.is_none());
        if pressed(K::Space) {
            self.toggle_preview();
        }
        if pressed(K::S) {
            self.split_at_playhead();
        }
        if pressed(K::N) {
            self.bar.snap = !self.bar.snap;
            let state = if self.bar.snap { "on" } else { "off" };
            self.note = Some(format!("Snapping is {state}."));
        }
        let duration = self.recording.duration_us();
        let to = if pressed(K::Home) {
            Some(0)
        } else if pressed(K::End) {
            Some(duration)
        } else if pressed(K::Comma) {
            let before = self
                .recording
                .events
                .partition_point(|e| e.t < self.playhead);
            Some(
                before
                    .checked_sub(1)
                    .map_or(0, |i| self.recording.events[i].t),
            )
        } else if pressed(K::Period) {
            let after = self
                .recording
                .events
                .partition_point(|e| e.t <= self.playhead);
            Some(self.recording.events.get(after).map_or(duration, |e| e.t))
        } else {
            None
        };
        if let Some(t) = to {
            self.playhead = t;
            self.playing = false;
            self.bar.follow(t);
        }
        let zoom = if pressed(K::Equals) || pressed(K::Plus) {
            1.5
        } else if pressed(K::Minus) {
            1.0 / 1.5
        } else {
            return;
        };
        if let Some(g) = self.bar_area {
            self.bar.zoom(&g, zoom, self.playhead as i64, duration);
        }
    }

    fn toggle_preview(&mut self) {
        if !self.playing && self.playhead >= self.recording.duration_us() {
            self.playhead = 0;
        }
        self.playing = !self.playing;
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        is_chain: bool,
        overlay: &mut OverlayMode,
    ) -> Option<Action> {
        self.advance_playback(ui.ctx());
        if *overlay == OverlayMode::Off {
            self.overlay_shown = false;
        }
        let mut action = None;
        self.shortcuts(ui, &mut action, *overlay != OverlayMode::Off);
        self.toolbar(ui, &mut action, is_chain, overlay);
        ui.add_space(2.0);
        ui.horizontal_top(|ui| {
            if self.can_edit() {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.set_width(36.0);
                    self.tool_buttons(ui);
                });
            }
            ui.vertical(|ui| {
                let row = ui.spacing().interact_size.y + 4.0;
                if self.can_edit() {
                    // It's always one row, as selecting mustn't move the canvas.
                    one_row(ui, "editor-options", row, |ui| {
                        if self.selected.is_some() {
                            self.inspector(ui);
                        } else if self.has_selection() {
                            self.selection_options(ui);
                        } else {
                            self.tool_options(ui);
                        }
                    });
                }
                let gap = ui.spacing().item_spacing.y;
                let room = ui.available_height() - row - gap * 3.0;
                let for_bar = (room - CANVAS_MIN).min(room * BAR_SHARE);
                let bar_height = self.bar.layout(self.lanes.rows.len(), for_bar);
                self.canvas(ui, (room - bar_height).max(CANVAS_LEAST));
                one_row(ui, "editor-transport", row, |ui| {
                    self.transport(ui, is_chain, &mut action);
                });
                self.bar_ui(ui, bar_height);
            });
        });
        self.was_typing = ui.ctx().wants_keyboard_input();
        // A gesture whose widget went away. Not one on the canvas or an overlay,
        // which ends with its own pointer.
        if self.gesture.is_some()
            && self.drag.is_none()
            && !ui.input(|i| i.pointer.any_down())
            && !ui.ctx().wants_keyboard_input()
        {
            self.finish_gesture();
        }
        action
    }

    fn toolbar(
        &mut self,
        ui: &mut egui::Ui,
        action: &mut Option<Action>,
        is_chain: bool,
        overlay: &mut OverlayMode,
    ) {
        let narrow = ui.available_width() < NARROW;
        let mut smooth = None;
        let mut on_screen = None;
        ui.horizontal_wrapped(|ui| {
            if self.can_edit() {
                let dirty = self.is_dirty();
                let save = if dirty {
                    egui::Button::new(RichText::new("Save").color(Color32::WHITE)).fill(theme::ACCENT)
                } else {
                    egui::Button::new("Saved")
                };
                if ui
                    .add_enabled(dirty, save)
                    .on_hover_text("Ctrl+S. The previous version is kept as a backup.")
                    .clicked()
                {
                    *action = Some(Action::Save(self.recording.clone()));
                }
                if ui.add_enabled(self.can_undo(), egui::Button::new("Undo")).on_hover_text("Ctrl+Z").clicked() {
                    self.undo();
                }
                if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Redo")).on_hover_text("Ctrl+Y").clicked() {
                    self.redo();
                }
                if ui.add_enabled(dirty, egui::Button::new("Discard")).clicked() {
                    self.revert();
                }
                ui.separator();
                let mut editing = |ui: &mut egui::Ui, action: &mut Option<Action>| {
                ui.menu_button("Remove jitter", |ui| {
                    for (label, strength) in [
                        ("Light", Smoothing::Light),
                        ("Medium", Smoothing::Medium),
                        ("Strong", Smoothing::Strong),
                    ] {
                        if ui.button(label).clicked() {
                            smooth = Some(strength);
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text("Smooths hand shake. Clicks stay exactly where they are.");
                ui.menu_button("Convert to math", |ui| {
                    if ui
                        .button("Straight lines")
                        .on_hover_text("Joins each click and key press with a straight line")
                        .clicked()
                    {
                        *action = Some(Action::ConvertMath(Style::Lines));
                        ui.close();
                    }
                    if ui
                        .button("Curves")
                        .on_hover_text("Joins them with smooth curves that follow your movement")
                        .clicked()
                    {
                        *action = Some(Action::ConvertMath(Style::Curves));
                        ui.close();
                    }
                });
                };
                if narrow {
                    ui.menu_button("Edit", |ui| editing(ui, action));
                } else {
                    editing(ui, action);
                }
            } else if is_chain {
                ui.label("A chain can be previewed here. To change it, open one of its parts.");
            } else if self.locked {
                ui.label("Editing is off while a run or recording is active.");
            } else {
                ui.label("Math steps can be previewed here.");
                if ui
                    .button("Convert to a drawing")
                    .on_hover_text("Lets you draw on it and drag it. The steps are kept in preset.toml.bak.")
                    .clicked()
                {
                    *action = Some(Action::ConvertSteps);
                }
            }
            ui.separator();
            let can_edit = self.can_edit();
            let choices = |ui: &mut egui::Ui, overlay: &mut OverlayMode| {
                ui.selectable_value(overlay, OverlayMode::Off, "Off");
                ui.selectable_value(overlay, OverlayMode::View, "View").on_hover_text(
                    "Draws the script over your screen at true size. Clicks go through to whatever is underneath.",
                );
                if can_edit {
                    ui.selectable_value(overlay, OverlayMode::Edit, "Edit")
                        .on_hover_text("Edit the lines on your screen at true size");
                }
            };
            if narrow {
                let now = match *overlay {
                    OverlayMode::Off => "Screen: off",
                    OverlayMode::View => "Screen: view",
                    OverlayMode::Edit => "Screen: edit",
                };
                // One button, as wrapping would push the bar off a small window.
                ui.menu_button(now, |ui| choices(ui, overlay));
            } else {
                ui.label("On screen:");
                let shown = ui.scope(|ui| choices(ui, overlay));
                on_screen = Some(shown.response.rect);
            }
        });
        self.on_screen_choice = on_screen;
        if let Some(strength) = smooth {
            self.remove_jitter(strength);
        }
    }

    pub fn chain_links(&mut self, ui: &mut egui::Ui, parts: &[String]) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Open a part:");
            for part in parts {
                if ui.button(part).clicked() {
                    action = Some(Action::OpenPreset(part.clone()));
                }
            }
        });
        action
    }

    fn transport(&mut self, ui: &mut egui::Ui, is_chain: bool, action: &mut Option<Action>) {
        let label = if self.playing { "Pause" } else { "Preview" };
        if ui
            .button(label)
            .on_hover_text("Space. Shows the script running. No input is sent.")
            .clicked()
        {
            self.toggle_preview();
        }
        if ui.button("Start").on_hover_text("Home").clicked() {
            self.playhead = 0;
            self.playing = false;
            self.bar.follow(0);
        }
        ui.add(
            egui::DragValue::new(&mut self.speed)
                .speed(0.05)
                .range(0.1..=10.0)
                .suffix("x"),
        )
        .on_hover_text("How fast Preview goes");
        if ui
            .button("Fit")
            .on_hover_text("Shows all of the script, and the monitor if it's on. Scroll to zoom; drag empty space to pan")
            .clicked()
        {
            self.fit_view(FitTo::Everything);
            self.bar.fit(self.recording.duration_us());
        }
        self.view_menu(ui);
        ui.separator();
        let duration = self.recording.duration_us();
        if let Some(BarDrag::Trim { kept, side, .. }) = &self.bar_drag {
            let mut text = format!(
                "Keep {:.2} to {:.2} s",
                kept.start as f64 / 1e6,
                kept.end as f64 / 1e6
            );
            if let (Side::Start, Some((_, lead))) = (side, self.travel_for(kept)) {
                text += &format!(", plus {:.2} s travelling there", seconds(lead));
            }
            ui.label(RichText::new(text).color(bar::TRIM).strong());
            return;
        }
        ui.label(format!(
            "{:.2} / {:.2} s",
            seconds(self.playhead),
            seconds(duration)
        ))
        .on_hover_text("The playhead, and how long one loop is");
        if (self.play_speed - 1.0).abs() > 1e-9 && self.play_speed > 0.0 {
            ui.weak(format!(
                "plays in {:.2} s",
                seconds(duration) / self.play_speed
            ))
            .on_hover_text("At this preset's Speed, from Playback");
        }
        self.drift(ui, is_chain, action);
        let held = held_at(&self.presses, self.playhead);
        if !held.is_empty() {
            let names: Vec<String> = held.iter().map(|i| i.to_string()).collect();
            ui.label(
                RichText::new(format!("Held: {}", names.join(", ")))
                    .color(colour32(STROKE_HELD))
                    .strong(),
            );
        }
    }

    /// Where a loop leaves the pointer, from what's being edited. Screen
    /// positions and homed scripts can't drift.
    fn drift(&self, ui: &mut egui::Ui, is_chain: bool, action: &mut Option<Action>) {
        if self.is_fixed() || self.points.len() < 2 {
            return;
        }
        let end = self.points[self.points.len() - 1];
        let net = (end.x as i64, end.y as i64);
        let cancelled = self.correction == MouseCorrection::CloseLoop;
        let (text, colour) = match (self.correction, net) {
            (MouseCorrection::Remove, _) => ("Movement removed".to_string(), theme::GREEN),
            (_, (0, 0)) if !cancelled => ("No drift".to_string(), theme::GREEN),
            (_, (0, 0)) => ("Drift cancelled".to_string(), theme::GREEN),
            (_, net) if cancelled => (
                format!("Drift cancelled (was {})", describe_net(net)),
                theme::GREEN,
            ),
            (_, net) => (format!("Drift {}", describe_net(net)), theme::AMBER),
        };
        let changeable = (self.editable || is_chain)
            && self.can_change()
            && self.mode == MouseMode::Relative
            && self.correction != MouseCorrection::Remove
            && (cancelled || net != (0, 0));
        let tip = "How far each loop ends from where it began, which adds up when it repeats";
        if !changeable {
            ui.label(RichText::new(text).color(colour))
                .on_hover_text(tip);
            return;
        }
        ui.menu_button(RichText::new(text).color(colour), |ui| {
            let (label, to) = if cancelled {
                ("Stop cancelling the drift", MouseCorrection::None)
            } else {
                ("Cancel the drift", MouseCorrection::CloseLoop)
            };
            if ui
                .button(label)
                .on_hover_text("Sets Mouse correction. The recording itself isn't changed.")
                .clicked()
            {
                *action = Some(Action::Correct(to));
                ui.close();
            }
        })
        .response
        .on_hover_text(tip);
    }

    fn can_change(&self) -> bool {
        !self.locked && !self.paused
    }

    /// Where trimming to `kept` would first travel to, and for how long.
    fn travel_for(&self, kept: &Range<i64>) -> Option<((f64, f64), u64)> {
        let join = self.trim_join(&self.recording);
        if join == Join::Meet || kept.start <= 0 {
            return None;
        }
        let before = self.points.partition_point(|p| p.t < kept.start as u64);
        let p = self.points.get(before.checked_sub(1)?)?;
        let lead = join.lead_to((p.x as i64, p.y as i64));
        (lead > 0).then_some(((p.x, p.y), lead))
    }

    fn view_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("View", |ui| {
            ui.set_min_width(250.0);
            ui.checkbox(&mut self.show_arrows, "Arrows")
                .on_hover_text("Shows which way the mouse moves along each line");
            ui.checkbox(&mut self.show_monitor, "Monitor")
                .on_hover_text("Its borders and centre. Its size is in Settings");
            let mut changed = false;
            if self.editable && self.correction != MouseCorrection::None {
                changed = ui
                    .checkbox(&mut self.show_as_played, "As played")
                    .on_hover_text("Faintly draws the path after Mouse correction, behind")
                    .changed();
            }
            ui.horizontal(|ui| {
                ui.label("Labels");
                for (mode, name, tip) in [
                    (Labels::All, "all", "Every press that fits without covering another"),
                    (Labels::NearPointer, "near the pointer", "Only presses near the pointer or being played"),
                    (Labels::None, "none", "Only the selected press"),
                ] {
                    ui.selectable_value(&mut self.labels, mode, name).on_hover_text(tip);
                }
            });
            ui.checkbox(&mut self.bar.snap, "Snapping")
                .on_hover_text("N. Handles and bars' ends snap to what's near them");
            if changed {
                self.work_out_as_played();
            }
            if ui.button("Fit just the script").clicked() {
                self.fit_view(FitTo::Script);
                ui.close();
            }
            if self.show_monitor && !self.is_fixed() {
                ui.separator();
                ui.weak("Starts this far from the monitor's centre:");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut self.start.0).prefix("x ").max_decimals(0));
                    ui.add(egui::DragValue::new(&mut self.start.1).prefix("y ").max_decimals(0));
                    if ui.button("Centre").clicked() {
                        self.start = (0.0, 0.0);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Scale");
                    ui.add(
                        egui::DragValue::new(&mut self.overlay_scale)
                            .speed(0.01)
                            .range(0.05..=20.0)
                            .suffix("x"),
                    );
                });
                ui.weak("Or drag the cross with Select. One count is one pixel only without pointer acceleration, and in games that capture the cursor this only gives a sense of size.");
            }
        });
    }

    fn compute_fit(&self, rect: Rect) -> ((f64, f64), f64) {
        let script = self.points.iter().map(|p| (p.x, p.y));
        let mut extent: Vec<(f64, f64)> = script.collect();
        let blank = extent.len() < 2;
        let with_monitor = match self.fit_to {
            // A blank page opens at true size, so what's drawn on it is what plays.
            FitTo::Opened => !blank,
            FitTo::Everything => true,
            FitTo::Script => false,
        };
        if with_monitor {
            for border in self.borders() {
                extent.extend([border.min, border.max]);
            }
        }
        if extent.len() < 2 {
            let start = extent.first().copied().unwrap_or((0.0, 0.0));
            return (start, 1.0);
        }
        let (mut min_x, mut max_x, mut min_y, mut max_y) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for (x, y) in extent {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        let span_x = (max_x - min_x).max(1.0);
        let span_y = (max_y - min_y).max(1.0);
        let scale = (f64::from(rect.width() - 80.0) / span_x)
            .min(f64::from(rect.height() - 80.0) / span_y)
            .clamp(0.01, 4.0);
        (((min_x + max_x) / 2.0, (min_y + max_y) / 2.0), scale)
    }

    pub fn make_view(&mut self, rect: Rect) -> View {
        let (centre, scale) = match self.fit {
            Some(fit) => fit,
            None => {
                let fit = self.compute_fit(rect);
                self.fit = Some(fit);
                fit
            }
        };
        View {
            anchor: rect.center() + self.pan,
            centre,
            scale: scale * f64::from(self.zoom),
            visible: rect,
            on_overlay: false,
        }
    }

    /// The view mapping path coordinates to the overlay, at true size. `window`
    /// is the overlay's top-left in screen pixels, `screen` the whole desktop, and
    /// `px_per_unit` the surface's pixels per unit: 1 on the native window, and the
    /// display scale under egui, which works in points.
    pub fn overlay_view(
        &mut self,
        window: (f64, f64),
        screen: (f64, f64, f64, f64),
        px_per_unit: f64,
    ) -> View {
        self.overlay_shown = true;
        let fixed = self.is_fixed();
        let (origin, scale) = if fixed {
            let origin = if self.absolute {
                (0.0, 0.0)
            } else {
                (screen.0, screen.1)
            };
            (origin, 1.0)
        } else {
            let origin = match &self.screens {
                Some(screens) => screens.start_on_desktop(self.start),
                None => (
                    screen.0 + screen.2 / 2.0 + self.start.0,
                    screen.1 + screen.3 / 2.0 + self.start.1,
                ),
            };
            (origin, f64::from(self.overlay_scale))
        };
        View {
            anchor: Pos2::new(
                ((origin.0 - window.0) / px_per_unit) as f32,
                ((origin.1 - window.1) / px_per_unit) as f32,
            ),
            centre: (0.0, 0.0),
            scale: scale / px_per_unit,
            visible: Rect::from_min_size(
                Pos2::new(
                    ((screen.0 - window.0) / px_per_unit) as f32,
                    ((screen.1 - window.1) / px_per_unit) as f32,
                ),
                Vec2::new(
                    (screen.2 / px_per_unit) as f32,
                    (screen.3 / px_per_unit) as f32,
                ),
            ),
            on_overlay: true,
        }
    }

    /// Where a press's marker goes. A script with no positions clicks wherever
    /// the pointer is, so on the overlay that's shown at the middle of the screen.
    fn marker_place(&self, view: &View, t: u64) -> (f64, f64) {
        if self.absolute && self.points.is_empty() {
            return self.unplaced(view);
        }
        exact_position_at(&self.points, t)
    }

    /// The press marker at a screen position, if any: the event's index.
    fn marker_at(&self, view: &View, pos: Pos2, radius: f32) -> Option<usize> {
        let mut best = None;
        let mut best_d = radius * radius;
        for p in &self.presses {
            for (index, t) in [(Some(p.down), p.down_t), (p.up, p.up_t)] {
                let Some(index) = index else { continue };
                let (x, y) = self.marker_place(view, t);
                let d = (view.to_screen(x, y) - pos).length_sq();
                if d <= best_d {
                    best_d = d;
                    best = Some(index);
                }
            }
        }
        best
    }

    /// The path point or segment at a screen position.
    fn path_hit(&self, view: &View, pos: Pos2) -> Option<(usize, Option<f64>)> {
        let limit = GRAB_PX * GRAB_PX;
        let mut best: Option<(usize, f32, f32)> = None;
        for (i, w) in self.points.windows(2).enumerate() {
            let (a, b) = (
                view.to_screen(w[0].x, w[0].y),
                view.to_screen(w[1].x, w[1].y),
            );
            let (d, f) = nearest_on_segment(pos, a, b);
            if d <= limit && best.is_none_or(|(_, bd, _)| d < bd) {
                best = Some((i, d, f));
            }
        }
        let (segment, _, f) = best?;
        let a = view.to_screen(self.points[segment].x, self.points[segment].y);
        let b = view.to_screen(self.points[segment + 1].x, self.points[segment + 1].y);
        // Close to an existing point: use it. Otherwise a new one is needed.
        if (a - pos).length() <= GRAB_PX && segment > 0 {
            Some((segment, None))
        } else if (b - pos).length() <= GRAB_PX {
            Some((segment + 1, None))
        } else {
            Some((segment, Some(f64::from(f))))
        }
    }

    fn time_at_hit(&self, point: usize, split: Option<f64>) -> u64 {
        let p = self.points[point];
        match split {
            Some(f) => {
                let end = self.points.get(point + 1).map_or(p.t, |n| n.t);
                p.t + ((end - p.t) as f64 * f) as u64
            }
            None => p.t,
        }
    }

    fn canvas(&mut self, ui: &mut egui::Ui, height: f32) {
        let size = Vec2::new(ui.available_width(), height);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        // A fixed id, or anything appearing above the canvas would end its drag.
        let response = ui.interact(
            rect,
            egui::Id::new("editor-canvas"),
            Sense::click_and_drag(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 6.0, ui.visuals().extreme_bg_color);
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.zoom = (self.zoom * (1.0 + scroll * 0.002)).clamp(0.1, 40.0);
            }
        }
        let panning = response.dragged_by(egui::PointerButton::Middle)
            || response.dragged_by(egui::PointerButton::Secondary);
        // Not under an edit, which would follow the canvas as it moved.
        if panning && !ui.input(|i| i.pointer.primary_down()) {
            self.pan += response.drag_delta();
        }
        let view = self.make_view(rect);
        self.pointer_input(&Pointer::from_response(&response), &view, Surface::Canvas);
        let view = self.make_view(rect);
        self.paint_grid(&painter, rect, &view, ui.visuals().faint_bg_color);
        self.scene(&view).paint(&painter, 1.0);
        self.hover_cursor(ui);
        self.paint_status(&painter, rect, ui.visuals().extreme_bg_color);
        if self.points.len() < 2 && self.presses.is_empty() && self.drag.is_none() {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                if self.can_edit() {
                    "Nothing here yet. Press Record, or draw with the pen."
                } else {
                    "No mouse movement"
                },
                FontId::proportional(15.0),
                ui.visuals().weak_text_color(),
            );
        }
    }

    /// The note or error, over the canvas. A label would push the canvas down
    /// when it came, and back up when it went.
    fn paint_status(&self, painter: &egui::Painter, canvas: Rect, back: Color32) {
        let error = self.error.as_ref().map(|e| (e, theme::RED));
        let note = self.note.as_ref().map(|n| (n, theme::GREEN));
        let Some((text, colour)) = error.or(note) else {
            return;
        };
        let width = canvas.width() - 24.0;
        let galley = painter.layout(text.clone(), FontId::proportional(13.0), colour, width);
        let at = canvas.min + Vec2::splat(10.0);
        let plate = Rect::from_min_size(at, galley.size()).expand2(Vec2::new(6.0, 3.0));
        painter.rect_filled(plate, 4.0, back.gamma_multiply(0.9));
        painter.galley(at, galley, colour);
    }

    /// Faint squares, like graph paper, every 100 mouse counts.
    fn paint_grid(&self, painter: &egui::Painter, rect: Rect, view: &View, colour: Color32) {
        let spacing = 100.0 * view.scale;
        if spacing < 12.0 {
            return;
        }
        let stroke = Stroke::new(1.0_f32, colour);
        let origin = view.to_screen(0.0, 0.0);
        let first_x = rect.left() + (origin.x - rect.left()).rem_euclid(spacing as f32);
        let first_y = rect.top() + (origin.y - rect.top()).rem_euclid(spacing as f32);
        let mut x = first_x;
        while x < rect.right() {
            painter.line_segment(
                [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                stroke,
            );
            x += spacing as f32;
        }
        let mut y = first_y;
        while y < rect.bottom() {
            painter.line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                stroke,
            );
            y += spacing as f32;
        }
    }

    pub fn hover_cursor(&self, ui: &egui::Ui) {
        if !self.can_edit() || self.hover.is_none() {
            return;
        }
        let icon = match self.tool {
            Tool::Select => egui::CursorIcon::Default,
            Tool::Box => egui::CursorIcon::Cell,
            Tool::Pen | Tool::Line | Tool::Press | Tool::Eraser | Tool::ErasePath => {
                egui::CursorIcon::Crosshair
            }
        };
        ui.ctx().set_cursor_icon(icon);
    }

    /// Handles a pointer update on any surface.
    pub fn pointer_input(&mut self, p: &Pointer, view: &View, surface: Surface) {
        if self.paused {
            self.hover = None;
            // Whatever was under way ends where it was.
            self.finish_drag();
            return;
        }
        self.hover = p.pos;
        self.alt = p.alt;
        if p.started {
            self.begin_drag(p, view);
            self.playing = false;
        }
        if p.dragging {
            self.drag_shift = p.shift;
            if let Some(pos) = p.pos {
                self.continue_drag(pos, p.delta, view, surface);
            }
        }
        if p.stopped {
            // The pointer can move in the frame it lets go.
            let editing = !matches!(self.drag, Some(Drag::Pan) | None);
            if let (Some(pos), true) = (p.pos, editing && !p.dragging) {
                self.continue_drag(pos, Vec2::ZERO, view, surface);
            }
            if let Some(Drag::Box { from, to, how }) = self.drag {
                self.drag = None;
                self.select_box(Rect::from_two_pos(from, to), how, view);
            }
            self.finish_drag();
        }
        if p.clicked {
            if let Some(pos) = p.pos {
                self.alt = p.alt;
                self.click_keys = (p.shift, p.ctrl);
                self.click(pos, view);
            }
        }
    }

    fn begin_drag(&mut self, p: &Pointer, view: &View) {
        // Where the press began: by the time a drag is recognised, the pointer may
        // already have left whatever it was grabbing.
        let Some(pos) = p.press_origin.or(p.pos) else {
            return;
        };
        let on_cross = self.cross_at(view, pos)
            && (!self.can_edit()
                || self.marker_at(view, pos, GRAB_PX).is_none()
                    && self.path_hit(view, pos).is_none());
        if on_cross {
            self.drag = Some(Drag::Start {
                base: self.start,
                grab: view.to_world(pos),
            });
            return;
        }
        if !self.can_edit() {
            self.drag = Some(Drag::Pan);
            return;
        }
        self.error = None;
        self.note = None;
        // Said at once, not after the whole line's been drawn.
        if matches!(self.tool, Tool::Pen | Tool::Line) && self.refuse_unplayable_drawing() {
            return;
        }
        if let Some(grip) = self.grip_at(view, pos) {
            if let Some(frame) = self.selection_frame(view) {
                self.finish_gesture();
                if self.holds_start() && grip == Grip::Inside {
                    self.drag = Some(Drag::Start {
                        base: self.start,
                        grab: view.to_world(pos),
                    });
                    return;
                }
                self.drag = Some(Drag::Shape {
                    grip,
                    grab: pos,
                    frame,
                    before: self.recording.clone(),
                    picked: self.selection.clone(),
                    now: Affine::IDENTITY,
                });
                return;
            }
        }
        self.drag = Some(match self.tool {
            Tool::Select | Tool::Press => {
                if let Some(index) = self.marker_at(view, pos, GRAB_PX) {
                    self.selected = self.end_at(index);
                    self.begin_marker_drag(index, p.shift, view, pos)
                } else if let Some((point, split)) = self.path_hit(view, pos) {
                    self.begin_path_drag(point, split, view, pos)
                } else if p.shift && self.tool == Tool::Select {
                    Drag::Box {
                        from: pos,
                        to: pos,
                        how: Combine::Replace,
                    }
                } else {
                    Drag::Pan
                }
            }
            Tool::Box => Drag::Box {
                from: pos,
                to: pos,
                how: Combine::from_keys(p.shift, p.ctrl),
            },
            Tool::Pen => Drag::Stroke {
                points: vec![view.to_world(pos)],
                straight: false,
            },
            Tool::Line => Drag::Stroke {
                points: vec![view.to_world(pos)],
                straight: true,
            },
            Tool::Eraser if !p.alt => {
                self.begin_gesture();
                self.erase_along(Brush::new(pos, pos, self.eraser_size), view);
                Drag::Erase { last: pos }
            }
            Tool::Eraser | Tool::ErasePath => {
                let mut marked = Selection::default();
                self.mark_brushed(&mut marked, Brush::new(pos, pos, self.eraser_size), view);
                Drag::EraseWhole { last: pos, marked }
            }
        });
    }

    /// Adds what a brush passed over to what's to be erased completely: the time
    /// each brushed segment's end owns, and any click under it.
    fn mark_brushed(&self, marked: &mut Selection, brush: Brush, view: &View) {
        let duration = self.recording.duration_us();
        let owned = |point: usize| -> Option<Range<u64>> {
            let from = self.points.get(point)?.t;
            let to = self.points.get(point + 1).map_or(duration, |p| p.t);
            Some(from..to.max(from + 1))
        };
        let mut ranges: Vec<Range<u64>> = self
            .brushed_all(&brush, view)
            .iter()
            .filter_map(|part| {
                let from = owned(part.first + 1)?.start;
                let to = owned(part.last + 1).map_or(duration, |r| r.end);
                Some(from..to)
            })
            .collect();
        for i in self.clicks_under(&brush, view) {
            let t = self.recording.events[i].t;
            let next = self.points.partition_point(|p| p.t <= t);
            let to = self.points.get(next).map_or(duration, |p| p.t);
            ranges.push(t..to.max(t + 1));
        }
        *marked = marked.union(&Selection::new(ranges, duration), duration);
    }

    /// The whole stroke under a point, with the press or release that starts
    /// it, to be erased completely.
    fn whole_stroke_at(&self, pos: Pos2, view: &View) -> Option<Range<u64>> {
        let all = selection::strokes(&self.recording, &self.points);
        let hit = |r: &Range<u64>| {
            let from = self
                .points
                .partition_point(|p| p.t < r.start)
                .saturating_sub(1);
            let to = self
                .points
                .partition_point(|p| p.t < r.end.max(r.start + 1));
            self.points[from..to.min(self.points.len())]
                .windows(2)
                .any(|w| {
                    let (a, b) = (
                        view.to_screen(w[0].x, w[0].y),
                        view.to_screen(w[1].x, w[1].y),
                    );
                    nearest_on_segment(pos, a, b).0 <= GRAB_PX
                })
        };
        let r = all.into_iter().find(hit)?;
        // Back to a press or release just before its first move, which goes too.
        let first = self.points.partition_point(|p| p.t < r.start);
        let before = first.checked_sub(1).map_or(0, |i| self.points[i].t);
        let start = self
            .recording
            .events
            .iter()
            .filter(|e| {
                matches!(e.event, InputEvent::Key { .. } | InputEvent::Button { .. })
                    && before < e.t
                    && e.t <= r.start
            })
            .map(|e| e.t)
            .min()
            .unwrap_or(r.start);
        Some(start..r.end)
    }

    /// Takes stretches out completely, with their time: what follows moves back
    /// across the gap when After it is stays put, or carries on from it.
    fn erase_completely(&mut self, marked: &Selection) {
        if marked.is_empty() || !self.can_edit() {
            return;
        }
        let keep = std::mem::replace(&mut self.selection, marked.clone());
        let ripple = std::mem::replace(&mut self.ripple, true);
        self.erase_selection();
        self.ripple = ripple;
        if self.error.is_some() {
            self.selection = keep;
        }
    }

    /// Dragging a click moves where it happens on screen, bending the line to
    /// reach it. With Shift, it instead slides along the line to a new moment.
    fn begin_marker_drag(&mut self, index: usize, shift: bool, view: &View, pos: Pos2) -> Drag {
        let t = self.recording.events[index].t;
        let after = self.points.partition_point(|q| q.t <= t);
        let point = after.saturating_sub(1);
        let movable = self.points.get(point).is_some_and(|q| q.event.is_some());
        if shift || !movable {
            if let Some(end) = self.selected {
                self.begin_retime(end);
            }
            return Drag::Event;
        }
        self.begin_gesture();
        Drag::Path {
            base: self.recording.clone(),
            base_points: self.points.clone(),
            patched: true,
            point,
            grab: view.to_world(pos),
        }
    }

    fn continue_drag(&mut self, pos: Pos2, delta: Vec2, view: &View, surface: Surface) {
        match self.drag.take() {
            Some(Drag::Path {
                base,
                base_points,
                mut patched,
                point,
                grab,
            }) => {
                let (wx, wy) = view.to_world(pos);
                let (dx, dy) = (wx - grab.0, wy - grab.1);
                match &self.gesture {
                    // Back where it began, with no point added to grab it by.
                    Some(began) if dx == 0.0 && dy == 0.0 => {
                        self.recording = began.clone();
                        self.analyse();
                        patched = false;
                    }
                    _ => {
                        let bent = drag_path_on(
                            &base,
                            self.absolute,
                            &base_points,
                            point,
                            dx,
                            dy,
                            self.reach,
                        );
                        self.recording = bent.recording;
                        match bent.moved {
                            // Only the bent points change, so only they're redone,
                            // and the rest waits for the release.
                            Some(m) if patched => {
                                for (i, (x, y)) in m.window.zip(m.to) {
                                    (self.points[i].x, self.points[i].y) = (x, y);
                                }
                                self.revision += 1;
                            }
                            Some(_) => {
                                self.analyse();
                                patched = true;
                            }
                            None => {
                                self.analyse();
                                patched = false;
                            }
                        }
                    }
                }
                self.playhead = self.points.get(point).map_or(self.playhead, |p| p.t);
                self.drag = Some(Drag::Path {
                    base,
                    base_points,
                    patched,
                    point,
                    grab,
                });
            }
            Some(Drag::Event) => {
                let (wx, wy) = view.to_world(pos);
                let t = self
                    .points
                    .iter()
                    .min_by(|a, b| {
                        let da = (a.x - wx).powi(2) + (a.y - wy).powi(2);
                        let db = (b.x - wx).powi(2) + (b.y - wy).powi(2);
                        da.total_cmp(&db)
                    })
                    .map_or(0, |p| p.t);
                self.retime_to(t);
                self.drag = Some(Drag::Event);
            }
            Some(Drag::Stroke {
                mut points,
                straight,
            }) => {
                let at = view.to_world(pos);
                if straight {
                    points.truncate(1);
                    points.push(at);
                } else if points
                    .last()
                    .is_none_or(|l| (l.0 - at.0).hypot(l.1 - at.1) * view.scale >= 1.5)
                {
                    points.push(at);
                }
                self.drag = Some(Drag::Stroke { points, straight });
            }
            Some(Drag::EraseWhole { last, mut marked }) => {
                if pos != last {
                    self.mark_brushed(&mut marked, Brush::new(last, pos, self.eraser_size), view);
                }
                self.drag = Some(Drag::EraseWhole { last: pos, marked });
            }
            Some(Drag::Erase { last }) => {
                // All along the way, as the pointer skips and would leave bits between.
                if pos != last {
                    self.erase_along(Brush::new(last, pos, self.eraser_size), view);
                }
                self.drag = Some(Drag::Erase { last: pos });
            }
            Some(Drag::Box { from, how, .. }) => {
                self.drag = Some(Drag::Box { from, to: pos, how });
            }
            Some(Drag::Shape {
                grip,
                grab,
                frame,
                before,
                picked,
                ..
            }) => {
                let shift = self.click_keys.0 || self.drag_shift;
                let step = self.gesture(view, grip, grab, frame, pos, shift);
                if let Err(e) = self.shape(&step, true) {
                    self.error = Some(format!("Not changed: {e}"));
                }
                self.drag = Some(Drag::Shape {
                    grip,
                    grab,
                    frame,
                    before,
                    picked,
                    now: step,
                });
            }
            Some(Drag::Start { base, grab }) => {
                let (x, y) = view.to_world(pos);
                let scale = f64::from(self.overlay_scale);
                self.start = (base.0 - (x - grab.0) * scale, base.1 - (y - grab.1) * scale);
                self.drag = Some(Drag::Start { base, grab });
            }
            Some(Drag::Pan) => {
                match surface {
                    Surface::Canvas => self.pan += delta,
                    // On screen, this slides the drawing to where the script
                    // will start. Screen positions are fixed.
                    Surface::Overlay { px_per_unit } => {
                        if !self.is_fixed() {
                            self.start.0 += f64::from(delta.x * px_per_unit);
                            self.start.1 += f64::from(delta.y * px_per_unit);
                        }
                    }
                }
                self.drag = Some(Drag::Pan);
            }
            None => {}
        }
    }

    fn finish_drag(&mut self) {
        match self.drag.take() {
            Some(Drag::Stroke { points, .. }) => self.add_stroke(&points),
            Some(Drag::Path { .. }) => {
                // What waited for the release: all that follows from the path.
                self.analyse();
                self.finish_gesture();
            }
            Some(Drag::Event | Drag::Erase { .. }) => self.finish_gesture(),
            Some(Drag::EraseWhole { marked, .. }) => self.erase_completely(&marked),
            Some(Drag::Shape {
                before,
                picked,
                now,
                ..
            }) => {
                // Back to where it began, then the real thing, as one undo.
                self.recording = before;
                self.selection = picked.clone();
                self.analyse();
                if let Some(series) = &mut self.shapes {
                    series.revision = self.revision;
                    series.left = picked;
                }
                if now != Affine::IDENTITY {
                    if let Err(e) = self.shape(&now, false) {
                        self.error = Some(format!("Not changed: {e}"));
                    }
                }
            }
            Some(Drag::Pan | Drag::Start { .. } | Drag::Box { .. }) | None => {}
        }
    }

    /// Takes what's in a box on screen.
    fn select_box(&mut self, rect: Rect, how: Combine, view: &View) {
        let duration = self.recording.duration_us();
        let near = rect.expand(BOX_SLACK_PX);
        let screen = |p: &PathPoint| view.to_screen(p.x, p.y);
        let boxed = selection::boxed(
            &self.points,
            |p| rect.contains(screen(p)),
            |p| near.contains(screen(p)),
            duration,
        );
        self.combine(boxed, how);
    }

    fn combine(&mut self, picked: Selection, how: Combine) {
        let duration = self.recording.duration_us();
        self.selection = match how {
            Combine::Replace => picked,
            Combine::Add => self.selection.union(&picked, duration),
            Combine::Remove => self.selection.minus(&picked, duration),
        };
        self.selected = None;
    }

    /// Takes the stroke under the pointer. Clicking again takes the next one
    /// lying there, so strokes on top of each other can each be had.
    fn select_stroke(&mut self, pos: Pos2, how: Combine, view: &View) {
        let duration = self.recording.duration_us();
        let all = selection::strokes(&self.recording, &self.points);
        let hit = |r: &Range<u64>| {
            let from = self.points.partition_point(|p| p.t < r.start);
            let to = self
                .points
                .partition_point(|p| p.t < r.end.max(r.start + 1));
            let from = from.saturating_sub(1);
            self.points[from..to.min(self.points.len())]
                .windows(2)
                .any(|w| {
                    let (a, b) = (
                        view.to_screen(w[0].x, w[0].y),
                        view.to_screen(w[1].x, w[1].y),
                    );
                    let (d, _) = nearest_on_segment(pos, a, b);
                    d <= GRAB_PX
                })
        };
        let under: Vec<Range<u64>> = all.into_iter().filter(hit).collect();
        if under.is_empty() {
            if how == Combine::Replace {
                self.selection = Selection::default();
            }
            return;
        }
        let now = self.selection.ranges();
        let next = match under.iter().position(|r| now == std::slice::from_ref(r)) {
            Some(i) if how == Combine::Replace => under[(i + 1) % under.len()].clone(),
            _ => under[0].clone(),
        };
        self.combine(Selection::new([next], duration), how);
    }

    /// Takes the whole script.
    pub fn select_all(&mut self) {
        self.selection = Selection::all(self.recording.duration_us());
        self.selected = None;
    }

    pub fn has_selection(&self) -> bool {
        !self.selection.is_empty()
    }

    /// Erases what's selected, closing up the time. What follows keeps its place
    /// on screen unless **After it** is Follows, by travelling across the gap.
    pub fn erase_selection(&mut self) {
        if !self.can_edit() || self.selection.is_empty() {
            return;
        }
        self.finish_gesture();
        self.error = None;
        self.note = None;
        let join = if self.stays_put && !self.absolute {
            Join::Travel {
                counts_per_sec: follow_core::trace::SAFE_RELATIVE_SPEED / self.play_speed.max(0.01),
            }
        } else {
            Join::Meet
        };
        let gap = if self.ripple { Gap::Close } else { Gap::Leave };
        let edit = match timeops::cut_many(&self.recording, self.selection.ranges(), gap, join) {
            Ok(edit) => Some(edit),
            Err(e) => {
                self.error = Some(format!("Not erased: {e:#}"));
                return;
            }
        };
        if let Some(edit) = edit {
            let added = edit.recording.duration_us() as i64 - self.recording.duration_us() as i64
                + self
                    .selection
                    .ranges()
                    .iter()
                    .map(|r| (r.end - r.start) as i64)
                    .sum::<i64>();
            self.apply_edit(edit);
            self.selection = Selection::default();
            if added > 0 {
                self.note = Some(format!(
                    "Moving back to where the rest starts adds {:.2} s.",
                    added as f64 / 1e6
                ));
            }
        }
    }

    /// Takes an edit that moved times, carrying the arrowheads, the drawn points,
    /// the playhead and the selection with it, as one undo.
    fn apply_edit(&mut self, edit: Edit) {
        if edit.recording == self.recording {
            self.finish_gesture();
            return;
        }
        let base = self.base_now();
        self.apply_edit_from(&base, edit);
    }

    /// What an edit starts from: the script and everything that follows it.
    fn base_now(&self) -> EditBase {
        EditBase {
            recording: self.recording.clone(),
            points: self.points.clone(),
            place: self.place(Moved::default()),
            selected: self.selected.and_then(|end| self.index_of(end)),
            splits: self.splits.clone(),
        }
    }

    /// Takes an edit made to `base`, which may be further back than what's shown,
    /// as a speed typed again works from the script before the first.
    fn apply_edit_from(&mut self, base: &EditBase, edit: Edit) {
        self.finish_gesture();
        let back = self.place(Moved::default());
        let points = path(&edit.recording, self.absolute);
        let (carried, sample) =
            carry_sample(&base.place.sample, &base.points, &points, 0, &edit.map);
        let times = |points: &[PathPoint], sample: &[usize]| -> Vec<u64> {
            sample.iter().map(|&i| points[i].t).collect()
        };
        let (old_times, new_times) = (
            times(&base.points, &base.place.sample),
            times(&points, &sample),
        );
        for (layout, anchors) in [&mut self.canvas_arrows, &mut self.overlay_arrows]
            .into_iter()
            .zip(&base.place.arrows)
        {
            let layout = layout.get_mut();
            layout.restore(anchors.clone());
            layout.remap(&old_times, &new_times, &carried);
        }
        let duration = edit.recording.duration_us();
        self.selection = base.place.selection.map(&edit.map, duration);
        let mut splits: Vec<u64> = base
            .splits
            .iter()
            .map(|&t| edit.map.map_start(t))
            .filter(|&t| 0 < t && t < duration)
            .collect();
        splits.dedup();
        self.splits = splits;
        let previous = std::mem::replace(&mut self.recording, edit.recording);
        self.remember(previous, Some(back));
        self.new_edit();
        self.analyse();
        self.sample = sample;
        self.playhead = edit.map.map_start(base.place.playhead).min(duration);
        self.selected = base
            .selected
            .and_then(|i| edit.map.event(i))
            .and_then(|i| self.end_at(i));
    }

    /// Screen positions can't be drawn where they can't be played.
    fn refuse_unplayable_drawing(&mut self) -> bool {
        let refuse = self.absolute && self.points.is_empty() && !self.places_positions;
        if refuse {
            self.error = Some(
                "This system can't play screen positions. To draw, set Mouse to Relative in the Playback tab."
                    .into(),
            );
        }
        refuse
    }

    fn add_stroke(&mut self, points: &[(f64, f64)]) {
        if self.refuse_unplayable_drawing() {
            return;
        }
        // On a blank page, the script starts where the first line does, rather
        // than travelling there from an arbitrary point. The editor's view and the
        // overlay both shift to match, so the line stays where it was drawn. A
        // homed script's positions are the screen's, so it isn't shifted.
        let shifted: Vec<(f64, f64)>;
        let mut points = points;
        if !self.is_fixed() && self.recording.events.is_empty() {
            if let Some(&(fx, fy)) = points.first() {
                shifted = points.iter().map(|p| (p.0 - fx, p.1 - fy)).collect();
                points = &shifted;
                if let Some((centre, _)) = &mut self.fit {
                    centre.0 -= fx;
                    centre.1 -= fy;
                }
                // Not while the screen is hidden: that would move it somewhere unseen.
                let monitor_shown = self.show_monitor && self.screens.is_some();
                if self.overlay_shown || monitor_shown {
                    self.start.0 += fx * f64::from(self.overlay_scale);
                    self.start.1 += fy * f64::from(self.overlay_scale);
                }
            }
        }
        let duration = self.recording.duration_us();
        if self.draw_at_playhead && self.playhead < duration && !self.points.is_empty() {
            match follow_core::transform::insert_stroke(
                &self.recording,
                self.absolute,
                self.playhead,
                points,
                self.pen_speed,
                self.pen_button,
                self.stays_put,
            ) {
                Ok(edit) => {
                    let at = self.playhead;
                    self.apply_edit(edit);
                    self.playhead = at;
                }
                Err(e) => self.error = Some(format!("Not drawn: {e:#}")),
            }
            return;
        }
        let next = append_stroke(
            &self.recording,
            self.absolute,
            points,
            self.pen_speed,
            self.pen_button,
        );
        let from = self.points.len().saturating_sub(1);
        let duration = self.recording.duration_us();
        let all_shown = self.bar.shows_all(duration);
        self.apply(next);
        // A new line at the end would otherwise be off the bar.
        if all_shown {
            self.bar.fit(self.recording.duration_us());
        }
        self.playhead = self.recording.duration_us();
        if points.len() >= 2 {
            let added: Vec<(f64, f64, u64)> = self.points[from..]
                .iter()
                .map(|p| (p.x, p.y, p.t))
                .collect();
            for layout in [&mut self.canvas_arrows, &mut self.overlay_arrows] {
                layout.get_mut().adopt(points, &added);
            }
        }
    }

    /// Rubs out whatever the brush passed over from one place to the next, and no
    /// more: a segment that's only partly under it is split at the brush's edge.
    fn erase_along(&mut self, brush: Brush, view: &View) {
        let mut changed = false;
        let mut doomed = self.clicks_under(&brush, view);
        if !doomed.is_empty() {
            let duration = self.recording.duration_us();
            doomed.sort_unstable();
            let mut index = 0;
            self.recording.events.retain(|_| {
                index += 1;
                doomed.binary_search(&(index - 1)).is_err()
            });
            // The script keeps its length, as it does when a line's end is erased.
            if self.recording.duration_us() < duration {
                self.recording.events.push(follow_core::event::TimedEvent {
                    t: duration,
                    event: InputEvent::END_MARKER,
                });
            }
            self.analyse();
            changed = true;
        }
        let brushed = self.brushed(&brush, view);
        if !brushed.is_empty() {
            let (mut splits, mut ranges) = (Vec::new(), Vec::new());
            let mut added = 0;
            for part in &brushed {
                let mut from = part.first + added;
                if let Some(f) = part.enters {
                    splits.push((part.first, f));
                    from += 1;
                    added += 1;
                }
                let to = part.last + 1 + added;
                if let Some(f) = part.leaves {
                    splits.push((part.last, f));
                    added += 1;
                }
                ranges.push((from, to));
            }
            if !splits.is_empty() {
                self.recording = split_segments(&self.recording, self.absolute, &splits);
            }
            self.recording = erase_ranges(&self.recording, self.absolute, &ranges);
            self.analyse();
            changed = true;
        }
        if changed {
            self.selected = None;
        }
    }

    /// The events of clicks and key presses under the brush, which go whole. A
    /// button held along a line doesn't, as that's the line: rubbing makes a new
    /// end to it each time, and touching that would take the rest.
    fn clicks_under(&self, brush: &Brush, view: &View) -> Vec<usize> {
        let under = |before: usize| {
            let (x, y) = match self.points.get(before.saturating_sub(1)) {
                Some(q) => (q.x, q.y),
                None => self.unplaced(view),
            };
            brush.covers(view.to_screen(x, y))
        };
        let mut events = Vec::new();
        for p in &self.presses {
            let down = points_before(&self.points, p.down);
            let up =
                p.up.map_or(self.points.len(), |up| points_before(&self.points, up));
            let draws =
                matches!(p.input, Input::Button(_)) && moves_between(&self.points, down, up);
            if !draws && (under(down) || (p.up.is_some() && under(up))) {
                events.push(p.down);
                events.extend(p.up);
            }
        }
        events
    }

    /// The stretches of path under the brush.
    fn brushed(&self, brush: &Brush, view: &View) -> Vec<Brushed> {
        let mut parts = self.brushed_all(brush, view);
        let buttons: Vec<(usize, usize)> = self
            .presses
            .iter()
            .filter(|p| matches!(p.input, Input::Button(_)))
            .map(|p| (p.down, p.up.unwrap_or(usize::MAX)))
            .collect();
        parts.retain(|part| {
            let points = &self.points[part.first..=part.last + 1];
            let draws = points[1..]
                .iter()
                .filter_map(|q| q.event)
                .any(|at| buttons.iter().any(|(down, up)| *down < at && at < *up));
            // Straight travel with the button up is already what erasing leaves.
            draws || !is_straight_travel(points)
        });
        parts
    }

    /// Every stretch of path the brush passed over.
    fn brushed_all(&self, brush: &Brush, view: &View) -> Vec<Brushed> {
        // The least that's worth a point of its own, in counts.
        const LEAST: f64 = 2.0;
        let mut parts: Vec<Brushed> = Vec::new();
        let mut open = false;
        for (i, w) in self.points.windows(2).enumerate() {
            let (a, b) = (
                view.to_screen(w[0].x, w[0].y),
                view.to_screen(w[1].x, w[1].y),
            );
            let Some((enter, leave)) = brush.along(a, b) else {
                open = false;
                continue;
            };
            let length = (w[1].x - w[0].x).hypot(w[1].y - w[0].y);
            let whole = enter == 0.0 && leave == 1.0;
            let covered = (leave - enter) * length;
            // Only touching isn't brushing, or repeated frames would creep along.
            if !whole && (covered < LEAST || covered * view.scale < 1.0) {
                open = false;
                continue;
            }
            let enters = (enter * length > LEAST).then_some(enter);
            let leaves = ((1.0 - leave) * length > LEAST).then_some(leave);
            match parts.last_mut() {
                Some(part) if open && enter == 0.0 => {
                    part.last = i;
                    part.leaves = leaves;
                }
                _ => parts.push(Brushed {
                    first: i,
                    last: i,
                    enters,
                    leaves,
                }),
            }
            open = leave == 1.0;
        }
        parts
    }

    fn click(&mut self, pos: Pos2, view: &View) {
        match self.tool {
            Tool::Pen if self.can_edit() => {
                // A dot: with a button chosen, that's a click at this spot.
                self.add_stroke(&[view.to_world(pos)]);
                return;
            }
            Tool::Line if self.can_edit() => return,
            Tool::Box if self.can_edit() => {
                let (shift, ctrl) = self.click_keys;
                self.select_stroke(pos, Combine::from_keys(shift, ctrl), view);
                return;
            }
            Tool::ErasePath if self.can_edit() => {
                if let Some(r) = self.whole_stroke_at(pos, view) {
                    let duration = self.recording.duration_us();
                    self.erase_completely(&Selection::new(std::iter::once(r), duration));
                }
                return;
            }
            Tool::Eraser if self.can_edit() && self.alt => {
                if let Some(r) = self.whole_stroke_at(pos, view) {
                    let duration = self.recording.duration_us();
                    self.erase_completely(&Selection::new(std::iter::once(r), duration));
                }
                return;
            }
            Tool::Eraser if self.can_edit() => {
                self.begin_gesture();
                self.erase_along(Brush::new(pos, pos, self.eraser_size), view);
                self.finish_gesture();
                return;
            }
            _ => {}
        }
        let hit = self
            .path_hit(view, pos)
            .map(|(point, split)| self.time_at_hit(point, split));
        let marker = self.marker_at(view, pos, GRAB_PX);
        match (marker, hit) {
            (None, Some(t)) if self.tool == Tool::Press && self.can_edit() => self.add_press_at(t),
            (None, Some(t)) => {
                self.selected = None;
                self.playhead = t;
            }
            (marker, _) => self.selected = marker.and_then(|index| self.end_at(index)),
        }
        self.reveal_selected();
    }

    fn begin_path_drag(
        &mut self,
        point: usize,
        split: Option<f64>,
        view: &View,
        pos: Pos2,
    ) -> Drag {
        self.begin_gesture();
        let (base, point) = match split {
            Some(f) => match split_segment(&self.recording, self.absolute, point, f) {
                Some((next, new_point)) => (next, new_point),
                None => (self.recording.clone(), point),
            },
            None => (self.recording.clone(), point),
        };
        let base_points = path(&base, self.absolute);
        Drag::Path {
            base,
            base_points,
            // A split added a point the shown path hasn't got.
            patched: split.is_none(),
            point,
            grab: view.to_world(pos),
        }
    }

    fn layout(&self, view: &View) -> &RefCell<Layout> {
        if view.on_overlay {
            &self.overlay_arrows
        } else {
            &self.canvas_arrows
        }
    }

    /// The arrowheads for a surface, which stay where they are through edits.
    fn arrows(&self, view: &View, runs: &[Run]) -> Vec<Arrow> {
        let layout = self.layout(view);
        let frame = Frame {
            visible: view.visible,
            origin: view.to_screen(0.0, 0.0),
            scale: view.scale,
            revision: self.revision,
        };
        let editing = self.gesture.is_some();
        layout.borrow_mut().update(runs, frame, editing, || {
            let ends = [self.points[0], self.points[self.points.len() - 1]].map(|p| (p.x, p.y));
            Obstacles {
                marks: self
                    .presses
                    .iter()
                    .flat_map(|p| [Some(p.down_t), p.up.map(|_| p.up_t)])
                    .flatten()
                    .map(|t| self.marker_place(view, t))
                    .chain(ends)
                    .map(|(x, y)| view.to_screen(x, y))
                    .collect(),
                labels: self.fixed_labels(view),
            }
        })
    }

    /// The room taken by labels that always show. Those that come and go with
    /// the pointer don't count, or arrowheads would jump as it moves.
    fn fixed_labels(&self, view: &View) -> Vec<Rect> {
        self.placed_labels(view)
            .into_iter()
            .map(|l| l.rect)
            .collect()
    }

    /// Each labelled press end, put where it covers no other label or marker:
    /// beside it if there's room, else above, below or to the left. What can't
    /// be placed isn't shown, unless it's selected, under the pointer or being
    /// played.
    fn placed_labels(&self, view: &View) -> Vec<PlacedLabel> {
        let selected = self.selected.and_then(|end| self.index_of(end));
        let mut ends = Vec::new();
        for p in &self.presses {
            ends.push((p.down, p.down_t, true, p.input));
            if let Some(up) = p.up {
                ends.push((up, p.up_t, false, p.input));
            }
        }
        let markers: Vec<Pos2> = ends
            .iter()
            .map(|&(_, t, _, _)| {
                let (x, y) = self.marker_place(view, t);
                view.to_screen(x, y)
            })
            .collect();
        let near = |at: Pos2| {
            self.hover
                .is_some_and(|h| (h - at).length() < LABEL_HOVER_PX)
        };
        let playing = |t: u64| t <= self.playhead && self.playhead < t + 150_000;
        // The ones that must show go first, so they get the best places.
        let mut order: Vec<usize> = (0..ends.len()).collect();
        order.sort_by_key(|&i| {
            let (index, t, _, _) = ends[i];
            !(selected == Some(index) || near(markers[i]) || playing(t))
        });
        let mut placed: Vec<PlacedLabel> = Vec::new();
        for i in order {
            let (index, t, down, input) = ends[i];
            let must = selected == Some(index) || near(markers[i]) && self.labels != Labels::None;
            let wanted = match self.labels {
                Labels::All => self.presses.len() <= MAX_LABELLED_PRESSES,
                Labels::NearPointer => near(markers[i]) || playing(t),
                Labels::None => false,
            };
            if !(must || wanted) {
                continue;
            }
            let name = input.to_string();
            let name = name.strip_prefix("Mouse ").unwrap_or(&name);
            let mut letters = name.chars();
            let name: String = letters
                .next()
                .map(|c| c.to_uppercase().chain(letters).collect())
                .unwrap_or_default();
            let text = format!("{name} {}", if down { "down" } else { "up" });
            let size = Vec2::new(
                text.chars().count() as f32 * LABEL_CHAR_WIDTH + 8.0,
                LABEL_HEIGHT,
            );
            let m = markers[i];
            let first = if down { DOWN_LABEL } else { UP_LABEL };
            let candidates = [
                Vec2::from(first),
                Vec2::from(if down { UP_LABEL } else { DOWN_LABEL }),
                Vec2::new(-size.x - 5.0, first[1]),
                Vec2::new(-size.x - 5.0, -first[1] - LABEL_HEIGHT),
                Vec2::new(-size.x / 2.0, -LABEL_HEIGHT - 12.0),
                Vec2::new(-size.x / 2.0, 10.0),
                Vec2::new(first[0] + 14.0, first[1] - 16.0),
                Vec2::new(first[0] + 14.0, first[1] + 16.0),
            ];
            let free = |rect: &Rect| {
                !placed.iter().any(|l| l.rect.intersects(*rect))
                    && !markers
                        .iter()
                        .any(|c| rect.expand(1.0).contains(*c) || rect.distance_to_pos(*c) < 5.0)
            };
            let spot = candidates.iter().find_map(|off| {
                let at = m + *off;
                let rect = Rect::from_min_size(at - Vec2::new(4.0, 1.0), size);
                free(&rect).then_some((at, rect))
            });
            let spot = spot.or_else(|| {
                must.then(|| {
                    let at = m + Vec2::from(first);
                    (at, Rect::from_min_size(at - Vec2::new(4.0, 1.0), size))
                })
            });
            if let Some((at, rect)) = spot {
                placed.push(PlacedLabel {
                    index,
                    at: [at.x, at.y],
                    text,
                    rect,
                });
            }
        }
        placed
    }

    /// Draws the script: thick and orange where a mouse button is held, as that's
    /// the part that draws or mines, and thin where the mouse only travels.
    /// Arrowheads along the lines show which way it moves.
    pub fn scene(&self, view: &View) -> Scene {
        let note = self.screens.as_ref().and_then(|s| s.note);
        let mut items = monitor::items(&self.borders(), note, view.visible, |x, y| {
            view.to_screen(x, y)
        });
        let mut shown: Vec<Arrow> = Vec::new();
        let at = |x: f64, y: f64| {
            let p = view.to_screen(x, y);
            [p.x, p.y]
        };
        if self.as_played.len() >= 2 {
            items.push(Item::Line {
                points: self.as_played.iter().map(|&(x, y)| at(x, y)).collect(),
                width: IDLE_WIDTH,
                colour: AS_PLAYED,
            });
        }
        let trimming = match &self.bar_drag {
            Some(BarDrag::Trim { kept, .. }) => Some(kept.clone()),
            _ => None,
        };
        let outside = |t: u64| {
            trimming
                .as_ref()
                .is_some_and(|kept| (t as i64) < kept.start || t as i64 > kept.end)
        };
        if self.points.len() >= 2 {
            let sample = match &trimming {
                Some(kept) => Cow::Owned(with_cuts(&self.sample, &self.points, kept)),
                None => Cow::Borrowed(&self.sample[..]),
            };
            let held = held_spans(&self.presses);
            let is_held = |t: u64| {
                let next = held.partition_point(|(_, up)| *up < t);
                held.get(next).is_some_and(|(down, _)| *down < t)
            };
            let last = self.points.len() - 1;
            let mut runs: Vec<Run> = Vec::new();
            let mut run: Vec<Waypoint> = Vec::new();
            let mut run_held = false;
            let mut flush = |run: &mut Vec<Waypoint>, held: bool| {
                if run.len() >= 2 {
                    runs.push(Run {
                        points: std::mem::take(run),
                        width: if held { HELD_WIDTH } else { IDLE_WIDTH },
                    });
                }
                run.clear();
            };
            for p in sample.iter().filter_map(|&i| self.points.get(i)) {
                let held = is_held(p.t);
                let here = Waypoint {
                    at: view.to_screen(p.x, p.y),
                    t: p.t,
                };
                if !run.is_empty() && held != run_held {
                    let end = *run.last().unwrap_or(&here);
                    flush(&mut run, run_held);
                    run.push(end);
                }
                run.push(here);
                run_held = held;
            }
            flush(&mut run, run_held);
            let colour_of = |run: &Run| {
                if run.width == HELD_WIDTH {
                    STROKE_HELD
                } else {
                    STROKE_IDLE
                }
            };
            // Under the lines, so they still show what they are.
            if !self.selection.is_empty() {
                let duration = self.recording.duration_us();
                let mut band: Vec<[f32; 2]> = Vec::new();
                let mut flush = |band: &mut Vec<[f32; 2]>| {
                    if band.len() >= 2 {
                        items.push(Item::Line {
                            points: std::mem::take(band),
                            width: HELD_WIDTH + 6.0,
                            colour: PICKED,
                        });
                    }
                    band.clear();
                };
                for pair in sample.windows(2) {
                    let (a, b) = (self.points[pair[0]], self.points[pair[1]]);
                    // Each point owns the way to the next.
                    if self.selection.contains(a.t, duration) && a.t < b.t.max(a.t + 1) {
                        if band.is_empty() {
                            band.push(at(a.x, a.y));
                        }
                        band.push(at(b.x, b.y));
                    } else {
                        flush(&mut band);
                    }
                }
                flush(&mut band);
                if let Some(frame) = self.selection_frame(view) {
                    items.push(Item::Line {
                        points: vec![
                            [frame.left(), frame.top()],
                            [frame.right(), frame.top()],
                            [frame.right(), frame.bottom()],
                            [frame.left(), frame.bottom()],
                            [frame.left(), frame.top()],
                        ],
                        width: 1.0,
                        colour: SELECTED,
                    });
                    if self.can_edit() && matches!(self.tool, Tool::Select | Tool::Box) {
                        let top = Pos2::new(frame.center().x, frame.top());
                        for (grip, at) in Self::handles(frame) {
                            if grip == Grip::Turn {
                                items.push(Item::Line {
                                    points: vec![[top.x, top.y], [at.x, at.y]],
                                    width: 1.0,
                                    colour: SELECTED,
                                });
                                items.push(Item::Disc {
                                    centre: [at.x, at.y],
                                    radius: 5.0,
                                    colour: SELECTED,
                                });
                            } else {
                                let r = Rect::from_center_size(at, Vec2::splat(HANDLE_PX));
                                items.push(Item::Polygon {
                                    points: vec![
                                        [r.left(), r.top()],
                                        [r.right(), r.top()],
                                        [r.right(), r.bottom()],
                                        [r.left(), r.bottom()],
                                    ],
                                    colour: SELECTED,
                                });
                            }
                        }
                    }
                }
            }
            // What an erase would take out completely.
            let doomed = match &self.drag {
                Some(Drag::EraseWhole { marked, .. }) => Some(marked.clone()),
                None if self.can_edit()
                    && (self.tool == Tool::ErasePath || self.tool == Tool::Eraser && self.alt) =>
                {
                    self.hover
                        .and_then(|h| self.whole_stroke_at(h, view))
                        .map(|r| Selection::new(std::iter::once(r), self.recording.duration_us()))
                }
                _ => None,
            };
            if let Some(doomed) = doomed {
                let duration = self.recording.duration_us();
                let mut band: Vec<[f32; 2]> = Vec::new();
                for pair in sample.windows(2) {
                    let (a, b) = (self.points[pair[0]], self.points[pair[1]]);
                    if doomed.contains(b.t, duration) {
                        if band.is_empty() {
                            band.push(at(a.x, a.y));
                        }
                        band.push(at(b.x, b.y));
                    } else if band.len() >= 2 {
                        items.push(Item::Line {
                            points: std::mem::take(&mut band),
                            width: HELD_WIDTH + 6.0,
                            colour: DOOMED,
                        });
                    } else {
                        band.clear();
                    }
                }
                if band.len() >= 2 {
                    items.push(Item::Line {
                        points: band,
                        width: HELD_WIDTH + 6.0,
                        colour: DOOMED,
                    });
                }
            }
            // Under the pointer, the stroke it's over stands out and the rest
            // fades, so crossing lines can be told apart.
            let focus = self.focused_stroke(view);
            let faded = |c: Rgba| [c[0], c[1], c[2], 70];
            for run in &runs {
                let outside = focus.as_ref().is_some_and(|f| {
                    run.points
                        .iter()
                        .all(|w| !(f.start..f.end.max(f.start + 1)).contains(&w.t))
                });
                let colour = if outside {
                    faded(colour_of(run))
                } else {
                    colour_of(run)
                };
                items.push(Item::Line {
                    points: run.points.iter().map(|w| [w.at.x, w.at.y]).collect(),
                    width: run.width,
                    colour,
                });
            }
            if let Some(f) = &focus {
                // The focused stroke again, on top of whatever crosses it.
                let held = held_spans(&self.presses);
                let mut line: Vec<[f32; 2]> = Vec::new();
                let mut line_held = false;
                let mut flush = |line: &mut Vec<[f32; 2]>, held: bool| {
                    if line.len() >= 2 {
                        items.push(Item::Line {
                            points: std::mem::take(line),
                            width: if held { HELD_WIDTH } else { IDLE_WIDTH },
                            colour: if held { STROKE_HELD } else { STROKE_IDLE },
                        });
                    }
                    line.clear();
                };
                let from = self
                    .points
                    .partition_point(|p| p.t < f.start)
                    .saturating_sub(1);
                for p in self.points[from..].iter().take_while(|p| p.t <= f.end) {
                    let is_held = held.iter().any(|(d, u)| *d < p.t && p.t <= *u);
                    if !line.is_empty() && is_held != line_held {
                        let last = *line.last().unwrap();
                        flush(&mut line, line_held);
                        line.push(last);
                    }
                    line.push(at(p.x, p.y));
                    line_held = is_held;
                }
                flush(&mut line, line_held);
            }

            if trimming.is_some() {
                // Over what would go. A line into what's kept stays, as it would.
                let mut going: Vec<[f32; 2]> = Vec::new();
                let mut grey = |going: &mut Vec<[f32; 2]>| {
                    if going.len() >= 2 {
                        items.push(Item::Line {
                            points: std::mem::take(going),
                            width: HELD_WIDTH,
                            colour: DIMMED,
                        });
                    }
                    going.clear();
                };
                for pair in sample.windows(2) {
                    let (a, b) = (self.points[pair[0]], self.points[pair[1]]);
                    if outside(b.t) {
                        if going.is_empty() {
                            going.push(at(a.x, a.y));
                        }
                        going.push(at(b.x, b.y));
                    } else {
                        grey(&mut going);
                    }
                }
                grey(&mut going);
                if let Some(((x, y), _)) = trimming.as_ref().and_then(|k| self.travel_for(k)) {
                    items.push(Item::Line {
                        points: vec![at(0.0, 0.0), at(x, y)],
                        width: IDLE_WIDTH,
                        colour: DRAFT,
                    });
                }
            }

            // The part already played in the preview.
            let played: Vec<[f32; 2]> = sample
                .iter()
                .filter_map(|&i| self.points.get(i))
                .take_while(|p| p.t <= self.playhead)
                .map(|p| at(p.x, p.y))
                .collect();
            // Not at the very end, where it would cover the whole drawing.
            let previewing = self.playhead < self.recording.duration_us();
            if played.len() >= 2 && previewing {
                items.push(Item::Line {
                    points: played,
                    width: 1.5,
                    colour: PLAYHEAD,
                });
            }
            // Above every line, and below the marks and labels.
            if self.show_arrows {
                shown = self.arrows(view, &runs);
                let focus = self.focused_stroke(view);
                items.extend(shown.iter().map(|arrow| {
                    let played = previewing && arrow.t <= self.playhead;
                    let away = focus
                        .as_ref()
                        .is_some_and(|f| !(f.start..f.end.max(f.start + 1)).contains(&arrow.t));
                    Item::Arrow {
                        points: arrow.triangle(),
                        colour: if outside(arrow.t) {
                            DIMMED
                        } else if played {
                            PLAYHEAD
                        } else if away {
                            let c = colour_of(&runs[arrow.run]);
                            [c[0], c[1], c[2], 70]
                        } else {
                            colour_of(&runs[arrow.run])
                        },
                    }
                }));
            }
            let first = self.points[0];
            items.push(Item::Disc {
                centre: at(first.x, first.y),
                radius: 5.0,
                colour: PLAYHEAD,
            });
            let end = self.points[last];
            items.push(Item::Ring {
                centre: at(end.x, end.y),
                radius: 6.0,
                width: 1.5,
                colour: STROKE_HELD,
            });
        }

        let selected = self.selected.and_then(|end| self.index_of(end));
        let colour_at = |index: usize, t: u64| {
            if selected == Some(index) {
                SELECTED
            } else if t <= self.playhead && self.playhead < t + 150_000 {
                PLAYHEAD
            } else {
                MARKER
            }
        };
        for p in &self.presses {
            for (index, t, down) in [(Some(p.down), p.down_t, true), (p.up, p.up_t, false)] {
                let Some(index) = index else { continue };
                let (x, y) = self.marker_place(view, t);
                let here = at(x, y);
                let colour = colour_at(index, t);
                if down {
                    items.push(Item::Disc {
                        centre: here,
                        radius: 5.0,
                        colour,
                    });
                } else {
                    items.push(Item::Ring {
                        centre: here,
                        radius: 5.0,
                        width: 2.0,
                        colour,
                    });
                }
            }
        }
        // Labels last, so none is under a marker.
        for label in self.placed_labels(view) {
            let t = self.recording.events.get(label.index).map_or(0, |e| e.t);
            items.push(Item::Label {
                at: label.at,
                text: label.text,
                colour: colour_at(label.index, t),
            });
        }

        if let Some(Drag::Stroke { points, .. }) = &self.drag {
            let width = 3.0;
            let line: Vec<Pos2> = points.iter().map(|p| view.to_screen(p.0, p.1)).collect();
            items.push(Item::Line {
                points: line.iter().map(|p| [p.x, p.y]).collect(),
                width,
                colour: DRAFT,
            });
            if self.show_arrows {
                let heads = self
                    .layout(view)
                    .borrow_mut()
                    .drawing(&line, width, view.scale, &shown);
                items.extend(heads.iter().map(|arrow| Item::Arrow {
                    points: arrow.triangle(),
                    colour: DRAFT,
                }));
            }
        }

        if let Some(Drag::Box { from, to, .. }) = &self.drag {
            let r = Rect::from_two_pos(*from, *to);
            items.push(Item::Polygon {
                points: vec![
                    [r.left(), r.top()],
                    [r.right(), r.top()],
                    [r.right(), r.bottom()],
                    [r.left(), r.bottom()],
                ],
                colour: [PICKED[0], PICKED[1], PICKED[2], 40],
            });
            items.push(Item::Line {
                points: vec![
                    [r.left(), r.top()],
                    [r.right(), r.top()],
                    [r.right(), r.bottom()],
                    [r.left(), r.bottom()],
                    [r.left(), r.top()],
                ],
                width: 1.0,
                colour: SELECTED,
            });
        }

        // The simulated cursor, on top of everything.
        let (x, y) = position_at(&self.points, self.playhead);
        let c = at(x, y);
        if held_at(&self.presses, self.playhead)
            .iter()
            .any(|i| matches!(i, Input::Button(_)))
        {
            items.push(Item::Ring {
                centre: c,
                radius: 13.0,
                width: 2.0,
                colour: STROKE_HELD,
            });
        }
        items.push(Item::Polygon {
            points: vec![
                c,
                [c[0], c[1] + 17.0],
                [c[0] + 4.5, c[1] + 13.0],
                [c[0] + 11.5, c[1] + 12.0],
            ],
            colour: PLAYHEAD,
        });

        if self.can_edit() {
            if let Some(pos) = self.hover {
                if matches!(self.tool, Tool::Eraser | Tool::ErasePath) {
                    items.push(Item::Ring {
                        centre: [pos.x, pos.y],
                        radius: self.eraser_size / 2.0,
                        width: 1.5,
                        colour: SELECTED,
                    });
                } else if self.drag.is_none()
                    && matches!(self.tool, Tool::Select | Tool::Press)
                    && (self.marker_at(view, pos, GRAB_PX).is_some()
                        || self.path_hit(view, pos).is_some())
                {
                    items.push(Item::Ring {
                        centre: [pos.x, pos.y],
                        radius: 6.0,
                        width: 1.5,
                        colour: SELECTED,
                    });
                }
            }
        }
        Scene { items }
    }

    /// The small floating toolbar for editing on screen.
    pub fn overlay_tools(
        &mut self,
        ui: &mut egui::Ui,
        mode: &mut OverlayMode,
        opacity: &mut f32,
        fixed_note: &str,
    ) -> Option<Action> {
        let mut action = None;
        self.shortcuts(ui, &mut action, true);
        ui.horizontal_wrapped(|ui| {
            let dirty = self.is_dirty();
            let save = if dirty {
                egui::Button::new(RichText::new("Save").color(Color32::WHITE)).fill(theme::ACCENT)
            } else {
                egui::Button::new("Saved")
            };
            if ui.add_enabled(dirty, save).clicked() {
                action = Some(Action::Save(self.recording.clone()));
            }
            if ui
                .add_enabled(self.can_undo(), egui::Button::new("Undo"))
                .clicked()
            {
                self.undo();
            }
            if ui
                .add_enabled(!self.redo.is_empty(), egui::Button::new("Redo"))
                .clicked()
            {
                self.redo();
            }
            let label = if self.playing { "Pause" } else { "Preview" };
            if ui.button(label).clicked() {
                self.toggle_preview();
            }
            if ui
                .button("Done")
                .on_hover_text("Esc. Takes the drawing off the screen")
                .clicked()
            {
                *mode = OverlayMode::Off;
            }
        });
        ui.horizontal(|ui| self.tool_buttons(ui));
        ui.horizontal_wrapped(|ui| {
            // The overlay window passes on no keys but undo, so this has buttons.
            if self.has_selection() {
                self.selection_options(ui);
            } else {
                self.tool_options(ui);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Opacity");
            ui.add(egui::Slider::new(opacity, 0.1..=1.0).show_value(false));
            ui.checkbox(&mut self.show_arrows, "Arrows");
            ui.checkbox(&mut self.show_monitor, "Monitor");
            if !self.is_fixed() {
                ui.label("Scale");
                ui.add(
                    egui::DragValue::new(&mut self.overlay_scale)
                        .speed(0.01)
                        .range(0.05..=20.0)
                        .suffix("x"),
                )
                .on_hover_text(
                    "1x is one screen pixel per mouse count. This only changes how it's drawn.",
                );
            }
        });
        if !fixed_note.is_empty() {
            ui.weak(fixed_note);
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::RED, error);
        }
        action
    }

    pub fn is_fixed(&self) -> bool {
        // A homed script only homes in absolute mode.
        self.absolute || (self.recording.header.homed && self.mode == MouseMode::Absolute)
    }

    fn selected_press(&self) -> Option<(Input, usize)> {
        let end = self.selected?;
        self.index_of(end).map(|_| (end.input, end.nth))
    }

    fn press_end(&self, row: usize, nth: usize, down: bool) -> Option<PressEnd> {
        let row = self.lanes.rows.get(row)?;
        Some(PressEnd {
            input: row.input,
            nth,
            down,
            of: row.presses.len(),
        })
    }

    /// Scrolls the bar to the selected press's row.
    fn reveal_selected(&mut self) {
        let Some(end) = self.selected else { return };
        if let Some(row) = self.lanes.rows.iter().position(|r| r.input == end.input) {
            self.bar.reveal_row(row);
        }
    }

    /// What's selected, including a range being dragged out on the bar.
    fn shown_selection(&self) -> Cow<'_, Selection> {
        match &self.bar_drag {
            Some(BarDrag::Stretch { end }) => {
                let start = self.selection.ranges().first().map_or(0, |r| r.start);
                Cow::Owned(Selection::new(std::iter::once(start..*end), u64::MAX))
            }
            Some(BarDrag::Range { from, to, how }) => {
                let duration = self.recording.duration_us();
                let range = Selection::new(std::iter::once(*from.min(to)..*from.max(to)), duration);
                let now = &self.selection;
                Cow::Owned(match how {
                    Combine::Replace => range,
                    Combine::Add => now.union(&range, duration),
                    Combine::Remove => now.minus(&range, duration),
                })
            }
            _ => Cow::Borrowed(&self.selection),
        }
    }

    /// The end of a single selected stretch, if it's under `x`.
    fn stretch_end_at(&self, g: &bar::Geometry, x: f32) -> Option<u64> {
        let [range] = self.selection.ranges() else {
            return None;
        };
        ((self.bar.x_at(g, range.end as i64) - x).abs() <= 6.0).then_some(range.end)
    }

    /// The clip between splits around `t`, or the whole script without any.
    fn clip_at(&self, t: u64) -> Range<u64> {
        let duration = self.recording.duration_us();
        let after = self.splits.partition_point(|&s| s <= t);
        let from = after.checked_sub(1).map_or(0, |i| self.splits[i]);
        let to = self.splits.get(after).copied().unwrap_or(duration);
        from..to
    }

    /// Divides the bar at the playhead. Nothing in the script changes.
    fn split_at_playhead(&mut self) {
        let t = self.playhead;
        if t == 0 || t >= self.recording.duration_us() {
            return;
        }
        if let Err(i) = self.splits.binary_search(&t) {
            self.splits.insert(i, t);
            self.note = Some("Split: click between splits on the bar to choose a clip.".into());
        }
    }

    /// Changes the speed of what's selected. Speeds in a row work from the
    /// script before the first, so typing 1x again restores it exactly.
    pub fn set_speed(&mut self, factor: f64) {
        if !self.can_edit() {
            return;
        }
        if !(MIN_SPEED..=MAX_SPEED).contains(&factor) || !factor.is_finite() {
            self.error = Some(format!("Speed must be from {MIN_SPEED}x to {MAX_SPEED}x."));
            return;
        }
        let series = match self.speeds.take().filter(|s| self.continues(s)) {
            Some(series) => series,
            None if self.selection.is_empty() => return,
            None => SpeedSeries {
                base: self.base_now(),
                factor: 1.0,
                revision: self.revision,
                left: self.selection.clone(),
            },
        };
        let base = &series.base;
        let ranges = base.place.selection.ranges().to_vec();
        let changes = match speed_changes(&base.recording, &ranges, factor, self.ripple) {
            Ok(changes) => changes,
            Err(e) => {
                self.error = Some(format!("Speed not changed: {e:#}"));
                self.speed_field = series.factor;
                self.speeds = Some(series);
                return;
            }
        };
        let subdivide = if self.fill && factor < 1.0 {
            Subdivide::Fill
        } else {
            Subdivide::None
        };
        let edit = match timeops::retime_many(&base.recording, &changes, subdivide) {
            Ok(edit) => edit,
            Err(e) => {
                self.error = Some(format!("Speed not changed: {e:#}"));
                self.speed_field = series.factor;
                self.speeds = Some(series);
                return;
            }
        };
        self.error = None;
        self.note = None;
        if edit.recording != self.recording {
            self.apply_edit_from(&series.base, edit);
        }
        self.note = self.speed_warning(&series.base, &changes, factor);
        self.speed_field = factor;
        self.speeds = Some(SpeedSeries {
            factor,
            revision: self.revision,
            left: self.selection.clone(),
            ..series
        });
    }

    /// The selection's frame on screen, around its points.
    fn selection_frame(&self, view: &View) -> Option<Rect> {
        let duration = self.recording.duration_us();
        let (lo, hi) = transform::bounds(&self.points, &self.selection, duration)?;
        let (a, b) = (view.to_screen(lo.0, lo.1), view.to_screen(hi.0, hi.1));
        Some(Rect::from_two_pos(a, b).expand(8.0))
    }

    fn handles(frame: Rect) -> Vec<(Grip, Pos2)> {
        let mut out = Vec::new();
        for sx in [-1i8, 0, 1] {
            for sy in [-1i8, 0, 1] {
                if (sx, sy) == (0, 0) {
                    continue;
                }
                let x = match sx {
                    -1 => frame.left(),
                    0 => frame.center().x,
                    _ => frame.right(),
                };
                let y = match sy {
                    -1 => frame.top(),
                    0 => frame.center().y,
                    _ => frame.bottom(),
                };
                out.push((Grip::Handle(sx, sy), Pos2::new(x, y)));
            }
        }
        out.push((
            Grip::Turn,
            Pos2::new(frame.center().x, frame.top() - KNOB_PX),
        ));
        out
    }

    /// Which part of the selection's frame is under the pointer, if the tool
    /// can use it.
    fn grip_at(&self, view: &View, pos: Pos2) -> Option<Grip> {
        if !matches!(self.tool, Tool::Select | Tool::Box) || !self.can_edit() {
            return None;
        }
        let frame = self.selection_frame(view)?;
        let near = Self::handles(frame)
            .into_iter()
            .filter(|(_, at)| (*at - pos).length() <= HANDLE_PX + 2.0)
            .min_by(|a, b| (a.1 - pos).length().total_cmp(&(b.1 - pos).length()));
        if let Some((grip, _)) = near {
            return Some(grip);
        }
        (self.tool == Tool::Box && frame.contains(pos)).then_some(Grip::Inside)
    }

    /// Whether a relative script's whole start is selected, which can't move.
    fn holds_start(&self) -> bool {
        !self.absolute
            && self.points.first().is_some_and(|p| {
                p.event.is_none() && self.selection.contains(p.t, self.recording.duration_us())
            })
    }

    /// The map a drag on the frame makes, in path coordinates.
    fn gesture(
        &self,
        view: &View,
        grip: Grip,
        grab: Pos2,
        frame: Rect,
        pos: Pos2,
        shift: bool,
    ) -> Affine {
        let world = |p: Pos2| view.to_world(p);
        let (gx, gy) = world(grab);
        let (px, py) = world(pos);
        let (lo, hi) = (world(frame.shrink(8.0).min), world(frame.shrink(8.0).max));
        let centre = ((lo.0 + hi.0) / 2.0, (lo.1 + hi.1) / 2.0);
        match grip {
            Grip::Inside => Affine::translate((px - gx).round(), (py - gy).round()),
            Grip::Turn => {
                let pivot = if self.holds_start() {
                    (0.0, 0.0)
                } else {
                    centre
                };
                let angle = |x: f64, y: f64| (y - pivot.1).atan2(x - pivot.0).to_degrees();
                let mut degrees = angle(px, py) - angle(gx, gy);
                if shift {
                    degrees = (degrees / 15.0).round() * 15.0;
                }
                Affine::rotate(degrees, (pivot.0.round(), pivot.1.round()))
            }
            Grip::Handle(sx, sy) => {
                // From the opposite side, or the start where it can't move.
                let far = |s: i8, lo: f64, hi: f64, mid: f64| match s {
                    -1 => hi,
                    1 => lo,
                    _ => mid,
                };
                let pivot = if self.holds_start() {
                    (0.0, 0.0)
                } else {
                    (far(sx, lo.0, hi.0, centre.0), far(sy, lo.1, hi.1, centre.1))
                };
                let factor = |s: i8, p: f64, g: f64, pivot: f64| {
                    if s == 0 || (g - pivot).abs() < 1e-9 {
                        1.0
                    } else {
                        ((p - pivot) / (g - pivot)).clamp(-20.0, 20.0)
                    }
                };
                let (mut fx, mut fy) = (factor(sx, px, gx, pivot.0), factor(sy, py, gy, pivot.1));
                // Corners keep proportions unless Shift frees them.
                if sx != 0 && sy != 0 && !shift {
                    let f = if (fx.abs() - 1.0).abs() > (fy.abs() - 1.0).abs() {
                        fx
                    } else {
                        fy
                    };
                    (fx, fy) = (f, f);
                }
                let limit = |f: f64| {
                    if f.abs() < 0.05 {
                        0.05f64.copysign(f)
                    } else {
                        f
                    }
                };
                Affine::scale(limit(fx), limit(fy), (pivot.0.round(), pivot.1.round()))
            }
        }
    }

    /// Applies `step` after the row of moves and resizes so far. `preview` skips
    /// slowing joins, which changes times, so a drag can show it as it goes.
    fn shape(&mut self, step: &Affine, preview: bool) -> Result<Affine, String> {
        if !self.can_edit() || self.selection.is_empty() {
            return Err("select part of the script first".into());
        }
        let series = match self
            .shapes
            .take()
            .filter(|s| s.revision == self.revision && s.left == self.selection)
        {
            Some(series) => series,
            None => ShapeSeries {
                base: self.base_now(),
                total: Affine::IDENTITY,
                revision: self.revision,
                left: self.selection.clone(),
            },
        };
        let total = series.total.then(step);
        let done = transform::transform(
            &series.base.recording,
            self.absolute,
            &series.base.place.selection,
            &total,
            !self.stays_put,
            !preview,
            self.play_speed,
        );
        let done = match done {
            Ok(done) => done,
            Err(e) => {
                self.shapes = Some(series);
                return Err(format!("{e:#}"));
            }
        };
        let moved = moved_selection(&series.base, &done.edit);
        if preview {
            self.recording = done.edit.recording;
            self.selection = moved;
            self.analyse();
            self.shapes = Some(ShapeSeries {
                revision: self.revision,
                left: self.selection.clone(),
                ..series
            });
        } else {
            self.apply_edit_from(&series.base, done.edit);
            self.selection = moved;
            self.note = (done.slowed_us > 0).then(|| {
                format!(
                    "The moves to and from it were slowed so the pointer keeps up, which adds {:.2} s.",
                    seconds(done.slowed_us)
                )
            });
            self.shapes = Some(ShapeSeries {
                total,
                revision: self.revision,
                left: self.selection.clone(),
                ..series
            });
        }
        Ok(total)
    }

    /// A move, flip, turn or resize from the Shape menu or the arrow keys.
    pub fn shape_by(&mut self, step: Affine) {
        self.finish_gesture();
        if self.holds_start() && step.is_translation() {
            // A relative script has no position: what moves is where it's assumed to start.
            let scale = f64::from(self.overlay_scale);
            self.start.0 += step.tx * scale;
            self.start.1 += step.ty * scale;
            self.note = Some("A relative script plays from wherever the pointer is, so moving all of it moves where it's shown to start.".into());
            return;
        }
        match self.shape(&step, false) {
            Ok(_) => self.error = None,
            Err(e) => self.error = Some(format!("Not changed: {e}")),
        }
    }

    /// The middle of the selection, in path coordinates, which flips and turns
    /// go about; a relative script's start where it's selected.
    fn shape_pivot(&self) -> (f64, f64) {
        if self.holds_start() {
            return (0.0, 0.0);
        }
        let duration = self.recording.duration_us();
        transform::bounds(&self.points, &self.selection, duration).map_or((0.0, 0.0), |(lo, hi)| {
            (((lo.0 + hi.0) / 2.0).round(), ((lo.1 + hi.1) / 2.0).round())
        })
    }

    /// The stroke under the pointer, which the canvas brings forward, while
    /// nothing's being dragged and the tool works on lines.
    fn focused_stroke(&self, view: &View) -> Option<Range<u64>> {
        if self.drag.is_some() || self.playing || view.on_overlay {
            return None;
        }
        let pos = self.hover?;
        let (point, split) = self.path_hit(view, pos)?;
        let t = self.time_at_hit(point, split);
        selection::strokes(&self.recording, &self.points)
            .into_iter()
            .find(|r| r.start <= t && t <= r.end)
    }

    /// Whether a series of speeds is still on what's shown and selected.
    fn continues(&self, series: &SpeedSeries) -> bool {
        series.revision == self.revision && series.left == self.selection
    }

    /// The speed of what's selected against what it was before this series.
    fn current_speed(&self) -> f64 {
        self.speeds
            .as_ref()
            .filter(|s| self.continues(s))
            .map_or(1.0, |s| s.factor)
    }

    /// Says if a change of speed made movement fast enough for the system to
    /// accelerate it, or a press too short for games to notice.
    fn speed_warning(
        &self,
        base: &EditBase,
        changes: &[(Range<u64>, u64)],
        factor: f64,
    ) -> Option<String> {
        let mut notes = Vec::new();
        if !self.absolute && factor > 1.0 {
            let limit = follow_core::trace::SAFE_RELATIVE_SPEED / self.play_speed.max(0.01);
            let mut at = 0i64;
            let mut safest = f64::INFINITY;
            for (range, len) in changes {
                let was = timeops::fastest_motion(&base.recording, range);
                let start = (range.start as i64 + at) as u64;
                let now = timeops::fastest_motion(&self.recording, &(start..start + len));
                if now > limit && was <= limit {
                    safest = safest.min(factor * limit / now);
                }
                at += *len as i64 - (range.end - range.start) as i64;
            }
            if safest.is_finite() {
                notes.push(format!(
                    "This moves the mouse faster than about {limit:.0} counts a second, which the system may speed up further. {safest:.2}x is the fastest that's safe."
                ));
            }
        }
        let selection = &self.selection;
        let duration = self.recording.duration_us();
        let short = self.presses.iter().any(|p| {
            p.up.is_some()
                && p.up_t - p.down_t < SHORTEST_PRESS_US
                && selection.contains(p.down_t, duration)
        });
        if short && factor > 1.0 {
            notes.push("A press is now under 16 ms, which some games miss.".into());
        }
        (!notes.is_empty()).then(|| notes.join(" "))
    }

    /// Adds a wait at the playhead, moving what follows later.
    fn insert_wait(&mut self) {
        if !self.can_edit() {
            return;
        }
        let len = (self.wait_secs * 1e6).round().max(1.0) as u64;
        match timeops::insert_time(&self.recording, timeops::At::Before(self.playhead), len) {
            Ok(edit) => {
                self.error = None;
                self.apply_edit(edit);
            }
            Err(e) => self.error = Some(format!("No wait added: {e:#}")),
        }
    }

    fn show_on_bar(&self) -> Show {
        Show {
            duration: self.recording.duration_us(),
            playhead: self.playhead,
            selected: self.selected_press(),
            kept: match &self.bar_drag {
                Some(BarDrag::Trim { kept, .. }) => Some(kept.clone()),
                _ => None,
            },
            can_trim: self.can_edit() && !self.recording.events.is_empty(),
            selection: self.shown_selection().ranges().to_vec(),
            splits: self.splits.clone(),
        }
    }

    fn bar_ui(&mut self, ui: &mut egui::Ui, height: f32) {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        // One widget, however many presses there are.
        let response = ui.interact(rect, egui::Id::new("editor-bar"), Sense::click_and_drag());
        let g = self.bar.geometry(rect);
        self.bar_area = Some(g);
        if self.paused {
            self.bar_drag = None;
        } else {
            self.bar_wheel(ui, &g, &response);
            self.bar_pointer(ui, &g, &response);
        }
        let colours = bar::Colours {
            press: colour32(MARKER),
            selected: colour32(SELECTED),
            playhead: colour32(PLAYHEAD),
        };
        self.bar
            .paint(ui, &g, &self.lanes, &self.show_on_bar(), colours);
        // The menu's for where it was opened, as on a video editor's timeline.
        if response.secondary_clicked() {
            if let Some(pos) = response
                .interact_pointer_pos()
                .filter(|p| p.x >= g.area.left())
            {
                let duration = self.recording.duration_us() as i64;
                self.playhead = self.bar.time_at(&g, pos.x).clamp(0, duration) as u64;
                self.playing = false;
            }
        }
        // Clicking the wait's length field mustn't close it.
        egui::Popup::context_menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| self.bar_menu(ui));
    }

    /// Right-click on the bar: what can be done at the playhead and with what's
    /// selected.
    fn bar_menu(&mut self, ui: &mut egui::Ui) {
        let at = seconds(self.playhead);
        if ui.button(format!("Split at {at:.2} s (S)")).clicked() {
            self.split_at_playhead();
            ui.close();
        }
        if !self.splits.is_empty() && ui.button("Remove splits").clicked() {
            self.splits.clear();
            ui.close();
        }
        ui.separator();
        let editing = self.can_edit();
        ui.horizontal(|ui| {
            ui.add_enabled(
                editing,
                egui::DragValue::new(&mut self.wait_secs)
                    .range(0.001..=3600.0)
                    .speed(0.05)
                    .suffix(" s"),
            );
            if ui
                .add_enabled(
                    editing,
                    egui::Button::new(format!("Insert a wait at {at:.2} s")),
                )
                .on_hover_text("What follows moves later by that much")
                .clicked()
            {
                self.insert_wait();
                ui.close();
            }
        });
        ui.separator();
        if ui.button("Select all (Ctrl+A)").clicked() {
            self.select_all();
            ui.close();
        }
        if self.has_selection() {
            if ui
                .add_enabled(editing, egui::Button::new("Cut what's selected (Del)"))
                .clicked()
            {
                self.erase_selection();
                ui.close();
            }
            if ui.button("Select nothing (Esc)").clicked() {
                self.selection = Selection::default();
                ui.close();
            }
        }
    }

    fn bar_wheel(&mut self, ui: &egui::Ui, g: &bar::Geometry, response: &egui::Response) {
        let (pointer, zoom, smooth, raw) = ui.input(|i| {
            (
                i.pointer.hover_pos(),
                f64::from(i.zoom_delta()),
                i.smooth_scroll_delta,
                i.raw_scroll_delta,
            )
        });
        let Some(pos) = pointer else { return };
        let duration = self.recording.duration_us();
        let on_bar = response.hovered();
        // Ctrl+scroll works from anywhere in the Editor.
        if zoom != 1.0 && ui.clip_rect().contains(pos) && ui.rect_contains_pointer(ui.clip_rect()) {
            let about = if on_bar {
                self.bar.time_at(g, pos.x)
            } else {
                self.playhead as i64
            };
            self.bar.zoom(g, zoom, about, duration);
        } else if on_bar && smooth.x != 0.0 {
            let by = -f64::from(smooth.x) * self.bar.us_per_px(g);
            self.bar.pan(by as i64, duration);
        } else if on_bar && g.on_ruler(pos) && smooth.y != 0.0 {
            let factor = f64::from(smooth.y * 0.004).exp();
            self.bar
                .zoom(g, factor, self.bar.time_at(g, pos.x), duration);
        } else if on_bar && g.on_rows(pos) && raw.y != 0.0 {
            let by = if raw.y > 0.0 { -1 } else { 1 };
            self.bar.scroll_rows(self.lanes.rows.len(), by);
        }
    }

    fn bar_pointer(&mut self, ui: &egui::Ui, g: &bar::Geometry, response: &egui::Response) {
        let left = egui::PointerButton::Primary;
        let (escape, origin, latest) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.pointer.press_origin(),
                i.pointer.latest_pos(),
            )
        });
        if response.drag_started() || response.clicked() {
            self.bar_keys = ui.input(|i| (i.modifiers.shift, i.modifiers.command));
        }
        if response.drag_started_by(left) {
            if let Some(pos) = origin.or(response.interact_pointer_pos()) {
                self.playing = false;
                self.bar_drag = self.begin_bar_drag(g, pos);
            }
        }
        let Some(drag) = self.bar_drag.take() else {
            if response.clicked() {
                if let Some(pos) = response.interact_pointer_pos() {
                    self.bar_click(g, pos);
                }
            } else if let Some(pos) = response.hover_pos() {
                let hit = self.bar.hit(g, &self.lanes, &self.show_on_bar(), pos);
                let stretch = g.on_strip(pos) && self.stretch_end_at(g, pos.x).is_some();
                if matches!(hit, Hit::Trim(_) | Hit::End { .. } if self.can_edit())
                    || stretch && self.can_edit()
                {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
            }
            return;
        };
        // Esc puts it back.
        let harmless = matches!(
            drag,
            BarDrag::Scrub | BarDrag::Thumb | BarDrag::Range { .. }
        );
        if escape || !self.can_edit() && !harmless {
            if let (BarDrag::Retime { .. }, Some(base)) = (&drag, self.gesture.clone()) {
                self.recording = base;
                self.analyse();
                self.finish_gesture();
            }
            return;
        }
        let dragged = response.dragged_by(left);
        let stopped = response.drag_stopped();
        let mut drag = drag;
        // The pointer can move in the frame it lets go.
        let at = response.interact_pointer_pos().or(latest);
        if let (Some(pos), true) = (at, dragged || stopped) {
            self.continue_bar_drag(ui, g, &mut drag, pos.x);
        }
        if dragged && !stopped {
            self.bar_drag = Some(drag);
            return;
        }
        match drag {
            BarDrag::Retime { .. } => self.finish_gesture(),
            BarDrag::Trim { kept, .. } => self.trim_to(kept),
            BarDrag::Range { .. } => {
                self.bar_drag = Some(drag);
                self.selection = self.shown_selection().into_owned();
                self.bar_drag = None;
                self.selected = None;
            }
            BarDrag::Stretch { end } => {
                if let Some(r) = self.selection.ranges().first().cloned() {
                    if end != r.end {
                        let factor = (r.end - r.start) as f64 / (end - r.start) as f64;
                        let speed = (self.current_speed() * factor).clamp(MIN_SPEED, MAX_SPEED);
                        self.set_speed(speed);
                    }
                }
            }
            BarDrag::Scrub | BarDrag::Thumb => {}
        }
    }

    fn begin_bar_drag(&mut self, g: &bar::Geometry, pos: Pos2) -> Option<BarDrag> {
        let editing = self.can_edit();
        let duration = self.recording.duration_us();
        let grab = |view: &Self, from: i64, except: Option<u64>| Grab {
            x: pos.x,
            off: view.bar.time_at(g, pos.x) - from,
            from,
            targets: view.lanes.targets(view.playhead, duration, except),
        };
        match self.bar.hit(g, &self.lanes, &self.show_on_bar(), pos) {
            Hit::Trim(side) if editing => {
                self.error = None;
                self.note = None;
                let from = match side {
                    Side::Start => 0,
                    Side::End => duration as i64,
                };
                Some(BarDrag::Trim {
                    side,
                    grab: grab(self, from, None),
                    kept: 0..duration as i64,
                })
            }
            Hit::End { row, nth, down } if editing => {
                let end = self.press_end(row, nth, down)?;
                let from = self.recording.events.get(self.index_of(end)?)?.t;
                let grab = grab(self, from as i64, Some(from));
                let latest = self.bar.time_at(g, g.area.right()).max(duration as i64);
                self.begin_retime(end);
                Some(BarDrag::Retime { grab, latest })
            }
            Hit::Press { .. } => None,
            Hit::Thumb => Some(BarDrag::Thumb),
            Hit::Nothing => None,
            // The end of what's selected, in the strip, stretches it.
            Hit::Time if editing && g.on_strip(pos) && self.stretch_end_at(g, pos.x).is_some() => {
                let end = self.stretch_end_at(g, pos.x)?;
                Some(BarDrag::Stretch { end })
            }
            // Under the ruler, a drag chooses a stretch of time.
            Hit::Time if !g.on_ruler(pos) => {
                let t = self.bar.time_at(g, pos.x).clamp(0, duration as i64) as u64;
                let (shift, ctrl) = self.bar_keys;
                Some(BarDrag::Range {
                    from: t,
                    to: t,
                    how: Combine::from_keys(shift, ctrl),
                })
            }
            _ => Some(BarDrag::Scrub),
        }
    }

    fn continue_bar_drag(&mut self, ui: &egui::Ui, g: &bar::Geometry, drag: &mut BarDrag, x: f32) {
        let duration = self.recording.duration_us();
        match drag {
            BarDrag::Thumb => self.bar.thumb_to(g, x, duration),
            BarDrag::Range { to, .. } => {
                if self.bar.pan_at_edge(g, x, duration) {
                    ui.ctx().request_repaint();
                }
                *to = self.bar.time_at(g, x).clamp(0, duration as i64) as u64;
            }
            BarDrag::Stretch { end } => {
                let Some(r) = self.selection.ranges().first().cloned() else {
                    return;
                };
                let old = (r.end - r.start) as f64;
                let (shortest, longest) = (old / MAX_SPEED, old / MIN_SPEED);
                if self.bar.pan_at_edge(g, x, r.start + longest as u64) {
                    ui.ctx().request_repaint();
                }
                let t = self.bar.time_at(g, x).max(0) as f64 - r.start as f64;
                *end = r.start + t.clamp(shortest.max(1.0), longest) as u64;
            }
            BarDrag::Scrub => {
                if self.bar.pan_at_edge(g, x, duration) {
                    ui.ctx().request_repaint();
                }
                self.playhead = self.bar.time_at(g, x).clamp(0, duration as i64) as u64;
            }
            BarDrag::Retime { grab, latest } => {
                // Never further than it could be seen to, or the bar would run away.
                if self.bar.pan_at_edge(g, x, *latest as u64) {
                    ui.ctx().request_repaint();
                }
                let t = grab.time(&self.bar, g, x).clamp(0, *latest);
                self.retime_to(t as u64);
            }
            BarDrag::Trim { side, grab, kept } => {
                let series = self.series();
                let back_out = series.map_or(0, |s| -(s.kept.start as i64));
                let reach = match side {
                    Side::Start => duration,
                    // It can be dragged out, for a wait.
                    Side::End => duration.max(kept.end.max(0) as u64).saturating_mul(2),
                };
                if self.bar.pan_at_edge(g, x, reach) {
                    ui.ctx().request_repaint();
                }
                let t = grab.time(&self.bar, g, x);
                match side {
                    Side::Start => kept.start = t.min(kept.end - SHORTEST_US).max(back_out),
                    Side::End => {
                        kept.end = t.max(kept.start + SHORTEST_US).min(LONGEST_US);
                    }
                }
            }
        }
    }

    fn bar_click(&mut self, g: &bar::Geometry, pos: Pos2) {
        let duration = self.recording.duration_us();
        let t = self.bar.time_at(g, pos.x).clamp(0, duration as i64) as u64;
        match self.bar.hit(g, &self.lanes, &self.show_on_bar(), pos) {
            Hit::End { row, nth, down } => self.selected = self.press_end(row, nth, down),
            Hit::Press { row, nth } => {
                let press = self.lanes.rows[row].presses[nth];
                let down = press.up.is_none() || t <= (press.down_t + press.up_t) / 2;
                self.selected = self.press_end(row, nth, down);
                self.playhead = t;
            }
            Hit::Time if g.on_strip(pos) && !self.splits.is_empty() => {
                let (shift, ctrl) = self.bar_keys;
                let clip = Selection::new(std::iter::once(self.clip_at(t)), duration);
                self.combine(clip, Combine::from_keys(shift, ctrl));
            }
            Hit::Time => {
                self.selected = None;
                self.playhead = t;
            }
            Hit::Thumb => self.bar.thumb_to(g, pos.x, duration),
            Hit::Trim(_) | Hit::Nothing => {}
        }
        self.playing = false;
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        if !self.can_edit() {
            return;
        }
        let Some(end) = self.selected else {
            return;
        };
        let Some(index) = self.index_of(end) else {
            return;
        };
        let Some(event) = self.recording.events.get(index).copied() else {
            return;
        };
        let Some(press) = self
            .presses
            .iter()
            .find(|p| p.down == index || p.up == Some(index))
            .copied()
        else {
            return;
        };
        {
            ui.label(RichText::new("Selected press:").strong());
            let mut input = press.input;
            egui::ComboBox::from_id_salt("selected-input")
                .selected_text(input.to_string())
                .height(300.0)
                .show_ui(ui, |ui| {
                    for (option, label) in input_kinds() {
                        ui.selectable_value(&mut input, option, label);
                    }
                });
            if input != press.input {
                match change_input(&self.recording, index, input) {
                    Ok(next) => {
                        self.error = None;
                        self.apply(next);
                        self.selected = self.end_at(index);
                    }
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
            ui.label(if press.down == index {
                "goes down at"
            } else {
                "comes up at"
            });
            let mut ms = event.t as f64 / 1000.0;
            let response = ui.add(
                egui::DragValue::new(&mut ms)
                    .speed(5.0)
                    .range(0.0..=f64::MAX)
                    .suffix(" ms")
                    .max_decimals(1),
            );
            if response.drag_started() || response.gained_focus() {
                self.begin_retime(end);
            }
            if response.changed() {
                if self.retime.as_ref().is_none_or(|r| r.end != end) {
                    self.begin_retime(end);
                }
                self.retime_to((ms * 1000.0).round() as u64);
            }
            // Typing is one undo too, from clicking the box to leaving it.
            let holding = response.dragged() || response.has_focus();
            if response.drag_stopped() || response.lost_focus() || (response.changed() && !holding)
            {
                self.finish_gesture();
            }
            if ui.button("Delete press").clicked() {
                let next = delete_event(&self.recording, index);
                self.selected = None;
                self.apply(next);
            }
        }
    }
}

/// A menu with fields in it: clicking one to type in it mustn't close the menu,
/// so only a click outside, or a button that calls `close`, does.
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
mod tests {
    use super::*;
    use crate::bar::{LABEL_WIDTH, ROW_HEIGHT};
    use follow_core::amend::drag_path;
    use follow_core::math::{compile, Step};

    fn circle() -> Recording {
        compile(
            &[Step::Circle {
                radius: 100.0,
                turns: 1.0,
                start_degrees: 0.0,
                clockwise: true,
                duration: "1s".into(),
            }],
            None,
        )
        .unwrap()
    }

    fn view() -> AmendView {
        AmendView::new("p".into(), circle(), MouseMode::Relative, true)
    }

    fn canvas_rect() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))
    }

    /// Drags on the canvas from one path coordinate to another.
    fn drag_on(v: &mut AmendView, from: (f64, f64), to: (f64, f64), shift: bool) {
        let surface = v.make_view(canvas_rect());
        let (a, b) = (
            surface.to_screen(from.0, from.1),
            surface.to_screen(to.0, to.1),
        );
        let mut t = PointerTracker::default();
        let feed = |v: &mut AmendView, p: Pointer| v.pointer_input(&p, &surface, Surface::Canvas);
        feed(v, t.press(a));
        for i in 1..=5 {
            let pos = a + (b - a) * (i as f32 / 5.0);
            feed(v, t.moved(pos, shift));
        }
        feed(v, t.release(b));
    }

    fn click_on(v: &mut AmendView, at: (f64, f64)) {
        let surface = v.make_view(canvas_rect());
        let a = surface.to_screen(at.0, at.1);
        let mut t = PointerTracker::default();
        let p = t.press(a);
        v.pointer_input(&p, &surface, Surface::Canvas);
        let p = t.release(a);
        v.pointer_input(&p, &surface, Surface::Canvas);
    }

    #[test]
    fn undo_redo_and_dirty_tracking() {
        let mut v = view();
        assert!(!v.is_dirty());
        let original = v.recording.clone();
        v.apply(drag_path(&original, false, 10, 5.0, 5.0, 3));
        assert!(v.is_dirty());
        v.undo();
        assert_eq!(v.recording, original);
        assert!(!v.is_dirty());
        v.redo();
        assert!(v.is_dirty());
        v.mark_saved();
        assert!(!v.is_dirty());
        v.apply(delete_event(&v.recording.clone(), 0));
        v.revert();
        assert!(!v.is_dirty());
    }

    #[test]
    fn view_maps_both_ways() {
        let mut v = view();
        let view = v.make_view(canvas_rect());
        let (x, y) = view.to_world(view.to_screen(37.0, -12.0));
        assert!((x - 37.0).abs() < 0.01 && (y + 12.0).abs() < 0.01);
    }

    #[test]
    fn hit_testing_finds_points_and_splits_long_segments() {
        let r = compile(
            &[Step::Line {
                dx: 100.0,
                dy: 0.0,
                duration: "8ms".into(),
            }],
            None,
        )
        .unwrap();
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        assert_eq!(v.points.len(), 2);
        let view = v.make_view(canvas_rect());
        let on = view.to_screen(50.0, 0.0);
        let (segment, split) = v.path_hit(&view, on).unwrap();
        assert_eq!(segment, 0);
        assert!((split.unwrap() - 0.5).abs() < 0.01, "mid-segment splits");
        assert_eq!(
            v.path_hit(&view, view.to_screen(100.0, 0.0)),
            Some((1, None))
        );
        assert_eq!(v.path_hit(&view, view.to_screen(50.0, 40.0)), None);
    }

    #[test]
    fn the_fit_holds_while_editing_and_resets_on_request() {
        let mut v = view();
        let before = v.make_view(canvas_rect()).to_screen(10.0, 10.0);
        let bent = drag_path(&v.recording.clone(), false, 30, 500.0, 500.0, 5);
        v.apply(bent);
        assert_eq!(v.make_view(canvas_rect()).to_screen(10.0, 10.0), before);
        v.fit = None;
        assert_ne!(v.make_view(canvas_rect()).to_screen(10.0, 10.0), before);
    }

    #[test]
    fn a_blank_page_is_true_size_and_starts_with_the_pen() {
        let blank = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![],
        };
        let mut v = AmendView::new("p".into(), blank, MouseMode::Relative, true);
        assert_eq!(v.tool, Tool::Pen);
        let surface = v.make_view(canvas_rect());
        assert_eq!(surface.scale, 1.0);
        drag_on(&mut v, (0.0, 0.0), (300.0, 0.0), false);
        let end = v.points[v.points.len() - 1];
        assert!((end.x - 300.0).abs() <= 1.0, "{end:?}");
        assert_eq!(
            v.make_view(canvas_rect()).scale,
            1.0,
            "and stays that way as it's drawn on"
        );
    }

    #[test]
    fn the_first_line_on_a_blank_page_starts_the_script_and_stays_where_drawn() {
        let blank = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![],
        };
        let mut v = AmendView::new("p".into(), blank, MouseMode::Relative, true);
        let before = v.make_view(canvas_rect());
        let drawn_at = before.to_screen(150.0, 80.0);
        drag_on(&mut v, (150.0, 80.0), (350.0, 80.0), false);
        let p = v.presses[0];
        assert_eq!(
            exact_position_at(&v.points, p.down_t),
            (0.0, 0.0),
            "no travel first"
        );
        assert_eq!(exact_position_at(&v.points, p.up_t), (200.0, 0.0));
        let after = v.make_view(canvas_rect());
        let shown = after.to_screen(0.0, 0.0);
        assert!(
            (shown - drawn_at).length() < 1.0,
            "{shown:?} vs {drawn_at:?}"
        );
    }

    #[test]
    fn many_presses_only_label_near_the_pointer() {
        let mut r = circle();
        for i in 0..10 {
            r = add_press(
                &r,
                Input::Key(Key::from_name("KeyE").unwrap()),
                i * 90_000,
                10_000,
            )
            .unwrap();
        }
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        let surface = v.make_view(canvas_rect());
        let labels = |v: &AmendView, s: &View| {
            v.scene(s)
                .items
                .iter()
                .filter(|i| matches!(i, Item::Label { .. }))
                .count()
        };
        assert_eq!(labels(&v, &surface), 0);
        let at = exact_position_at(&v.points, 0);
        v.hover = Some(surface.to_screen(at.0, at.1));
        assert!(labels(&v, &surface) >= 1);
    }

    #[test]
    fn lines_carry_arrowheads_in_their_own_colour() {
        let mut v = view();
        let surface = v.make_view(canvas_rect());
        let colours = |v: &AmendView| -> Vec<Rgba> {
            v.scene(&surface)
                .items
                .iter()
                .filter_map(|i| match i {
                    Item::Arrow { colour, .. } => Some(*colour),
                    _ => None,
                })
                .collect()
        };
        let idle = colours(&v);
        assert!(!idle.is_empty());
        assert!(idle.iter().all(|c| *c == STROKE_IDLE));

        v.playhead = v.recording.duration_us() / 2;
        let half = colours(&v);
        assert!(half.contains(&PLAYHEAD) && half.contains(&STROKE_IDLE));

        v.playhead = 0;
        let end = v.recording.duration_us();
        v.apply(add_press(&v.recording, Input::Button(MouseButton::Left), 1, end - 2).unwrap());
        assert!(colours(&v).contains(&STROKE_HELD));
    }

    #[test]
    fn dragging_bar_ends_keeps_to_the_undo_limit() {
        let r = add_press(
            &circle(),
            Input::Button(MouseButton::Left),
            300_000,
            300_000,
        )
        .unwrap();
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        for _ in 0..MAX_UNDO {
            let now = v.recording.clone();
            v.remember(now, None);
        }
        v.bar.snap = false;
        let mut d = Driven::new(v);
        let (bars, zero, _) = d.strip();
        let from = Pos2::new(bars[0].left() + 0.5, zero.y);
        d.drag(from, from - Vec2::new(30.0, 0.0), 4);
        let mut v = d.v;
        assert!(v.is_dirty(), "the drag moved the press");
        assert_eq!(v.undo.len(), MAX_UNDO);
        v.undo();
        assert!(!v.is_dirty(), "one undo puts it back");
    }

    fn blank_page() -> AmendView {
        let blank = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![],
        };
        AmendView::new("p".into(), blank, MouseMode::Relative, true)
    }

    /// Draws with the pen through screen points, showing each frame as the app does.
    fn pen_through(v: &mut AmendView, surface: &View, kind: Surface, points: &[Pos2]) {
        v.tool = Tool::Pen;
        let mut t = PointerTracker::default();
        v.pointer_input(&t.press(points[0]), surface, kind);
        for p in &points[1..] {
            v.pointer_input(&t.moved(*p, false), surface, kind);
            v.scene(surface);
        }
        v.pointer_input(&t.release(points[points.len() - 1]), surface, kind);
    }

    fn arrow_centres(v: &mut AmendView) -> Vec<Pos2> {
        let surface = v.make_view(canvas_rect());
        v.scene(&surface)
            .items
            .iter()
            .filter_map(|i| match i {
                // Halfway from the tip to the back.
                Item::Arrow { points: p, .. } => Some(Pos2::new(
                    p[0][0] / 2.0 + (p[1][0] + p[2][0]) / 4.0,
                    p[0][1] / 2.0 + (p[1][1] + p[2][1]) / 4.0,
                )),
                _ => None,
            })
            .collect()
    }

    fn upward(length: i32) -> Vec<Pos2> {
        (0..=length / 4)
            .map(|i| Pos2::new(300.0 + i as f32, 560.0 - 4.0 * i as f32))
            .collect()
    }

    #[test]
    fn undone_strokes_leave_no_arrowheads_for_the_next() {
        let draw = |v: &mut AmendView, length| {
            let surface = v.make_view(canvas_rect());
            pen_through(v, &surface, Surface::Canvas, &upward(length));
            arrow_centres(v);
        };
        let mut alone = blank_page();
        draw(&mut alone, 420);
        for arrows_shown in [true, false] {
            let mut v = blank_page();
            for length in [200, 260, 320] {
                draw(&mut v, length);
                v.show_arrows = arrows_shown;
                v.undo();
                arrow_centres(&mut v);
                v.show_arrows = true;
            }
            draw(&mut v, 420);
            assert_eq!(arrow_centres(&mut v).len(), arrow_centres(&mut alone).len());
        }
    }

    #[test]
    fn a_slow_shaky_start_doesnt_bundle_arrowheads() {
        let mut points: Vec<Pos2> = (0..900)
            .map(|i| {
                let i = i as f32;
                let (x, y) = ((i * 2.1).sin() * 1.6, (i * 1.3).cos() * 1.6);
                Pos2::new(300.0 + i * 0.04 + x, 300.0 + y)
            })
            .collect();
        points.extend((1..100).map(|i| Pos2::new(336.0 + i as f32 * 4.0, 300.0)));
        let mut v = blank_page();
        let surface = v.make_view(canvas_rect());
        pen_through(&mut v, &surface, Surface::Canvas, &points);
        let centres = arrow_centres(&mut v);
        assert!(!centres.is_empty());
        for (i, a) in centres.iter().enumerate() {
            for b in &centres[i + 1..] {
                assert!((*a - *b).length() > 45.0, "{a:?} and {b:?}");
            }
        }
    }

    #[test]
    fn tracing_over_a_line_doesnt_double_its_arrowheads() {
        let mut v = blank_page();
        for _ in 0..3 {
            let surface = v.make_view(canvas_rect());
            pen_through(&mut v, &surface, Surface::Canvas, &upward(420));
            // The blank page shifts to keep the first line where it was drawn.
            let centres = arrow_centres(&mut v);
            for (i, a) in centres.iter().enumerate() {
                for b in &centres[i + 1..] {
                    assert!((*a - *b).length() > 15.0, "{a:?} and {b:?}");
                }
            }
        }
    }

    #[test]
    fn the_first_line_on_the_overlay_stays_where_drawn() {
        for (px, scale, left) in [
            (1.0, 1.0, 0.0),
            (1.5, 1.0, 0.0),
            (1.0, 2.5, -1920.0),
            (2.0, 0.5, -1920.0),
        ] {
            let screen = (left, 0.0, 1920.0, 1080.0);
            let window = (left + 1.0, 1.0);
            let kind = Surface::Overlay {
                px_per_unit: px as f32,
            };
            let mut v = blank_page();
            v.overlay_scale = scale;
            let surface = v.overlay_view(window, screen, px);
            let from = Pos2::new(120.0, 90.0);
            pen_through(&mut v, &surface, kind, &[from, Pos2::new(330.0, 90.0)]);
            let after = v.overlay_view(window, screen, px);
            let shown = after.to_screen(0.0, 0.0);
            assert!((shown - from).length() < 1.0, "{shown:?} vs {from:?}");
        }
    }

    #[test]
    fn a_click_for_a_first_dot_on_the_overlay_stays_put() {
        let screen = (0.0, 0.0, 1920.0, 1080.0);
        let kind = Surface::Overlay { px_per_unit: 1.0 };
        let mut v = blank_page();
        let surface = v.overlay_view((0.0, 0.0), screen, 1.0);
        let at = Pos2::new(300.0, 250.0);
        pen_through(&mut v, &surface, kind, &[at]);
        let after = v.overlay_view((0.0, 0.0), screen, 1.0);
        assert!((after.to_screen(0.0, 0.0) - at).length() < 1.0);
    }

    #[test]
    fn drawing_in_the_editor_keeps_an_open_overlay_in_step() {
        let screen = (0.0, 0.0, 1920.0, 1080.0);
        let mut v = blank_page();
        let overlay = v.overlay_view((0.0, 0.0), screen, 1.0);
        let canvas = v.make_view(canvas_rect());
        let from = Pos2::new(150.0, 120.0);
        let world = canvas.to_world(from);
        let drafted = overlay.to_screen(world.0, world.1);
        pen_through(
            &mut v,
            &canvas,
            Surface::Canvas,
            &[from, Pos2::new(350.0, 120.0)],
        );
        let after = v.overlay_view((0.0, 0.0), screen, 1.0);
        assert!((after.to_screen(0.0, 0.0) - drafted).length() < 1.0);
    }

    #[test]
    fn undo_across_a_new_recording_fits_what_it_shows() {
        let mut v = view();
        let line = |dx| {
            compile(
                &[Step::Line {
                    dx,
                    dy: 0.0,
                    duration: "1s".into(),
                }],
                None,
            )
            .unwrap()
        };
        v.apply(line(100.0));
        v.take_new_recording(line(5000.0), MouseMode::Relative);
        let end_shows = |v: &mut AmendView, x: f64| {
            let surface = v.make_view(canvas_rect());
            canvas_rect().contains(surface.to_screen(x, 0.0))
        };
        assert!(end_shows(&mut v, 5000.0));
        v.undo();
        assert!(end_shows(&mut v, 100.0) && end_shows(&mut v, 0.0));
        v.redo();
        assert!(end_shows(&mut v, 5000.0));
    }

    #[test]
    fn rubbing_slowly_along_a_line_leaves_the_rest_of_it() {
        for eraser in [10.0, 30.0, 80.0] {
            let r = compile(
                &[Step::Line {
                    dx: 800.0,
                    dy: 0.0,
                    duration: "1600ms".into(),
                }],
                None,
            )
            .unwrap();
            let r = add_press(&r, Input::Button(MouseButton::Left), 1_000, 1_598_000).unwrap();
            let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
            v.tool = Tool::Eraser;
            v.eraser_size = eraser;
            let surface = v.make_view(canvas_rect());
            let (a, b) = (surface.to_screen(300.0, 0.0), surface.to_screen(500.0, 0.0));
            let mut t = PointerTracker::default();
            v.pointer_input(&t.press(a), &surface, Surface::Canvas);
            let steps = (b.x - a.x) as usize;
            for i in 1..=steps {
                let at = a + (b - a) * (i as f32 / steps as f32);
                v.pointer_input(&t.moved(at, false), &surface, Surface::Canvas);
            }
            v.pointer_input(&t.release(b), &surface, Surface::Canvas);
            let held: Vec<(f64, f64)> = v
                .presses
                .iter()
                .map(|p| {
                    let at = |t| exact_position_at(&v.points, t).0;
                    (at(p.down_t), at(p.up_t))
                })
                .collect();
            let slack = f64::from(eraser) / surface.scale / 2.0 + 16.0;
            assert_eq!(held.len(), 2, "eraser {eraser}: {held:?}");
            assert!(
                (held[0].1 - 300.0).abs() <= slack,
                "eraser {eraser}: {held:?}"
            );
            assert!(
                (held[1].0 - 500.0).abs() <= slack,
                "eraser {eraser}: {held:?}"
            );
        }
    }

    #[test]
    fn every_input_kind_has_a_name() {
        let kinds = input_kinds();
        assert_eq!(kinds.len(), 5 + KEYS.len());
        assert!(kinds.iter().all(|(_, name)| !name.is_empty()));
    }

    #[test]
    fn overlay_mapping_is_true_size_at_any_display_scale() {
        for ppp in [1.0f64, 1.25, 2.0] {
            let mut v = view();
            let surface = v.overlay_view((0.0, 0.0), (0.0, 0.0, 1920.0, 1080.0), ppp);
            let (a, b) = (surface.to_screen(0.0, 0.0), surface.to_screen(100.0, 0.0));
            assert!((f64::from(b.x - a.x) * ppp - 100.0).abs() < 0.01);
            assert!(
                (f64::from(a.x) * ppp - 960.0).abs() < 0.01,
                "starts at the screen's centre"
            );
        }
    }

    #[test]
    fn overlay_mapping_accounts_for_monitors_left_of_the_main_one() {
        let mut v = view();
        // Desktop from x=-1920: the window's corner is there.
        let surface = v.overlay_view((-1920.0, 0.0), (-1920.0, 0.0, 3840.0, 1080.0), 1.0);
        assert!((surface.to_screen(0.0, 0.0).x - 1920.0).abs() < 0.01);
    }

    #[test]
    fn adding_a_press_respects_overlaps() {
        let mut v = view();
        v.new_input = Input::Key(Key::from_name("KeyE").unwrap());
        v.add_press_at(500_000);
        assert_eq!(v.presses.len(), 1);
        assert_eq!(v.playhead, 500_000);
        v.add_press_at(520_000);
        assert!(v.error.is_some(), "overlapping press is refused");
        assert_eq!(v.presses.len(), 1);
    }

    #[test]
    fn the_press_tool_adds_where_the_line_is_clicked() {
        let mut v = view();
        v.tool = Tool::Press;
        let p = v.points[v.points.len() / 2];
        click_on(&mut v, (p.x, p.y));
        assert_eq!(v.presses.len(), 1);
        assert!(v.presses[0].down_t.abs_diff(p.t) < 20_000);
    }

    #[test]
    fn dragging_a_click_moves_it_and_bends_the_line_to_it() {
        let mut r = compile(
            &[Step::Line {
                dx: 800.0,
                dy: 0.0,
                duration: "1600ms".into(),
            }],
            None,
        )
        .unwrap();
        r = add_press(&r, Input::Button(MouseButton::Left), 800_000, 8_000).unwrap();
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        let before = exact_position_at(&v.points, 800_000);
        drag_on(&mut v, before, (before.0, 150.0), false);
        let after = exact_position_at(&v.points, v.presses[0].down_t);
        assert!((after.1 - 150.0).abs() <= 1.0, "{after:?}");
        assert_eq!(v.presses[0].down_t, 800_000, "its moment doesn't change");
        assert!(v.is_dirty());
        v.undo();
        assert!(!v.is_dirty(), "one undo puts it back");
    }

    #[test]
    fn shift_dragging_a_click_slides_it_along_the_line() {
        let mut r = compile(
            &[Step::Line {
                dx: 800.0,
                dy: 0.0,
                duration: "1600ms".into(),
            }],
            None,
        )
        .unwrap();
        r = add_press(&r, Input::Button(MouseButton::Left), 800_000, 8_000).unwrap();
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        let before = exact_position_at(&v.points, 800_000);
        drag_on(&mut v, before, (100.0, 0.0), true);
        // A press can't pass its own release, so move the press back.
        assert!(v.presses[0].down_t < 300_000, "{}", v.presses[0].down_t);
        assert!(
            v.points.iter().all(|p| p.y == 0.0),
            "the line stays straight"
        );
    }

    #[test]
    fn the_pen_draws_a_new_line_and_a_click_makes_a_dot() {
        let mut v = AmendView::new(
            "p".into(),
            Recording {
                header: follow_core::recording::Header::new(false),
                events: vec![],
            },
            MouseMode::Relative,
            true,
        );
        v.tool = Tool::Pen;
        drag_on(&mut v, (0.0, 0.0), (200.0, 100.0), false);
        assert!(v.has_motion());
        let end = v.points[v.points.len() - 1];
        assert!(
            (end.x - 200.0).abs() <= 1.0 && (end.y - 100.0).abs() <= 1.0,
            "{end:?}"
        );
        assert_eq!(v.presses.len(), 1, "left button by default");
        let drawn = v.presses.len();
        click_on(&mut v, (300.0, 100.0));
        assert_eq!(
            v.presses.len(),
            drawn + 1,
            "a click with the pen adds a click"
        );
    }

    #[test]
    fn the_line_tool_draws_straight_whatever_the_pointer_does() {
        let mut v = view();
        v.tool = Tool::Line;
        v.pen_button = None;
        let before = v.points.len();
        drag_on(&mut v, (500.0, 0.0), (700.0, 0.0), false);
        assert!(v.points.len() > before);
        let end = v.points[v.points.len() - 1];
        assert!((end.x - 700.0).abs() <= 1.0);
    }

    #[test]
    fn the_eraser_rubs_out_and_leaves_the_ends_in_place() {
        let mut r = compile(
            &[Step::Line {
                dx: 800.0,
                dy: 0.0,
                duration: "1600ms".into(),
            }],
            None,
        )
        .unwrap();
        r = add_press(&r, Input::Button(MouseButton::Left), 1_000, 1_590_000).unwrap();
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        v.tool = Tool::Eraser;
        v.eraser_size = 30.0;
        let surface = v.make_view(canvas_rect());
        drag_on(&mut v, (300.0, 0.0), (500.0, 0.0), false);
        let _ = surface;
        assert_eq!(v.presses.len(), 2, "one stroke became two");
        let end = v.points[v.points.len() - 1];
        assert_eq!(
            (end.x, end.y),
            (800.0, 0.0),
            "what's after the gap doesn't move"
        );
        v.undo();
        assert_eq!(v.presses.len(), 1, "one undo restores it all");
    }

    #[test]
    fn the_eraser_removes_a_click_it_touches() {
        let r = add_press(
            &circle(),
            Input::Key(Key::from_name("KeyE").unwrap()),
            400_000,
            100_000,
        )
        .unwrap();
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        v.tool = Tool::Eraser;
        let at = exact_position_at(&v.points, 400_000);
        click_on(&mut v, at);
        assert!(v.presses.len() < 2, "{:?}", v.presses);
    }

    #[test]
    fn a_waiting_question_blocks_drawing_and_shortcuts() {
        let mut v = view();
        v.set_paused(true);
        let before = v.recording.clone();
        v.tool = Tool::Pen;
        drag_on(&mut v, (0.0, 0.0), (50.0, 50.0), false);
        click_on(&mut v, (0.0, 0.0));
        assert_eq!(v.recording, before);

        v.apply(drag_path(&before, false, 10, 5.0, 5.0, 3));
        let edited = v.recording.clone();
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let input = egui::RawInput {
            events: vec![
                key(egui::Key::Z, egui::Modifiers::COMMAND),
                key(egui::Key::S, egui::Modifiers::COMMAND),
                key(egui::Key::E, egui::Modifiers::NONE),
                key(egui::Key::Space, egui::Modifiers::NONE),
            ],
            ..Default::default()
        };
        let _ = egui::Context::default().run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut action = None;
                v.shortcuts(ui, &mut action, false);
                assert!(action.is_none(), "no save");
            });
        });
        assert_eq!(v.recording, edited, "no undo");
        assert!(
            v.tool == Tool::Pen && !v.playing,
            "no tool change or preview"
        );
    }

    #[test]
    fn locked_views_do_not_edit() {
        let mut v = view();
        v.set_locked(true);
        v.tool = Tool::Pen;
        let before = v.recording.clone();
        drag_on(&mut v, (0.0, 0.0), (50.0, 50.0), false);
        click_on(&mut v, (0.0, 0.0));
        assert_eq!(v.recording, before);
    }

    #[test]
    fn remove_jitter_is_undoable_and_says_when_theres_nothing_to_do() {
        let mut v = AmendView::new(
            "p".into(),
            Recording {
                header: follow_core::recording::Header::new(false),
                events: vec![],
            },
            MouseMode::Relative,
            true,
        );
        v.remove_jitter(Smoothing::Medium);
        assert!(v
            .note
            .as_deref()
            .is_some_and(|n| n.contains("no mouse movement")));
        let mut v = view();
        let original = v.recording.clone();
        v.remove_jitter(Smoothing::Strong);
        assert!(v.is_dirty());
        v.undo();
        assert_eq!(v.recording, original);
    }

    #[test]
    fn tracker_tells_clicks_from_drags() {
        let mut t = PointerTracker::default();
        t.press(Pos2::new(10.0, 10.0));
        let m = t.moved(Pos2::new(11.0, 10.0), false);
        assert!(!m.started && !m.dragging);
        assert!(t.release(Pos2::new(11.0, 10.0)).clicked);

        t.press(Pos2::new(10.0, 10.0));
        let m = t.moved(Pos2::new(30.0, 10.0), true);
        assert!(m.started && m.dragging && m.shift);
        let m = t.moved(Pos2::new(35.0, 10.0), false);
        assert!(!m.started && m.dragging);
        assert_eq!(m.delta, Vec2::new(5.0, 0.0));
        let r = t.release(Pos2::new(35.0, 10.0));
        assert!(r.stopped && !r.clicked);

        let hover = t.moved(Pos2::new(1.0, 1.0), false);
        assert!(!hover.dragging && !hover.started);
    }

    /// The editor as the app shows it, driven by real pointer events.
    struct Driven {
        v: AmendView,
        ctx: egui::Context,
        at: Pos2,
    }

    impl Driven {
        fn new(v: AmendView) -> Self {
            let mut d = Driven {
                v,
                ctx: egui::Context::default(),
                at: Pos2::ZERO,
            };
            d.frame(vec![]);
            d.frame(vec![]);
            d
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            let input = egui::RawInput {
                screen_rect: Some(canvas_rect()),
                events,
                ..Default::default()
            };
            let v = &mut self.v;
            self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut overlay = OverlayMode::Off;
                    v.ui(ui, false, &mut overlay);
                });
            })
        }

        fn move_to(&mut self, to: Pos2) {
            self.at = to;
            self.frame(vec![egui::Event::PointerMoved(to)]);
        }

        fn button(&mut self, button: egui::PointerButton, pressed: bool) {
            self.frame(vec![egui::Event::PointerButton {
                pos: self.at,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }

        fn drag_with(&mut self, button: egui::PointerButton, from: Pos2, to: Pos2, steps: usize) {
            self.move_to(from);
            self.button(button, true);
            for i in 1..=steps {
                self.move_to(from + (to - from) * (i as f32 / steps as f32));
            }
            self.button(button, false);
            self.frame(vec![]);
        }

        fn drag(&mut self, from: Pos2, to: Pos2, steps: usize) {
            self.drag_with(egui::PointerButton::Primary, from, to, steps);
        }

        fn click(&mut self, at: Pos2) {
            self.drag(at, at, 1);
        }

        /// The first row's bars in the timing strip, and where time 0 and the end are.
        fn strip(&mut self) -> (Vec<Rect>, Pos2, f32) {
            let output = self.frame(vec![]);
            let mut bars: Vec<Rect> = Vec::new();
            let mut label = None;
            let mut right = 0.0f32;
            for clipped in &output.shapes {
                match &clipped.shape {
                    egui::Shape::Rect(r)
                        if r.fill == colour32(MARKER) || r.fill == colour32(SELECTED) =>
                    {
                        if r.rect.height() == ROW_HEIGHT - 4.0 {
                            bars.push(r.rect);
                            right = clipped.clip_rect.right();
                        }
                    }
                    egui::Shape::Text(t) if t.galley.text() == "Mouse left" => label = Some(t.pos),
                    _ => {}
                }
            }
            let label = label.expect("a row for the left button");
            bars.retain(|b| (b.top() - label.y).abs() < 5.0);
            bars.sort_by(|a, b| a.left().total_cmp(&b.left()));
            let left = label.x + LABEL_WIDTH;
            let middle = Pos2::new(left, bars[0].center().y);
            (bars, middle, right - bar::END_ROOM - left)
        }

        fn canvas(&mut self) -> Rect {
            let output = self.frame(vec![]);
            let fill = self.ctx.style().visuals.extreme_bg_color;
            output
                .shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Rect(r) if r.fill == fill && r.rect.height() >= 150.0 => {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .expect("the canvas")
        }
    }

    fn left() -> Input {
        Input::Button(MouseButton::Left)
    }

    /// A press from 0.3s to 0.6s, in a script that's 1.2s long.
    fn timed_press(moving: bool, others: u64) -> AmendView {
        let step = if moving {
            Step::Line {
                dx: 500.0,
                dy: 0.0,
                duration: "1200ms".into(),
            }
        } else {
            Step::Wait {
                duration: "1200ms".into(),
            }
        };
        let mut r = compile(&[step], None).unwrap();
        r = add_press(&r, left(), 300_000, 300_000).unwrap();
        let key = Input::Key(Key::from_name("KeyW").unwrap());
        for i in 0..others {
            r = add_press(&r, key, 620_000 + i * 28_000, 9_000).unwrap();
        }
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        // Where a drag lands exactly is what's tested.
        v.bar.snap = false;
        v
    }

    fn left_press(v: &AmendView) -> Press {
        *v.presses.iter().find(|p| p.input == left()).unwrap()
    }

    #[test]
    fn a_bar_end_follows_the_pointer_past_motion_and_other_presses() {
        for moving in [false, true] {
            for others in [0, 1, 9] {
                for steps in [2, 7, 30, 200] {
                    for (end, to) in [
                        (true, 900_000u64),
                        (true, 400_000),
                        (false, 100_000),
                        (false, 500_000),
                    ] {
                        let mut d = Driven::new(timed_press(moving, others));
                        let (bars, zero, width) = d.strip();
                        let x = if end { bars[0].right() } else { bars[0].left() };
                        let from = Pos2::new(x, zero.y);
                        let by = Pos2::new(zero.x + width * to as f32 / 1_200_000.0, zero.y);
                        d.drag(from, by, steps);
                        let press = left_press(&d.v);
                        let landed = if end { press.up_t } else { press.down_t };
                        let pixel = (1_200_000.0 / width) as u64;
                        assert!(
                            landed.abs_diff(to) <= pixel * 2,
                            "moving {moving}, {others} others, {steps} steps, to {to}: {landed}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn dragging_the_last_event_doesnt_run_away() {
        let key = Input::Key(Key::from_name("KeyW").unwrap());
        let mut r = compile(
            &[Step::Wait {
                duration: "1ms".into(),
            }],
            None,
        )
        .unwrap();
        r = add_press(&r, key, 10_000, 20_000).unwrap();
        r = add_press(&r, left(), 50_000, 1_150_000).unwrap();
        let mut d = Driven::new(AmendView::new("p".into(), r, MouseMode::Relative, true));
        let (bars, zero, width) = d.strip();
        let y = bars[0].center().y;
        let end = zero.x + width - 1.0;
        d.move_to(Pos2::new(end, y));
        d.button(egui::PointerButton::Primary, true);
        let target = Pos2::new(zero.x + width * (800.0 / 1200.0), y);
        for _ in 0..20 {
            d.move_to(target);
        }
        d.button(egui::PointerButton::Primary, false);
        let up = left_press(&d.v).up_t;
        assert!(up.abs_diff(800_000) < 12_000, "{up}");
    }

    #[test]
    fn a_short_bars_start_can_be_grabbed() {
        let r = compile(
            &[Step::Wait {
                duration: "1200ms".into(),
            }],
            None,
        )
        .unwrap();
        let r = add_press(&r, left(), 500_000, 10_000).unwrap();
        let mut d = Driven::new(AmendView::new("p".into(), r, MouseMode::Relative, true));
        let (bars, zero, _) = d.strip();
        let from = Pos2::new(bars[0].left() + 0.5, zero.y);
        d.drag(from, from - Vec2::new(80.0, 0.0), 8);
        let press = left_press(&d.v);
        assert!(press.down_t < 450_000 && press.up_t == 510_000, "{press:?}");
    }

    #[test]
    fn a_bar_drag_is_one_undo_and_none_if_it_ends_where_it_began() {
        let mut d = Driven::new(timed_press(true, 0));
        let (bars, zero, _) = d.strip();
        let from = Pos2::new(bars[0].right(), zero.y);
        d.drag(from, from + Vec2::new(90.0, 0.0), 25);
        assert_eq!(d.v.undo.len(), 1);
        d.v.undo();
        d.frame(vec![]);
        assert!(!d.v.is_dirty());

        let mut d = Driven::new(timed_press(true, 0));
        d.move_to(from);
        d.button(egui::PointerButton::Primary, true);
        for x in [20.0, 50.0, 20.0, 0.0] {
            d.move_to(from + Vec2::new(x, 0.0));
        }
        d.button(egui::PointerButton::Primary, false);
        d.frame(vec![]);
        assert!(d.v.undo.is_empty() && !d.v.is_dirty());
    }

    #[test]
    fn an_inspector_drag_is_one_undo() {
        let mut d = Driven::new(timed_press(true, 0));
        let (bars, zero, _) = d.strip();
        d.click(Pos2::new(bars[0].right() - 1.0, zero.y));
        let output = d.frame(vec![]);
        let field = output
            .shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text().ends_with(" ms") => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            })
            .expect("the time field");
        d.drag(field, field + Vec2::new(40.0, 0.0), 10);
        assert_ne!(left_press(&d.v).up_t, 600_000, "it moved");
        assert_eq!(d.v.undo.len(), 1);
    }

    #[test]
    fn undo_keeps_the_same_press_selected() {
        let mut d = Driven::new(timed_press(true, 0));
        let (bars, zero, _) = d.strip();
        let from = Pos2::new(bars[0].right() - 1.0, zero.y);
        d.drag(from, from + Vec2::new(120.0, 0.0), 12);
        d.v.undo();
        assert_eq!(selected_index(&d.v), left_press(&d.v).up);
    }

    #[test]
    fn a_drag_right_after_a_note_works() {
        for note in [false, true] {
            let mut v = view();
            v.tool = Tool::Pen;
            let before = v.points.len();
            let mut d = Driven::new(v);
            if note {
                d.v.note = Some("Jitter removed".into());
                d.frame(vec![]);
                d.frame(vec![]);
            }
            let from = d.canvas().center();
            d.drag(from, from + Vec2::new(150.0, 0.0), 15);
            assert!(d.v.points.len() > before, "note {note}");
        }
    }

    #[test]
    fn selecting_doesnt_move_the_canvas() {
        let mut d = Driven::new(timed_press(true, 0));
        let before = d.canvas();
        let (bars, zero, _) = d.strip();
        d.click(Pos2::new(bars[0].right() - 1.0, zero.y));
        assert_eq!(d.canvas(), before);
    }

    #[test]
    fn only_the_left_button_edits() {
        for button in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
            let mut v = view();
            v.tool = Tool::Pen;
            let before = v.recording.clone();
            let mut d = Driven::new(v);
            let from = d.canvas().center();
            d.drag_with(button, from, from + Vec2::new(150.0, 0.0), 10);
            assert_eq!(d.v.recording, before, "{button:?}");
        }
    }

    fn long_segment() -> AmendView {
        let moved = |t, dx| follow_core::event::TimedEvent {
            t,
            event: follow_core::event::InputEvent::MoveRel { dx, dy: 0 },
        };
        let r = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![moved(100_000, 600), moved(200_000, 20)],
        };
        let r = add_press(&r, left(), 1_000, 198_000).unwrap();
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        v.tool = Tool::Eraser;
        v.eraser_size = 40.0;
        v
    }

    #[test]
    fn the_eraser_rubs_out_the_middle_of_a_long_segment() {
        let mut v = long_segment();
        click_on(&mut v, (300.0, 0.0));
        assert_eq!(v.presses.len(), 2, "one stroke became two");
        let up = exact_position_at(&v.points, v.presses[0].up_t).0;
        let down = exact_position_at(&v.points, v.presses[1].down_t).0;
        assert!(
            (250.0..300.0).contains(&up),
            "only what was brushed: up at {up}"
        );
        assert!(
            (300.0..350.0).contains(&down),
            "only what was brushed: down at {down}"
        );
        assert_eq!(v.points.last().unwrap().x, 620.0);
    }

    #[test]
    fn an_eraser_that_changes_nothing_keeps_redo() {
        let mut v = long_segment();
        v.apply(remove_jitter_or_move(&v.recording));
        v.undo();
        assert_eq!(v.redo.len(), 1);
        click_on(&mut v, (300.0, 200.0));
        drag_on(&mut v, (100.0, 180.0), (400.0, 180.0), false);
        assert_eq!((v.redo.len(), v.undo.len()), (1, 0));
    }

    fn remove_jitter_or_move(r: &Recording) -> Recording {
        drag_path(r, false, 1, 5.0, 5.0, 2)
    }

    #[test]
    fn a_drag_that_ends_where_it_began_adds_no_undo() {
        let mut v = view();
        let surface = v.make_view(canvas_rect());
        let p = v.points[40];
        let at = surface.to_screen(p.x, p.y);
        let mut t = PointerTracker::default();
        for pointer in [
            t.press(at),
            t.moved(at + Vec2::new(30.0, 30.0), false),
            t.moved(at, false),
            t.release(at),
        ] {
            v.pointer_input(&pointer, &surface, Surface::Canvas);
        }
        assert!(v.undo.is_empty());
    }

    #[test]
    fn homed_only_means_fixed_in_absolute_mode() {
        let r = Recording {
            header: follow_core::recording::Header::new(true),
            events: circle().events,
        };
        for (mode, fixed) in [(MouseMode::Relative, false), (MouseMode::Absolute, true)] {
            let v = AmendView::new("p".into(), r.clone(), mode, true);
            assert_eq!(v.is_fixed(), fixed, "{mode:?}");
        }
    }

    #[test]
    fn an_absolute_page_isnt_drawn_where_it_couldnt_play() {
        if follow_backend::supports_absolute() {
            return;
        }
        let blank = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![],
        };
        let mut v = AmendView::new("p".into(), blank, MouseMode::Absolute, true);
        v.tool = Tool::Pen;
        let surface = v.make_view(canvas_rect());
        let mut t = PointerTracker::default();
        let from = Pos2::new(100.0, 100.0);
        v.pointer_input(&t.press(from), &surface, Surface::Canvas);
        v.pointer_input(
            &t.moved(Pos2::new(300.0, 100.0), false),
            &surface,
            Surface::Canvas,
        );
        assert!(v.error.is_some() && v.drag.is_none(), "refused on press");
        v.pointer_input(
            &t.release(Pos2::new(300.0, 100.0)),
            &surface,
            Surface::Canvas,
        );
        assert!(v.recording.events.is_empty());
    }

    fn selected_index(v: &AmendView) -> Option<usize> {
        v.selected.and_then(|end| v.index_of(end))
    }

    #[test]
    fn an_interrupted_drag_keeps_what_was_drawn_and_can_be_undone() {
        for tool in [Tool::Pen, Tool::Line, Tool::Select] {
            for escape in [true, false] {
                let mut v = view();
                v.tool = tool;
                let original = v.recording.clone();
                let mut d = Driven::new(v);
                let canvas = d.canvas();
                let from = if tool == Tool::Select {
                    let surface = d.v.make_view(canvas);
                    let p = d.v.points[40];
                    surface.to_screen(p.x, p.y)
                } else {
                    canvas.center()
                };
                d.move_to(from);
                d.button(egui::PointerButton::Primary, true);
                for i in 1..=8 {
                    d.move_to(from + Vec2::new(i as f32 * 10.0, i as f32 * 4.0));
                }
                if escape {
                    d.frame(vec![egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }]);
                } else {
                    d.button(egui::PointerButton::Secondary, true);
                    d.button(egui::PointerButton::Secondary, false);
                }
                d.frame(vec![]);
                d.button(egui::PointerButton::Primary, false);
                d.frame(vec![]);
                assert!(d.v.drag.is_none(), "{tool:?}, escape {escape}");
                assert_ne!(d.v.recording, original, "{tool:?}, escape {escape}");
                assert!(!d.v.undo.is_empty(), "{tool:?}, escape {escape}");
            }
        }
    }

    /// A script that wanders, with a press across much of it, and some ties.
    fn wander(len: i32, absolute: bool, homed: bool) -> Recording {
        use follow_core::event::TimedEvent;
        let mut events = Vec::new();
        let (mut x, mut y, mut t) = (0, 0, 0);
        for i in 0..len {
            let (dx, dy) = match i * 5 / len {
                0 => (4, 1),
                1 => (1, 3),
                2 => (-2, 2),
                3 => (3, -3),
                _ => (5, 0),
            };
            (x, y) = (x + dx, y + dy);
            // Every seventh shares the microsecond before.
            t += if i % 7 == 0 { 0 } else { 8000 };
            let event = if absolute {
                InputEvent::MoveAbs {
                    x: x + 200,
                    y: y + 100,
                }
            } else {
                InputEvent::MoveRel { dx, dy }
            };
            events.push(TimedEvent { t, event });
        }
        let mut header = follow_core::recording::Header::new(homed);
        header.homed = homed;
        let r = Recording { header, events };
        add_press(&r, left(), t / 5, t / 2).unwrap()
    }

    fn wandering(absolute: bool, homed: bool) -> AmendView {
        wandering_for(300, absolute, homed)
    }

    fn wandering_for(len: i32, absolute: bool, homed: bool) -> AmendView {
        let mode = if absolute || homed {
            MouseMode::Absolute
        } else {
            MouseMode::Relative
        };
        let mut v = AmendView::new("p".into(), wander(len, absolute, homed), mode, true);
        v.bar.snap = false;
        v
    }

    impl Driven {
        fn bar(&mut self) -> bar::Geometry {
            self.frame(vec![]);
            self.v.bar_area.expect("the bar")
        }

        /// Where a time is in the range row, where the handles are.
        fn on_range(&self, g: &bar::Geometry, t: i64) -> Pos2 {
            Pos2::new(self.v.bar.x_at(g, t), g.rect.top() + 22.0)
        }

        fn trim(&mut self, side: Side, to: i64) {
            let g = self.bar();
            let from = match side {
                Side::Start => 0,
                Side::End => self.v.recording.duration_us() as i64,
            };
            let (from, to) = (self.on_range(&g, from), self.on_range(&g, to));
            self.drag(from, to, 9);
        }
    }

    /// What's drawn that isn't dimmed: each line's points, and each arrowhead.
    fn shown_parts(scene: &Scene) -> (Vec<Pos2>, Vec<Pos2>) {
        let (mut lines, mut heads) = (Vec::new(), Vec::new());
        for item in &scene.items {
            match item {
                Item::Line { points, colour, .. }
                    if *colour == STROKE_HELD || *colour == STROKE_IDLE =>
                {
                    lines.extend(points.iter().map(|p| Pos2::new(p[0], p[1])));
                }
                Item::Arrow { points, colour } if *colour != DIMMED => {
                    heads.push(Pos2::new(points[0][0], points[0][1]));
                }
                _ => {}
            }
        }
        (lines, heads)
    }

    #[test]
    fn trimming_is_one_undo_and_waits_for_save() {
        let mut d = Driven::new(wandering(false, false));
        let original = d.v.recording.clone();
        let duration = original.duration_us() as i64;
        d.trim(Side::End, duration / 2);
        assert!(d.v.recording.duration_us().abs_diff(duration as u64 / 2) < 10_000);
        assert!(d.v.is_dirty());
        assert_eq!(d.v.saved, original, "only Save writes");
        assert_eq!(d.v.undo.len(), 1);
        d.v.undo();
        assert_eq!(d.v.recording, original);
        assert!(!d.v.is_dirty());
    }

    #[test]
    fn dragging_a_trim_back_out_restores_exactly() {
        for side in [Side::Start, Side::End] {
            let mut d = Driven::new(wandering(false, false));
            let original = d.v.recording.clone();
            let duration = original.duration_us() as i64;
            let to = duration / 4;
            d.trim(
                side,
                if side == Side::Start {
                    to
                } else {
                    duration - to
                },
            );
            let cut = d.v.recording.duration_us() as i64;
            assert!(cut < duration, "{side:?}");
            d.trim(
                side,
                if side == Side::Start {
                    cut - duration
                } else {
                    duration
                },
            );
            assert_eq!(d.v.recording, original, "{side:?}");
            assert!(!d.v.is_dirty(), "{side:?}");
        }
    }

    #[test]
    fn letting_go_of_a_trim_moves_nothing_thats_kept() {
        // The last is long enough to be drawn sampled.
        for (len, absolute, homed) in [
            (300, false, false),
            (300, true, false),
            (300, false, true),
            (25_000, false, false),
        ] {
            for side in [Side::Start, Side::End] {
                let mut d = Driven::new(wandering_for(len, absolute, homed));
                if len > 300 {
                    // Where a fresh sampling would show.
                    d.v.zoom = 40.0;
                }
                d.frame(vec![]);
                d.frame(vec![]);
                let g = d.bar();
                let duration = d.v.recording.duration_us() as i64;
                let (from, to) = match side {
                    Side::Start => (0, duration * 3 / 10),
                    Side::End => (duration, duration * 7 / 10),
                };
                let (from, to) = (d.on_range(&g, from), d.on_range(&g, to));
                d.move_to(from);
                d.button(egui::PointerButton::Primary, true);
                for i in 1..=8 {
                    d.move_to(from + (to - from) * (i as f32 / 8.0));
                }
                let canvas = d.canvas();
                let view = d.v.make_view(canvas);
                let (_, heads_before) = shown_parts(&d.v.scene(&view));
                let (lines_before, _) = shown_parts(&d.v.scene(&view));
                let mid = d.v.recording.duration_us() / 2;
                let pressed_at = |v: &AmendView, t: u64| {
                    let g = v.bar_area.unwrap();
                    v.bar.x_at(&g, t as i64)
                };
                let bar_before = pressed_at(&d.v, mid);
                let kept_from = match &d.v.bar_drag {
                    Some(BarDrag::Trim { kept, .. }) => kept.start,
                    _ => panic!("not trimming"),
                };
                d.button(egui::PointerButton::Primary, false);
                d.frame(vec![]);
                assert_eq!(d.v.undo.len(), 1);
                let view = d.v.make_view(canvas);
                let (lines, heads) = shown_parts(&d.v.scene(&view));
                let case = format!("absolute {absolute}, homed {homed}, {side:?}");
                assert!(
                    len > 300 || !heads_before.is_empty(),
                    "{case}: nothing to compare"
                );
                assert!(!lines.is_empty(), "{case}: no line to compare");
                for head in &heads_before {
                    let off = heads
                        .iter()
                        .map(|h| (*h - *head).length())
                        .fold(f32::MAX, f32::min);
                    assert!(off < 0.5, "{case}: an arrowhead moved {off} px");
                }
                // Travel is new, and everything else was there before.
                let travels = homed && side == Side::Start;
                for p in lines.iter().filter(|_| !travels) {
                    let off = lines_before
                        .iter()
                        .map(|q| (*q - *p).length())
                        .fold(f32::MAX, f32::min);
                    assert!(off < 0.5, "{case}: the line moved {off} px");
                }
                let lead = d.v.trims.as_ref().unwrap().lead;
                let now = lead + mid - kept_from as u64;
                assert!(
                    (pressed_at(&d.v, now) - bar_before).abs() < 0.5,
                    "{case}: the bar moved"
                );
            }
        }
    }

    #[test]
    fn undoing_a_trim_puts_the_arrowheads_back() {
        let mut d = Driven::new(wandering(false, false));
        d.frame(vec![]);
        let before = d.v.canvas_arrows.borrow().anchors();
        let duration = d.v.recording.duration_us() as i64;
        d.trim(Side::Start, duration / 3);
        d.v.undo();
        assert_eq!(d.v.canvas_arrows.borrow().anchors(), before);
    }

    #[test]
    fn i_and_o_trim_to_the_playhead() {
        for (key, expected) in [(egui::Key::I, 700_000u64), (egui::Key::O, 500_000)] {
            let mut d = Driven::new(timed_press(true, 0));
            d.v.playhead = 500_000;
            d.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            assert_eq!(d.v.recording.duration_us(), expected, "{key:?}");
            assert_eq!(d.v.undo.len(), 1);
        }
    }

    #[test]
    fn steps_and_chains_have_a_bar_that_doesnt_edit() {
        let mut v = AmendView::new(
            "p".into(),
            wander(100, false, false),
            MouseMode::Relative,
            false,
        );
        v.bar.snap = false;
        let before = v.recording.clone();
        let mut d = Driven::new(v);
        d.trim(Side::End, 200_000);
        assert_eq!(d.v.recording, before);
        d.frame(vec![egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(d.v.playing, "Space previews them");
    }

    #[test]
    fn esc_puts_a_bar_drag_back() {
        let mut d = Driven::new(wandering(false, false));
        let original = d.v.recording.clone();
        let g = d.bar();
        let from = d.on_range(&g, 0);
        d.move_to(from);
        d.button(egui::PointerButton::Primary, true);
        d.move_to(from + Vec2::new(120.0, 0.0));
        d.frame(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        d.button(egui::PointerButton::Primary, false);
        assert_eq!(d.v.recording, original);
        assert!(d.v.undo.is_empty());
    }

    #[test]
    fn a_small_window_keeps_the_bar_and_two_rows_inside() {
        let mut r = wander(100, false, false);
        for key in KEYS.iter().take(14) {
            r = add_press(&r, Input::Key(Key(key.hid)), 100_000, 50_000).unwrap();
        }
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        v.selected = v.end_at(v.presses[0].down);
        let ctx = egui::Context::default();
        // What's left for the Editor at 760 by 480.
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(524.0, 372.0));
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    v.ui(ui, false, &mut OverlayMode::Off);
                });
            });
        }
        let g = v.bar_area.unwrap();
        assert!(
            g.rect.bottom() <= screen.bottom() && g.rect.right() <= screen.right(),
            "{g:?}"
        );
        assert!(
            g.rect.height() >= 2.0 * ROW_HEIGHT + 40.0,
            "two rows: {g:?}"
        );
    }

    #[test]
    fn the_bar_is_one_widget_however_many_presses() {
        let widgets = |presses: u64| {
            let events = (0..presses)
                .flat_map(|i| {
                    [(i * 2000, true), (i * 2000 + 1000, false)].map(|(t, down)| {
                        follow_core::event::TimedEvent {
                            t,
                            event: InputEvent::Button {
                                button: MouseButton::Left,
                                down,
                            },
                        }
                    })
                })
                .collect();
            let r = Recording {
                header: follow_core::recording::Header::new(false),
                events,
            };
            let mut d = Driven::new(AmendView::new("p".into(), r, MouseMode::Relative, true));
            d.frame(vec![]);
            d.ctx.viewport(|v| {
                v.prev_pass
                    .widgets
                    .layers()
                    .map(|(_, list)| list.len())
                    .sum::<usize>()
            })
        };
        assert_eq!(widgets(10), widgets(5000));
    }

    #[test]
    fn held_spans_join_overlapping_buttons() {
        let press = |down_t, up_t| Press {
            input: left(),
            down: 0,
            up: None,
            down_t,
            up_t,
        };
        let spans = held_spans(&[press(0, 5), press(2, 9), press(9, 12), press(20, 30)]);
        assert_eq!(spans, [(0, 12), (20, 30)]);
    }

    #[test]
    fn done_takes_the_overlay_away() {
        let mut v = view();
        let ctx = egui::Context::default();
        let mut mode = OverlayMode::Edit;
        let mut opacity = 0.5;
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(canvas_rect()),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    v.overlay_tools(ui, &mut mode, &mut opacity, "");
                });
            })
        };
        let done = frame(vec![])
            .shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text() == "Done" => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            })
            .expect("Done");
        let button = |pressed| egui::Event::PointerButton {
            pos: done,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(done)]);
        frame(vec![button(true)]);
        frame(vec![button(false)]);
        assert_eq!(mode, OverlayMode::Off);
    }

    #[test]
    fn panning_waits_while_the_left_button_edits() {
        let mut v = view();
        v.tool = Tool::Pen;
        let mut d = Driven::new(v);
        let from = d.canvas().center();
        d.move_to(from);
        d.button(egui::PointerButton::Primary, true);
        d.move_to(from + Vec2::new(30.0, 0.0));
        d.button(egui::PointerButton::Secondary, true);
        for i in 4..15 {
            d.move_to(from + Vec2::new(10.0 * i as f32, 0.0));
        }
        assert_eq!(d.v.pan, Vec2::ZERO);
    }

    #[test]
    fn a_click_with_no_position_shows_at_the_centre_of_the_screen() {
        let click = |down| follow_core::event::TimedEvent {
            t: if down { 1000 } else { 50_000 },
            event: InputEvent::Button {
                button: MouseButton::Left,
                down,
            },
        };
        let r = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![click(true), click(false)],
        };
        let mut v = AmendView::new("p".into(), r, MouseMode::Absolute, true);
        let view = v.overlay_view((0.0, 0.0), (0.0, 0.0, 1920.0, 1080.0), 1.0);
        let centre = Pos2::new(960.0, 540.0);
        assert!(v.marker_at(&view, centre, 4.0).is_some());
    }

    #[test]
    fn erasing_a_click_at_the_end_keeps_the_length() {
        let at = |t, event| follow_core::event::TimedEvent { t, event };
        let click = |down| InputEvent::Button {
            button: MouseButton::Left,
            down,
        };
        let r = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![
                at(10_000, InputEvent::MoveRel { dx: 100, dy: 0 }),
                at(20_000, click(true)),
                at(90_000, click(false)),
            ],
        };
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        v.tool = Tool::Eraser;
        click_on(&mut v, (100.0, 0.0));
        assert!(v.presses.is_empty());
        assert_eq!(v.recording.duration_us(), 90_000);
    }

    fn screens(areas: &[follow_core::screens::Area]) -> Screens {
        follow_core::screens::MonitorView::default().screens(areas, None)
    }

    fn full_hd() -> follow_core::screens::Area {
        follow_core::screens::Area::new(0, 0, 1920, 1080)
    }

    fn drag(v: &mut AmendView, surface: &View, from: Pos2, to: Pos2) {
        let mut t = PointerTracker::default();
        for pointer in [t.press(from), t.moved(to, false), t.release(to)] {
            v.pointer_input(&pointer, surface, Surface::Canvas);
        }
    }

    #[test]
    fn monitor_borders_agree_on_the_canvas_and_overlay() {
        let secondary = follow_core::screens::Area::new(-1920, 0, 1920, 1080);
        let desktop = (-1920.0, 0.0, 3840.0, 1080.0);
        for px_per_unit in [1.0, 1.5, 2.0] {
            for scale in [1.0f32, 2.0] {
                let mut v = view();
                v.set_screens(screens(&[full_hd(), secondary]));
                v.overlay_scale = scale;
                v.set_start((120.0, -40.0));
                let border = v.borders()[0];
                let canvas = v.make_view(canvas_rect());
                let overlay = v.overlay_view((-1919.0, 1.0), desktop, px_per_unit);
                let pixel = |x: f64, y: f64| {
                    let p = overlay.to_screen(x, y);
                    (
                        f64::from(p.x) * px_per_unit - 1919.0,
                        f64::from(p.y) * px_per_unit + 1.0,
                    )
                };
                let corner = pixel(border.min.0, border.min.1);
                assert!(corner.0.abs() < 0.5 && corner.1.abs() < 0.5, "{corner:?}");
                let centre = border.centre();
                let shown = pixel(centre.0, centre.1);
                assert!((shown.0 - 960.0).abs() < 0.5, "not the seam: {shown:?}");
                let apart = canvas.to_screen(centre.0, 0.0).x - canvas.to_screen(0.0, 0.0).x;
                let expected = -120.0 / f64::from(scale) * canvas.scale;
                assert!((f64::from(apart) - expected).abs() < 0.5);
            }
        }
    }

    #[test]
    fn dragging_the_cross_changes_the_start_and_nothing_else() {
        let mut v = view();
        v.set_screens(screens(&[full_hd()]));
        v.set_start((-300.0, 0.0));
        let surface = v.make_view(canvas_rect());
        let (x, y) = v.borders()[0].centre();
        let from = surface.to_screen(x, y);
        let before = v.recording.clone();
        drag(&mut v, &surface, from, from + Vec2::new(40.0, 0.0));
        let moved = 40.0 / surface.scale;
        assert!((v.start.0 - (-300.0 - moved)).abs() < 1.0, "{:?}", v.start);
        assert!(v.recording == before && v.undo.is_empty());
    }

    #[test]
    fn only_fit_moves_the_view_for_the_monitor() {
        let mut v = view();
        v.set_screens(screens(&[full_hd()]));
        let opened = v.make_view(canvas_rect());
        let all = v.borders()[0];
        for (x, y) in [all.min, all.max] {
            assert!(
                canvas_rect().contains(opened.to_screen(x, y)),
                "fit takes it in"
            );
        }
        v.show_monitor = false;
        assert_eq!(
            v.make_view(canvas_rect()).scale,
            opened.scale,
            "toggling doesn't"
        );
        v.set_screens(screens(&[follow_core::screens::Area::new(0, 0, 800, 600)]));
        assert_eq!(
            v.make_view(canvas_rect()).scale,
            opened.scale,
            "changing it doesn't"
        );
        v.fit_view(FitTo::Everything);
        assert!(v.make_view(canvas_rect()).scale > opened.scale, "Fit does");
    }

    #[test]
    fn a_blank_page_still_opens_at_true_size() {
        let blank = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![],
        };
        let mut v = AmendView::new("p".into(), blank, MouseMode::Relative, true);
        v.set_screens(screens(&[full_hd()]));
        assert_eq!(v.make_view(canvas_rect()).scale, 1.0);
    }

    #[test]
    fn a_first_line_stays_where_it_was_on_the_monitor() {
        let blank = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![],
        };
        let mut v = AmendView::new("p".into(), blank, MouseMode::Relative, true);
        v.set_screens(screens(&[full_hd()]));
        v.tool = Tool::Pen;
        let surface = v.make_view(canvas_rect());
        let from = canvas_rect().center() + Vec2::new(150.0, 20.0);
        drag(&mut v, &surface, from, from + Vec2::new(90.0, 0.0));
        assert_eq!(v.start, (150.0, 20.0));
    }

    #[test]
    fn right_and_middle_drags_pan() {
        for button in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
            let mut d = Driven::new(view());
            let from = d.canvas().center();
            d.drag_with(button, from, from + Vec2::new(65.0, 45.0), 10);
            assert!(
                (d.v.pan - Vec2::new(65.0, 45.0)).length() < 8.0,
                "{:?}",
                d.v.pan
            );
        }
    }

    #[test]
    fn undo_works_on_a_time_just_typed() {
        let mut d = Driven::new(timed_press(true, 0));
        let (bars, zero, _) = d.strip();
        d.click(Pos2::new(bars[0].right() - 1.0, zero.y));
        let text_at = |d: &mut Driven, want: &str| {
            let output = d.frame(vec![]);
            output
                .shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Text(t) if t.galley.text().ends_with(want) => {
                        Some(t.pos + t.galley.size() / 2.0)
                    }
                    _ => None,
                })
                .expect("that text")
        };
        let field = text_at(&mut d, " ms");
        d.click(field);
        d.frame(vec![]);
        d.frame(vec![egui::Event::Text("450".into())]);
        d.frame(vec![]);
        assert_eq!(left_press(&d.v).up_t, 450_000, "it's typed");
        let undo = text_at(&mut d, "Undo");
        d.click(undo);
        d.frame(vec![]);
        assert_eq!(left_press(&d.v).up_t, 600_000);
    }

    #[test]
    fn the_eraser_leaves_no_click_where_a_whole_line_was() {
        let blank = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![],
        };
        let mut v = AmendView::new("p".into(), blank, MouseMode::Relative, true);
        v.tool = Tool::Pen;
        drag_on(&mut v, (0.0, 0.0), (100.0, 0.0), false);
        assert_eq!(v.presses.len(), 1);
        v.tool = Tool::Eraser;
        v.eraser_size = 120.0;
        let middle = v.points[v.points.len() / 2];
        click_on(&mut v, (middle.x, middle.y));
        assert!(v.presses.is_empty(), "{:?}", v.presses);
    }

    #[test]
    fn rubbing_plain_travel_changes_nothing() {
        let r = compile(
            &[
                Step::Tap {
                    keys: vec![],
                    buttons: vec![MouseButton::Left],
                    hold: "10ms".into(),
                },
                Step::Line {
                    dx: 800.0,
                    dy: 0.0,
                    duration: "1600ms".into(),
                },
            ],
            None,
        )
        .unwrap();
        for x in [20.0, 40.0, 400.0] {
            let mut v = AmendView::new("p".into(), r.clone(), MouseMode::Relative, true);
            v.tool = Tool::Eraser;
            v.eraser_size = 24.0;
            click_on(&mut v, (x, 0.0));
            assert!(!v.is_dirty() && v.undo.is_empty(), "at {x}");
        }
    }

    #[test]
    fn rubbing_travel_that_follows_a_click_changes_nothing() {
        use follow_core::event::InputEvent as Ev;
        let event = |t, event| follow_core::event::TimedEvent { t, event };
        let button = |down| Ev::Button {
            button: MouseButton::Left,
            down,
        };
        let r = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![
                event(50_000, Ev::MoveRel { dx: 300, dy: 0 }),
                event(200_000, button(true)),
                event(300_000, button(false)),
                event(900_000, Ev::MoveRel { dx: 400, dy: 0 }),
            ],
        };
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        v.tool = Tool::Eraser;
        v.eraser_size = 30.0;
        click_on(&mut v, (500.0, 0.0));
        assert!(!v.is_dirty() && v.undo.is_empty());
    }

    #[test]
    fn a_slide_keeps_a_move_made_in_the_release_frame() {
        let mut r = compile(
            &[Step::Line {
                dx: 800.0,
                dy: 0.0,
                duration: "1600ms".into(),
            }],
            None,
        )
        .unwrap();
        r = add_press(&r, left(), 200_000, 1_300_000).unwrap();
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        let surface = v.make_view(canvas_rect());
        let at = |x: f64| surface.to_screen(x, 0.0);
        let from = exact_position_at(&v.points, left_press(&v).down_t).0;
        let mut t = PointerTracker::default();
        v.pointer_input(&t.press(at(from)), &surface, Surface::Canvas);
        v.pointer_input(&t.moved(at(296.0), true), &surface, Surface::Canvas);
        v.pointer_input(&t.release(at(700.0)), &surface, Surface::Canvas);
        let landed = exact_position_at(&v.points, left_press(&v).down_t).0;
        assert!((landed - 700.0).abs() <= 4.0, "{landed}");
    }

    #[test]
    fn the_editor_follows_what_will_play_through_undo() {
        let event = |t, event| follow_core::event::TimedEvent { t, event };
        use follow_core::event::InputEvent as Ev;
        let both = Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![
                event(0, Ev::MoveAbs { x: 900, y: 500 }),
                event(8000, Ev::MoveRel { dx: 5, dy: 5 }),
                event(16000, Ev::MoveRel { dx: 5, dy: 5 }),
            ],
        };
        let mut v = AmendView::new("p".into(), both.clone(), MouseMode::Relative, true);
        v.apply(drag_path(&both, false, 1, 9.0, 9.0, 1));
        v.set_mode(MouseMode::Absolute);
        v.undo();
        assert!(v.is_fixed(), "absolute positions will play");
    }

    #[test]
    fn a_key_only_absolute_script_draws_positions() {
        let r = add_press(
            &Recording {
                header: follow_core::recording::Header::new(false),
                events: vec![],
            },
            Input::Key(Key::from_name("KeyW").unwrap()),
            1_000,
            50_000,
        )
        .unwrap();
        let mut v = AmendView::new("p".into(), r, MouseMode::Absolute, true);
        v.places_positions = true;
        v.tool = Tool::Pen;
        drag_on(&mut v, (100.0, 100.0), (300.0, 100.0), false);
        let played = follow_core::player::resolve_mouse(&v.recording, MouseMode::Absolute, true);
        assert!(played.is_ok(), "it can't play what was drawn");
    }

    fn press_keys(v: &mut AmendView, keys: &[(egui::Key, egui::Modifiers)], overlay_on: bool) {
        let events = keys
            .iter()
            .map(|&(key, modifiers)| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            })
            .collect();
        let input = egui::RawInput {
            events,
            // As held while the keys went down.
            modifiers: keys.first().map_or(egui::Modifiers::NONE, |k| k.1),
            ..Default::default()
        };
        let _ = egui::Context::default().run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut action = None;
                v.shortcuts(ui, &mut action, overlay_on);
            });
        });
    }

    #[test]
    fn a_box_takes_both_ends_of_a_circle_and_erasing_it_is_one_undo() {
        let mut v = view();
        v.tool = Tool::Box;
        let original = v.recording.clone();
        // The circle starts and ends on its right-hand side, at the origin.
        drag_on(&mut v, (-60.0, -120.0), (20.0, 120.0), false);
        assert_eq!(v.recording, original, "a box changes nothing");
        assert_eq!(v.selection.passes(), 2);
        let d = original.duration_us();
        assert!(v.selection.contains(0, d) && v.selection.contains(d, d));
        assert!(!v.selection.contains(d / 2, d));

        press_keys(&mut v, &[(egui::Key::Delete, egui::Modifiers::NONE)], false);
        assert!(v.recording.duration_us() < d, "erased");
        assert!(v.selection.is_empty());
        v.undo();
        assert_eq!(v.recording, original);
        assert_eq!(v.selection.passes(), 2, "undo brings the selection back");
    }

    #[test]
    fn a_box_can_start_on_a_line() {
        let mut v = view();
        v.tool = Tool::Box;
        let original = v.recording.clone();
        drag_on(&mut v, (0.0, 0.0), (-80.0, 80.0), false);
        assert_eq!(v.recording, original, "nothing bent");
        assert!(!v.selection.is_empty());
    }

    #[test]
    fn shift_dragging_empty_space_with_select_boxes_instead_of_panning() {
        let mut v = view();
        let original = v.recording.clone();
        let pan = v.pan;
        drag_on(&mut v, (-250.0, -60.0), (-160.0, 60.0), true);
        assert_eq!(v.recording, original);
        assert_eq!(v.pan, pan);
        let d = original.duration_us();
        assert!(v.selection.contains(d / 2, d), "the far side of the circle");
        // Without Shift it still pans.
        v.selection = Selection::default();
        drag_on(&mut v, (-250.0, -60.0), (-160.0, 60.0), false);
        assert!(v.selection.is_empty());
        assert_ne!(v.pan, pan);
    }

    #[test]
    fn shift_adds_ctrl_takes_away_and_esc_clears() {
        let mut v = view();
        v.tool = Tool::Box;
        let d = v.recording.duration_us();
        drag_on(&mut v, (-250.0, -60.0), (-160.0, 60.0), false);
        let left = v.selection.clone();
        // Shift: add the right-hand side.
        let surface = v.make_view(canvas_rect());
        let (a, b) = (
            surface.to_screen(-60.0, -120.0),
            surface.to_screen(20.0, 120.0),
        );
        let feed = |v: &mut AmendView, p: Pointer| v.pointer_input(&p, &surface, Surface::Canvas);
        let mut t = PointerTracker::default();
        feed(&mut v, t.press(a));
        let mut p = t.moved(b, true);
        p.shift = true;
        feed(&mut v, p);
        feed(&mut v, t.release(b));
        assert_eq!(v.selection.passes(), 3);
        // Ctrl: take the right-hand side away again.
        let mut t = PointerTracker::default();
        feed(&mut v, t.press(a));
        let mut p = t.moved(b, false);
        p.ctrl = true;
        feed(&mut v, p);
        feed(&mut v, t.release(b));
        assert_eq!(v.selection, left);
        assert!(!v.selection.contains(0, d));

        press_keys(&mut v, &[(egui::Key::Escape, egui::Modifiers::NONE)], true);
        assert!(
            !v.selection.is_empty(),
            "on the overlay, Esc leaves that instead"
        );
        press_keys(&mut v, &[(egui::Key::Escape, egui::Modifiers::NONE)], false);
        assert!(v.selection.is_empty());
        press_keys(&mut v, &[(egui::Key::A, egui::Modifiers::COMMAND)], false);
        assert_eq!(v.selection.ranges(), &[0..d]);
    }

    #[test]
    fn clicking_a_stroke_takes_it_and_clicking_nothing_clears() {
        let mut v = wandering(false, false);
        v.tool = Tool::Box;
        let first = v.points[30];
        click_on(&mut v, (first.x, first.y));
        let picked = v.selection.clone();
        assert_eq!(picked.passes(), 1);
        let d = v.recording.duration_us();
        assert!(picked.contains(first.t, d));
        assert!(picked.ranges()[0] != (0..d), "only up to the press");
        click_on(&mut v, (-5000.0, -5000.0));
        assert!(v.selection.is_empty());
    }

    #[test]
    fn erasing_with_stays_put_keeps_the_rest_where_it_was() {
        for stays_put in [true, false] {
            let mut v = wandering(false, false);
            v.stays_put = stays_put;
            let end = *v.points.last().unwrap();
            let d = v.recording.duration_us();
            v.selection = Selection::new([d / 4..d / 3], d);
            v.erase_selection();
            assert!(v.error.is_none(), "{:?}", v.error);
            let now = *v.points.last().unwrap();
            if stays_put {
                assert_eq!((now.x, now.y), (end.x, end.y));
            } else {
                assert_ne!((now.x, now.y), (end.x, end.y));
            }
        }
    }

    #[test]
    fn undo_keeps_only_what_each_edit_changed() {
        let mut v = wandering_for(20_000, false, false);
        let original = v.recording.clone();
        for k in 0..100 {
            let mut next = v.recording.clone();
            let i = 10 + k * 150;
            if let InputEvent::MoveRel { dx, .. } = &mut next.events[i].event {
                *dx += 1;
            }
            v.apply(next);
        }
        let bytes: usize = v.undo.iter().map(Past::bytes).sum();
        assert!(bytes < 100 * 4096, "{bytes}");
        for _ in 0..100 {
            v.undo();
        }
        assert_eq!(v.recording, original);
    }

    #[test]
    fn a_bend_shown_mid_drag_is_exactly_what_it_makes() {
        for absolute in [false, true] {
            let mut v = wandering_for(3_000, absolute, false);
            let surface = v.make_view(canvas_rect());
            let p = v.points[1_500];
            let a = surface.to_screen(p.x, p.y);
            let mut t = PointerTracker::default();
            v.pointer_input(&t.press(a), &surface, Surface::Canvas);
            for i in 1..=12 {
                let step = t.moved(a + Vec2::new(i as f32 * 4.0, -(i as f32) * 3.0), false);
                v.pointer_input(&step, &surface, Surface::Canvas);
                assert_eq!(v.points, path(&v.recording, v.absolute), "step {i}");
            }
            v.pointer_input(
                &t.release(a + Vec2::new(48.0, -36.0)),
                &surface,
                Surface::Canvas,
            );
            assert_eq!(v.points, path(&v.recording, v.absolute));
            assert_eq!(v.undo.len(), 1);
        }
    }

    /// A height in the bar's motion lane: under the strip, above the rows.
    fn motion_lane_y(g: &bar::Geometry) -> f32 {
        let x = g.area.center().x;
        (g.rect.top() as i32..g.rect.bottom() as i32)
            .map(|y| y as f32 + 0.5)
            .find(|&y| {
                let p = Pos2::new(x, y);
                !g.on_ruler(p) && !g.on_strip(p) && !g.on_rows(p)
            })
            .unwrap()
    }

    #[test]
    fn dragging_under_the_ruler_chooses_time_and_the_ruler_still_scrubs() {
        let mut d = Driven::new(wandering(false, false));
        let g = d.v.bar_area.unwrap();
        let duration = d.v.recording.duration_us();
        let y = motion_lane_y(&g);
        let (a, b) = (
            d.v.bar.x_at(&g, (duration / 4) as i64),
            d.v.bar.x_at(&g, (duration / 2) as i64),
        );
        let before = d.v.recording.clone();
        d.drag(Pos2::new(a, y), Pos2::new(b, y), 5);
        let r = d.v.selection.ranges();
        assert_eq!(r.len(), 1);
        let slack = d.v.bar.us_per_px(&g) as u64 * 2;
        assert!(r[0].start.abs_diff(duration / 4) <= slack, "{r:?}");
        assert!(r[0].end.abs_diff(duration / 2) <= slack, "{r:?}");
        assert_eq!(d.v.recording, before);
        // The canvas shows it too.
        let view = d.v.make_view(canvas_rect());
        let picked =
            d.v.scene(&view)
                .items
                .iter()
                .any(|i| matches!(i, Item::Line { colour, .. } if *colour == PICKED));
        assert!(picked);

        let chosen = d.v.selection.clone();
        let ruler_y = g.rect.top() + 2.0;
        d.drag(Pos2::new(a, ruler_y), Pos2::new(b, ruler_y), 5);
        assert_eq!(d.v.selection, chosen, "the ruler scrubs");
        assert!(d.v.playhead.abs_diff(duration / 2) <= slack);
    }

    #[test]
    fn cutting_three_ranges_is_one_undo_and_the_playhead_goes_with_it() {
        let mut v = wandering(false, false);
        v.stays_put = false;
        let d = v.recording.duration_us();
        let before = v.recording.clone();
        let ranges = [d / 10..d / 5, d * 2 / 5..d / 2, d * 7 / 10..d * 4 / 5];
        v.selection = Selection::new(ranges.clone(), d);
        v.playhead = d * 9 / 20;
        let undos = v.undo.len();
        v.erase_selection();
        assert!(v.error.is_none(), "{:?}", v.error);
        assert_eq!(v.undo.len(), undos + 1);
        let removed_before = ranges[0].end - ranges[0].start;
        assert_eq!(v.playhead, ranges[1].start - removed_before, "to the join");
        assert!(v.recording.duration_us() < d);
        v.undo();
        assert_eq!(v.recording, before);
        assert_eq!(v.selection.passes(), 3);
    }

    #[test]
    fn without_close_up_a_cut_leaves_a_wait() {
        let mut v = wandering(false, false);
        v.stays_put = false;
        v.ripple = false;
        let d = v.recording.duration_us();
        v.selection = Selection::new(std::iter::once(d / 4..d / 2), d);
        v.erase_selection();
        assert!(v.error.is_none(), "{:?}", v.error);
        assert_eq!(v.recording.duration_us(), d);
        assert!(!v
            .recording
            .events
            .iter()
            .any(|e| (d / 4 + 1..d / 2).contains(&e.t)));
    }

    #[test]
    fn splits_change_nothing_and_a_click_between_them_takes_the_clip() {
        let mut d = Driven::new(wandering(false, false));
        let before = d.v.recording.clone();
        let duration = before.duration_us();
        for t in [duration / 3, duration * 2 / 3] {
            d.v.playhead = t;
            d.v.split_at_playhead();
        }
        assert_eq!(d.v.recording, before);
        assert!(!d.v.is_dirty());
        let g = d.v.bar_area.unwrap();
        let x = d.v.bar.x_at(&g, (duration / 2) as i64);
        let y = (g.rect.top() as i32..g.rect.bottom() as i32)
            .map(|y| y as f32 + 0.5)
            .find(|&y| g.on_strip(Pos2::new(x, y)))
            .unwrap();
        d.move_to(Pos2::new(x, y));
        d.button(egui::PointerButton::Primary, true);
        d.button(egui::PointerButton::Primary, false);
        d.frame(vec![]);
        assert_eq!(d.v.selection.ranges(), &[duration / 3..duration * 2 / 3]);
    }

    #[test]
    fn a_wait_goes_in_at_the_playhead_as_one_undo() {
        let mut v = wandering(false, false);
        let d = v.recording.duration_us();
        v.playhead = d / 2;
        v.wait_secs = 1.5;
        v.insert_wait();
        assert_eq!(v.recording.duration_us(), d + 1_500_000);
        assert_eq!(v.undo.len(), 1);
        assert!(!v
            .recording
            .events
            .iter()
            .any(|e| (d / 2..d / 2 + 1_500_000).contains(&e.t)));
    }

    /// Counts and clicks, as where each press happens and the net movement.
    fn clicks_and_net(v: &AmendView) -> (Vec<(f64, f64)>, (f64, f64)) {
        let clicks = v
            .presses
            .iter()
            .map(|p| position_at(&v.points, p.down_t))
            .collect();
        let last = v.points.last().map_or((0.0, 0.0), |p| (p.x, p.y));
        (clicks, last)
    }

    #[test]
    fn two_x_then_one_x_is_exactly_where_it_began() {
        let mut v = wandering(false, false);
        let original = v.recording.clone();
        let d = original.duration_us();
        v.selection = Selection::new(std::iter::once(d / 4..d / 2), d);
        v.set_speed(2.0);
        assert!(v.error.is_none(), "{:?}", v.error);
        assert_eq!(v.recording.duration_us(), d - (d / 2 - d / 4) / 2);
        assert_eq!(
            v.selection.ranges()[0].end - v.selection.ranges()[0].start,
            (d / 2 - d / 4) / 2
        );
        v.set_speed(1.0);
        assert_eq!(v.recording, original);
        assert_eq!(v.undo.len(), 2, "each is an undo");
        v.undo();
        v.undo();
        assert_eq!(v.recording, original);
    }

    #[test]
    fn slowing_with_fill_keeps_every_click_and_where_it_ends() {
        let mut v = wandering(false, false);
        let before = clicks_and_net(&v);
        let d = v.recording.duration_us();
        v.selection = Selection::all(d);
        v.set_speed(0.5);
        assert!(v.error.is_none(), "{:?}", v.error);
        assert_eq!(v.recording.duration_us(), d * 2);
        assert_eq!(clicks_and_net(&v), before);
    }

    #[test]
    fn without_close_up_what_follows_keeps_its_time() {
        let mut v = wandering(false, false);
        v.ripple = false;
        let d = v.recording.duration_us();
        let later: Vec<_> = v
            .recording
            .events
            .iter()
            .filter(|e| e.t >= d * 3 / 4)
            .copied()
            .collect();
        v.selection = Selection::new(std::iter::once(d / 4..d / 2), d);
        v.set_speed(2.0);
        assert!(v.error.is_none(), "{:?}", v.error);
        assert_eq!(v.recording.duration_us(), d);
        let now: Vec<_> = v
            .recording
            .events
            .iter()
            .filter(|e| e.t >= d * 3 / 4 && !e.event.is_end_marker())
            .copied()
            .collect();
        assert_eq!(now, later);
        // Slowing needs free time after it, and the wandering script has none.
        v.set_speed(0.5);
        assert!(
            v.error
                .as_deref()
                .is_some_and(|e| e.contains("free after it") || e.contains("nowhere")),
            "{:?}",
            v.error
        );
    }

    #[test]
    fn a_new_selection_starts_a_new_series() {
        let mut v = wandering(false, false);
        let d = v.recording.duration_us();
        v.selection = Selection::new(std::iter::once(0..d / 4), d);
        v.set_speed(2.0);
        let after_first = v.recording.clone();
        let d2 = v.recording.duration_us();
        v.selection = Selection::new(std::iter::once(d2 / 2..d2 * 3 / 4), d2);
        assert_eq!(v.current_speed(), 1.0);
        v.set_speed(2.0);
        assert_ne!(v.recording, after_first);
        assert!(
            v.recording.duration_us() < d2,
            "the second stretch sped up too"
        );
    }

    #[test]
    fn dragging_the_end_of_a_selection_changes_its_speed() {
        let mut d = Driven::new(wandering(false, false));
        let duration = d.v.recording.duration_us();
        d.v.selection = Selection::new(std::iter::once(duration / 4..duration / 2), duration);
        d.frame(vec![]);
        let g = d.v.bar_area.unwrap();
        let x = d.v.bar.x_at(&g, (duration / 2) as i64);
        let y = (g.rect.top() as i32..g.rect.bottom() as i32)
            .map(|y| y as f32 + 0.5)
            .find(|&y| g.on_strip(Pos2::new(x, y)))
            .unwrap();
        let half = d.v.bar.x_at(&g, (duration * 3 / 8) as i64);
        d.drag(Pos2::new(x, y), Pos2::new(half, y), 6);
        assert!(d.v.error.is_none(), "{:?}", d.v.error);
        let speed = d.v.current_speed();
        assert!((speed - 2.0).abs() < 0.05, "{speed}");
    }

    /// The part of the circle around the far left, selected with a box.
    fn with_left_side_selected() -> AmendView {
        let mut v = view();
        v.tool = Tool::Box;
        drag_on(&mut v, (-250.0, -60.0), (-160.0, 60.0), false);
        assert!(v.has_selection());
        v
    }

    fn drag_screen(v: &mut AmendView, from: Pos2, to: Pos2, shift: bool) {
        let surface = v.make_view(canvas_rect());
        let mut t = PointerTracker::default();
        v.pointer_input(&t.press(from), &surface, Surface::Canvas);
        for i in 1..=6 {
            let pos = from + (to - from) * (i as f32 / 6.0);
            v.pointer_input(&t.moved(pos, shift), &surface, Surface::Canvas);
        }
        v.pointer_input(&t.release(to), &surface, Surface::Canvas);
    }

    #[test]
    fn dragging_inside_the_frame_moves_the_selection_as_one_undo() {
        let mut v = with_left_side_selected();
        let original = v.recording.clone();
        let surface = v.make_view(canvas_rect());
        let frame = v.selection_frame(&surface).unwrap();
        let d = v.recording.duration_us();
        let picked = |v: &AmendView| -> Vec<(f64, f64)> {
            v.points
                .iter()
                .filter(|p| p.event.is_some() && v.selection.contains(p.t, d))
                .map(|p| (p.x, p.y))
                .collect()
        };
        let before = picked(&v);
        let by = Vec2::new(40.0, 0.0);
        drag_screen(&mut v, frame.center(), frame.center() + by, false);
        assert_eq!(v.undo.len(), 1);
        let dx = f64::from(by.x) / surface.scale;
        let after = picked(&v);
        assert_eq!(after.len(), before.len());
        let moved = after[0].0 - before[0].0;
        assert!((moved - dx).abs() <= 2.0, "{moved} {dx}");
        for (a, b) in before.iter().zip(&after) {
            assert_eq!((b.0 - a.0, b.1), (moved, a.1), "all of it, the same");
        }
        // The rest stays: the circle still ends where it began.
        let last = v.points.last().unwrap();
        assert_eq!((last.x, last.y), (0.0, 0.0));
        v.undo();
        assert_eq!(v.recording, original);
    }

    #[test]
    fn a_corner_keeps_proportions_and_a_side_stretches_one_way() {
        let mut v = with_left_side_selected();
        let surface = v.make_view(canvas_rect());
        let frame = v.selection_frame(&surface).unwrap();
        let d = v.recording.duration_us();
        let size = |v: &AmendView| {
            let (lo, hi) = transform::bounds(&v.points, &v.selection, d).unwrap();
            (hi.0 - lo.0, hi.1 - lo.1)
        };
        let (w, h) = size(&v);
        // The right-hand side, out by half as much again.
        let side = Pos2::new(frame.right(), frame.center().y);
        let grow = Vec2::new((frame.width() - 16.0) * 0.5, 0.0);
        drag_screen(&mut v, side, side + grow, false);
        let (w2, h2) = size(&v);
        assert!((w2 / w - 1.5).abs() < 0.1, "{w} {w2}");
        assert!((h2 - h).abs() <= 1.0);
        v.undo();
        let surface = v.make_view(canvas_rect());
        let frame = v.selection_frame(&surface).unwrap();
        let corner = frame.right_bottom();
        drag_screen(
            &mut v,
            corner,
            corner + Vec2::new(frame.width() - 16.0, 0.0),
            false,
        );
        let (w3, h3) = size(&v);
        // Both ways alike, and nearly twice: the grab is on the frame, outside the points.
        assert!((w3 / w - h3 / h).abs() < 0.1, "{w3} {h3}");
        assert!(w3 / w > 1.7, "{w3}");
    }

    #[test]
    fn flips_and_eighths_of_a_turn_come_back_exactly() {
        let mut v = with_left_side_selected();
        let original = v.recording.clone();
        let pivot = v.shape_pivot();
        v.shape_by(Affine::scale(-1.0, 1.0, pivot));
        assert_ne!(v.recording, original);
        v.shape_by(Affine::scale(-1.0, 1.0, pivot));
        assert_eq!(v.recording, original);
        for _ in 0..8 {
            v.shape_by(Affine::rotate(45.0, pivot));
        }
        assert_eq!(v.recording, original);
        assert_eq!(v.undo.len(), 10, "each is an undo");
    }

    #[test]
    fn arrows_nudge_and_a_whole_relative_script_only_moves_its_start() {
        let mut v = with_left_side_selected();
        let d = v.recording.duration_us();
        let first = |v: &AmendView| {
            v.points
                .iter()
                .find(|p| p.event.is_some() && v.selection.contains(p.t, d))
                .map(|p| (p.x, p.y))
                .unwrap()
        };
        let at = first(&v);
        press_keys(
            &mut v,
            &[(egui::Key::ArrowRight, egui::Modifiers::SHIFT)],
            false,
        );
        assert_eq!(first(&v), (at.0 + 10.0, at.1));
        press_keys(
            &mut v,
            &[(egui::Key::ArrowUp, egui::Modifiers::NONE)],
            false,
        );
        assert_eq!(first(&v), (at.0 + 10.0, at.1 - 1.0));

        let mut w = view();
        w.select_all();
        let (before, start) = (w.recording.clone(), w.start);
        press_keys(
            &mut w,
            &[(egui::Key::ArrowRight, egui::Modifiers::SHIFT)],
            false,
        );
        assert_eq!(w.recording, before);
        assert_ne!(w.start, start);
    }

    #[test]
    fn turning_all_of_a_script_that_starts_with_a_press_adds_no_join() {
        let mut r = circle();
        for e in &mut r.events {
            e.t += 8000;
        }
        let left = |down| InputEvent::Button {
            button: follow_core::event::MouseButton::Left,
            down,
        };
        r.events.insert(
            0,
            follow_core::event::TimedEvent {
                t: 8000,
                event: left(true),
            },
        );
        let end = r.duration_us();
        r.events.push(follow_core::event::TimedEvent {
            t: end,
            event: left(false),
        });
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        v.select_all();
        assert!(v.holds_start());
        let before = v.recording.events.len();
        for step in [
            Affine::rotate(20.0, v.shape_pivot()),
            Affine::scale(1.3, 1.3, v.shape_pivot()),
        ] {
            v.shape_by(step);
            assert!(v.error.is_none(), "{:?}", v.error);
            let times: Vec<u64> = v.recording.events.iter().map(|e| e.t).collect();
            assert!(times.windows(2).all(|w| w[0] <= w[1]), "out of order");
            assert_eq!(v.recording.events.len(), before, "a join was added");
        }
    }

    fn buttons_in(r: &Recording) -> usize {
        r.events
            .iter()
            .filter(|e| matches!(e.event, InputEvent::Button { .. }))
            .count()
    }

    #[test]
    fn erase_path_takes_a_whole_stroke_with_its_clicks_and_time() {
        for alt in [false, true] {
            let mut v = wandering(false, false);
            // Without the travel back that stays put adds.
            v.stays_put = false;
            let original = v.recording.clone();
            let d = original.duration_us();
            let held = v
                .presses
                .iter()
                .find(|p| matches!(p.input, Input::Button(_)))
                .copied()
                .unwrap();
            // A point half way through the press, on the stroke drawn with it.
            let mid = v.points[v
                .points
                .partition_point(|p| p.t < (held.down_t + held.up_t) / 2)];
            if alt {
                v.tool = Tool::Eraser;
                let surface = v.make_view(canvas_rect());
                let at = surface.to_screen(mid.x, mid.y);
                let mut t = PointerTracker::default();
                let mut press = t.press(at);
                press.alt = true;
                v.pointer_input(&press, &surface, Surface::Canvas);
                let mut up = t.release(at);
                up.alt = true;
                v.pointer_input(&up, &surface, Surface::Canvas);
            } else {
                v.tool = Tool::ErasePath;
                click_on(&mut v, (mid.x, mid.y));
            }
            assert!(v.error.is_none(), "{:?}", v.error);
            assert_eq!(
                buttons_in(&v.recording),
                0,
                "its press and release went too"
            );
            assert!(
                v.recording.duration_us() <= d - (held.up_t - held.down_t),
                "and its time"
            );
            assert_eq!(v.undo.len(), 1);
            v.undo();
            assert_eq!(v.recording, original);
        }
    }

    #[test]
    fn dragging_erase_path_takes_only_whats_brushed() {
        for stays_put in [true, false] {
            let mut v = view();
            v.tool = Tool::ErasePath;
            v.stays_put = stays_put;
            let (d, n) = (v.recording.duration_us(), v.points.len());
            // Across the far left of the circle.
            drag_on(&mut v, (-200.0, -40.0), (-200.0, 40.0), false);
            assert!(v.error.is_none(), "{:?}", v.error);
            assert_eq!(v.undo.len(), 1);
            let last = *v.points.last().unwrap();
            if stays_put {
                assert_eq!((last.x, last.y), (0.0, 0.0), "it still ends where it began");
            } else {
                let now = v.recording.duration_us();
                assert!(now < d && now > d / 2, "{now} of {d}");
                assert!(v.points.len() < n);
                assert_ne!(
                    (last.x, last.y),
                    (0.0, 0.0),
                    "what followed moved up to the gap"
                );
            }
        }
    }

    #[test]
    fn a_line_at_the_playhead_leaves_what_follows_in_place() {
        let mut v = view();
        let d = v.recording.duration_us();
        let end = *v.points.last().unwrap();
        v.tool = Tool::Pen;
        v.draw_at_playhead = true;
        v.playhead = d / 2;
        v.add_stroke(&[(300.0, 300.0), (340.0, 300.0)]);
        assert!(v.error.is_none(), "{:?}", v.error);
        assert!(v.recording.duration_us() > d);
        let last = v.points.last().unwrap();
        assert_eq!((last.x, last.y), (end.x, end.y));
        assert!(v.points.iter().any(|p| (p.x, p.y) == (340.0, 300.0)));
        assert_eq!(v.undo.len(), 1);
    }

    /// Where some text is drawn, in the frame just run.
    fn text_at(output: &egui::FullOutput, text: &str) -> Option<Pos2> {
        output.shapes.iter().find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text() == text => {
                Some(t.galley.rect.translate(t.pos.to_vec2()).center())
            }
            _ => None,
        })
    }

    #[test]
    fn typing_a_speed_and_pressing_enter_changes_it() {
        let mut v = wandering(false, false);
        let d = v.recording.duration_us();
        v.selection = Selection::new(std::iter::once(d / 4..d / 2), d);
        let mut d2 = Driven::new(v);
        let output = d2.frame(vec![]);
        let at = text_at(&output, "1.00x").expect("the speed field");
        d2.move_to(at);
        d2.button(egui::PointerButton::Primary, true);
        d2.button(egui::PointerButton::Primary, false);
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        d2.frame(vec![egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }]);
        d2.frame(vec![egui::Event::Text("2".into())]);
        d2.frame(vec![key(egui::Key::Enter)]);
        for _ in 0..3 {
            d2.frame(vec![]);
        }
        assert!(
            (d2.v.current_speed() - 2.0).abs() < 1e-9,
            "{}",
            d2.v.current_speed()
        );
        assert!(d2.v.recording.duration_us() < d);
    }

    #[test]
    fn undo_takes_away_the_note_about_what_it_undid() {
        let mut v = view();
        let d = v.recording.duration_us();
        v.selection = Selection::new(std::iter::once(d / 4..d / 2), d);
        v.erase_selection();
        assert!(v.note.is_some());
        v.undo();
        assert!(v.note.is_none());
    }

    #[test]
    fn esc_just_after_typing_only_leaves_the_field() {
        let mut v = view();
        v.select_all();
        v.was_typing = true;
        press_keys(&mut v, &[(egui::Key::Escape, egui::Modifiers::NONE)], false);
        assert!(v.has_selection());
        v.was_typing = false;
        press_keys(&mut v, &[(egui::Key::Escape, egui::Modifiers::NONE)], false);
        assert!(!v.has_selection());
    }

    #[test]
    fn keys_typed_with_the_enter_that_leaves_a_field_arent_shortcuts() {
        let mut v = view();
        v.set_tool(Tool::Line);
        v.was_typing = true;
        press_keys(&mut v, &[(egui::Key::B, egui::Modifiers::NONE)], false);
        assert_eq!(v.tool, Tool::Line);
        // The next frame begins with nothing typed in.
        v.was_typing = false;
        press_keys(&mut v, &[(egui::Key::B, egui::Modifiers::NONE)], false);
        assert_eq!(v.tool, Tool::Box);
    }

    #[test]
    fn undoing_an_edit_takes_away_splits_made_after_it() {
        let mut v = view();
        v.playhead = v.recording.duration_us() / 2;
        v.insert_wait();
        // At the wait's end, where inserting it left the playhead.
        v.split_at_playhead();
        assert_eq!(v.splits.len(), 1);
        v.undo();
        assert!(v.splits.is_empty(), "{:?}", v.splits);
        // Redo goes back to how it was, split and all.
        v.redo();
        assert_eq!(v.splits.len(), 1);
    }

    #[test]
    fn labels_never_cover_each_other() {
        let mut r = circle();
        // Presses close together, whose labels would pile up where they were put.
        for i in 0..5 {
            r = add_press(&r, left(), 100_000 + i * 30_000, 10_000).unwrap();
        }
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        let surface = v.make_view(canvas_rect());
        let placed = v.placed_labels(&surface);
        assert!(!placed.is_empty());
        for (i, a) in placed.iter().enumerate() {
            for b in &placed[i + 1..] {
                assert!(!a.rect.intersects(b.rect), "{} over {}", a.text, b.text);
            }
            assert!(!a.text.starts_with("Mouse"), "short names: {}", a.text);
        }
    }

    #[test]
    fn hovering_a_stroke_fades_the_rest() {
        let mut v = wandering(false, false);
        let surface = v.make_view(canvas_rect());
        let faded = |v: &AmendView| {
            v.scene(&surface)
                .items
                .iter()
                .filter(|i| matches!(i, Item::Line { colour, .. } if colour[3] == 70))
                .count()
        };
        assert_eq!(faded(&v), 0);
        let p = v.points[v.points.len() - 20];
        v.hover = Some(surface.to_screen(p.x, p.y));
        assert!(faded(&v) > 0);
        v.labels = Labels::None;
        let labels = v
            .scene(&surface)
            .items
            .iter()
            .filter(|i| matches!(i, Item::Label { .. }))
            .count();
        assert_eq!(labels, 0, "None shows only what's selected");
    }
}
