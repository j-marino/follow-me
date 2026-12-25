//! The visual editor: draws a script like pen on paper, plays it through without
//! sending any input, and edits it with tools like a photo editor's.

use crate::scene::{Item, Rgba, Scene};
use crate::theme::{self, paint_icon, Icon};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use follow_core::amend::{
    add_press, append_stroke, change_input, delete_event, drag_path, erase_range,
    exact_position_at, held_at, move_event, path, position_at, presses, remove_jitter,
    split_segment, uses_absolute, Input, PathPoint, Press, Smoothing,
};
use follow_core::event::MouseButton;
use follow_core::keys::{Key, KEYS};
use follow_core::mathify::Style;
use follow_core::preset::MouseMode;
use follow_core::recording::Recording;
use std::collections::BTreeMap;
use std::time::Instant;

const MAX_UNDO: usize = 100;
const MAX_DRAWN: usize = 6000;
const GRAB_PX: f32 = 9.0;
const ROW_HEIGHT: f32 = 20.0;
const LABEL_WIDTH: f32 = 110.0;
const DEFAULT_HOLD_US: u64 = 100_000;
/// How far the pointer must move before a press counts as a drag.
const DRAG_THRESHOLD: f32 = 4.0;
const MAX_LABELLED_PRESSES: usize = 6;
const LABEL_HOVER_PX: f32 = 60.0;

const STROKE_IDLE: Rgba = [120, 140, 170, 255];
const STROKE_HELD: Rgba = [232, 100, 60, 255];
const DRAFT: Rgba = [90, 150, 255, 255];
const MARKER: Rgba = [70, 130, 220, 255];
const SELECTED: Rgba = [235, 170, 40, 255];
const PLAYHEAD: Rgba = [60, 190, 110, 255];

fn colour32(c: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

/// The editing tools, as on a photo editor's tool rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Pen,
    Line,
    Eraser,
    Press,
}

const TOOLS: [(Tool, Icon, &str, egui::Key); 5] = [
    (
        Tool::Select,
        Icon::Select,
        "Select (V): drag lines and clicks. Hold Shift to slide a click along its line.",
        egui::Key::V,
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
        "Eraser (E): rub out lines and clicks",
        egui::Key::E,
    ),
    (
        Tool::Press,
        Icon::Press,
        "Add press (K): click a point on a line to add a key or button press",
        egui::Key::K,
    ),
];

/// What's being dragged.
enum Drag {
    Path {
        base: Recording,
        point: usize,
        grab: (f64, f64),
    },
    Event {
        index: usize,
    },
    Stroke {
        points: Vec<(f64, f64)>,
        straight: bool,
    },
    Erase,
    Pan,
}

pub enum Action {
    /// Save the changes.
    Save(Recording),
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
}

impl Pointer {
    pub fn from_response_for_overlay(r: &egui::Response) -> Pointer {
        Self::from_response(r)
    }

    fn from_response(r: &egui::Response) -> Pointer {
        let (origin, shift) = r
            .ctx
            .input(|i| (i.pointer.press_origin(), i.modifiers.shift));
        Pointer {
            pos: r.interact_pointer_pos().or(r.hover_pos()),
            press_origin: origin.or(r.interact_pointer_pos()),
            started: r.drag_started(),
            dragging: r.dragged(),
            stopped: r.drag_stopped(),
            clicked: r.clicked(),
            delta: r.drag_delta(),
            shift,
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
    undo: Vec<Recording>,
    redo: Vec<Recording>,
    points: Vec<PathPoint>,
    presses: Vec<Press>,
    selected: Option<usize>,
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
    eraser_size: f32,
    hover: Option<Pos2>,
    /// Stops edits while a run is using the screen.
    locked: bool,
    /// Screen pixel where a relative path's start appears on the overlay.
    overlay_origin: Option<(f64, f64)>,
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

/// Where a path's coordinates appear on a surface.
pub struct View {
    pub anchor: Pos2,
    pub centre: (f64, f64),
    pub scale: f64,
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
        let absolute = uses_absolute(&recording, mode) || (mode == MouseMode::Absolute && blank);
        let mut view = AmendView {
            preset,
            saved: recording.clone(),
            recording,
            editable,
            absolute,
            undo: Vec::new(),
            redo: Vec::new(),
            points: Vec::new(),
            presses: Vec::new(),
            selected: None,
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
            eraser_size: 24.0,
            hover: None,
            locked: false,
            overlay_origin: None,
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

    pub fn revert(&mut self) {
        self.apply(self.saved.clone());
    }

    fn analyse(&mut self) {
        self.points = path(&self.recording, self.absolute);
        self.presses = presses(&self.recording);
        if self
            .selected
            .is_some_and(|i| i >= self.recording.events.len())
        {
            self.selected = None;
        }
        self.playhead = self.playhead.min(self.recording.duration_us());
    }

    /// Replaces the recording, keeping the old one for undo.
    fn apply(&mut self, next: Recording) {
        if next == self.recording {
            return;
        }
        self.undo.push(std::mem::replace(&mut self.recording, next));
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.analyse();
    }

    /// Keeps the current state for undo before a drag starts changing it.
    fn snapshot(&mut self) {
        self.undo.push(self.recording.clone());
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo(&mut self) {
        if let Some(previous) = self.undo.pop() {
            self.redo
                .push(std::mem::replace(&mut self.recording, previous));
            self.analyse();
        }
    }

    pub fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.recording, next));
            self.analyse();
        }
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

    pub fn set_tool(&mut self, tool: Tool) {
        self.tool = tool;
    }

    pub fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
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
                self.tool = tool;
            }
        }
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
                ui.weak("New lines are added to the end of the script.");
            }
            Tool::Eraser => {
                ui.label("Size");
                ui.add(egui::Slider::new(&mut self.eraser_size, 6.0..=120.0).show_value(false));
                ui.weak(
                    "The mouse still crosses an erased gap, in a straight line with its button up.",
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

    fn shortcuts(&mut self, ui: &egui::Ui, action: &mut Option<Action>) {
        let ctx = ui.ctx();
        if ctx.wants_keyboard_input() || !self.can_edit() {
            return;
        }
        for (tool, _, _, key) in TOOLS {
            if ctx.input(|i| i.key_pressed(key) && i.modifiers.is_none()) {
                self.tool = tool;
            }
        }
        let (undo, redo, save, space) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&egui::KeyboardShortcut::new(
                    egui::Modifiers::COMMAND,
                    egui::Key::Z,
                )),
                i.consume_shortcut(&egui::KeyboardShortcut::new(
                    egui::Modifiers::COMMAND,
                    egui::Key::Y,
                )),
                i.consume_shortcut(&egui::KeyboardShortcut::new(
                    egui::Modifiers::COMMAND,
                    egui::Key::S,
                )),
                i.key_pressed(egui::Key::Space),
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
        if space {
            self.toggle_preview();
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
        let mut action = None;
        self.shortcuts(ui, &mut action);
        self.toolbar(ui, &mut action, is_chain, overlay);
        if let Some(error) = &self.error {
            ui.colored_label(theme::RED, error);
        } else if let Some(note) = &self.note {
            ui.colored_label(theme::GREEN, note);
        }
        ui.add_space(2.0);
        let rows = self.rows();
        let strip_height = ROW_HEIGHT * (rows.len().max(1) as f32) + 8.0;
        let inspector = if self.selected.is_some() && self.can_edit() {
            38.0
        } else {
            0.0
        };
        let options = if self.can_edit() { 36.0 } else { 0.0 };
        let canvas_height =
            (ui.available_height() - strip_height - inspector - options - 46.0).max(160.0);
        ui.horizontal_top(|ui| {
            if self.can_edit() {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.set_width(36.0);
                    self.tool_buttons(ui);
                });
            }
            ui.vertical(|ui| {
                if self.can_edit() {
                    ui.horizontal(|ui| self.tool_options(ui));
                }
                self.canvas(ui, canvas_height);
                self.transport(ui);
                self.strip(ui, &rows, strip_height);
                self.inspector(ui);
            });
        });
        action
    }

    fn toolbar(
        &mut self,
        ui: &mut egui::Ui,
        action: &mut Option<Action>,
        is_chain: bool,
        overlay: &mut OverlayMode,
    ) {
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
                if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("Undo")).on_hover_text("Ctrl+Z").clicked() {
                    self.undo();
                }
                if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Redo")).on_hover_text("Ctrl+Y").clicked() {
                    self.redo();
                }
                if ui.add_enabled(dirty, egui::Button::new("Discard")).clicked() {
                    self.revert();
                }
                ui.separator();
                ui.menu_button("Remove jitter", |ui| {
                    for (label, strength) in [
                        ("Light", Smoothing::Light),
                        ("Medium", Smoothing::Medium),
                        ("Strong", Smoothing::Strong),
                    ] {
                        if ui.button(label).clicked() {
                            self.remove_jitter(strength);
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
            ui.label("On screen:");
            ui.selectable_value(overlay, OverlayMode::Off, "Off");
            ui.selectable_value(overlay, OverlayMode::View, "View").on_hover_text(
                "Draws the script over your screen at true size. Clicks go through to whatever is underneath.",
            );
            if self.can_edit() {
                ui.selectable_value(overlay, OverlayMode::Edit, "Edit")
                    .on_hover_text("Edit the lines on your screen at true size");
            }
        });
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

    fn transport(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let label = if self.playing {
                "Pause preview"
            } else {
                "Preview"
            };
            if ui
                .button(label)
                .on_hover_text("Space. Shows the script running. No input is sent.")
                .clicked()
            {
                self.toggle_preview();
            }
            if ui.button("Restart").clicked() {
                self.playhead = 0;
                self.playing = false;
            }
            ui.add(
                egui::DragValue::new(&mut self.speed)
                    .speed(0.05)
                    .range(0.1..=10.0)
                    .suffix("x"),
            );
            if ui
                .button("Fit")
                .on_hover_text("Scroll to zoom; drag empty space to pan")
                .clicked()
            {
                self.zoom = 1.0;
                self.pan = Vec2::ZERO;
                self.fit = None;
            }
            ui.separator();
            ui.label(format!(
                "{:.2}s of {:.2}s",
                seconds(self.playhead),
                seconds(self.recording.duration_us())
            ));
            let held = held_at(&self.presses, self.playhead);
            if !held.is_empty() {
                let names: Vec<String> = held.iter().map(|i| i.to_string()).collect();
                ui.label(
                    RichText::new(format!("Held: {}", names.join(", ")))
                        .color(colour32(STROKE_HELD))
                        .strong(),
                );
            }
        });
    }

    fn rows(&self) -> Vec<(Input, Vec<Press>)> {
        let mut rows: BTreeMap<String, (Input, Vec<Press>)> = BTreeMap::new();
        for p in &self.presses {
            rows.entry(p.input.to_string())
                .or_insert((p.input, Vec::new()))
                .1
                .push(*p);
        }
        rows.into_values().collect()
    }

    fn compute_fit(&self, rect: Rect) -> ((f64, f64), f64) {
        let (mut min_x, mut max_x, mut min_y, mut max_y) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for p in &self.points {
            min_x = min_x.min(p.x);
            max_x = max_x.max(p.x);
            min_y = min_y.min(p.y);
            max_y = max_y.max(p.y);
        }
        // A blank page is true size, so what's drawn on it is what plays.
        if self.points.len() < 2 {
            let start = self.points.first().map_or((0.0, 0.0), |p| (p.x, p.y));
            return (start, 1.0);
        }
        let span_x = (max_x - min_x).max(1.0);
        let span_y = (max_y - min_y).max(1.0);
        let scale = (f64::from(rect.width() - 80.0) / span_x)
            .min(f64::from(rect.height() - 80.0) / span_y)
            .clamp(0.01, 4.0);
        (((min_x + max_x) / 2.0, (min_y + max_y) / 2.0), scale)
    }

    fn make_view(&mut self, rect: Rect) -> View {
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
        let fixed = self.absolute || self.recording.header.homed;
        let (origin, scale) = if fixed {
            let origin = if self.absolute {
                (0.0, 0.0)
            } else {
                (screen.0, screen.1)
            };
            (origin, 1.0)
        } else {
            let origin = *self
                .overlay_origin
                .get_or_insert((screen.0 + screen.2 / 2.0, screen.1 + screen.3 / 2.0));
            (origin, f64::from(self.overlay_scale))
        };
        View {
            anchor: Pos2::new(
                ((origin.0 - window.0) / px_per_unit) as f32,
                ((origin.1 - window.1) / px_per_unit) as f32,
            ),
            centre: (0.0, 0.0),
            scale: scale / px_per_unit,
        }
    }

    /// The press marker at a screen position, if any: the event's index.
    fn marker_at(&self, view: &View, pos: Pos2, radius: f32) -> Option<usize> {
        let mut best = None;
        let mut best_d = radius * radius;
        for p in &self.presses {
            for (index, t) in [(Some(p.down), p.down_t), (p.up, p.up_t)] {
                let Some(index) = index else { continue };
                let (x, y) = exact_position_at(&self.points, t);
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
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 6.0, ui.visuals().extreme_bg_color);
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.zoom = (self.zoom * (1.0 + scroll * 0.002)).clamp(0.1, 40.0);
            }
        }
        let view = self.make_view(rect);
        self.pointer_input(&Pointer::from_response(&response), &view, Surface::Canvas);
        let view = self.make_view(rect);
        self.paint_grid(&painter, rect, &view, ui.visuals().faint_bg_color);
        self.scene(&view).paint(&painter, 1.0);
        self.hover_cursor(ui);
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
            Tool::Pen | Tool::Line | Tool::Press | Tool::Eraser => egui::CursorIcon::Crosshair,
        };
        ui.ctx().set_cursor_icon(icon);
    }

    /// Handles a pointer update on any surface.
    pub fn pointer_input(&mut self, p: &Pointer, view: &View, surface: Surface) {
        self.hover = p.pos;
        if p.started {
            self.begin_drag(p, view);
            self.playing = false;
        }
        if p.dragging {
            if let Some(pos) = p.pos {
                self.continue_drag(pos, p.delta, view, surface);
            }
        }
        if p.stopped {
            self.finish_drag();
        }
        if p.clicked {
            if let Some(pos) = p.pos {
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
        if !self.can_edit() {
            self.drag = Some(Drag::Pan);
            return;
        }
        self.error = None;
        self.note = None;
        self.drag = Some(match self.tool {
            Tool::Select | Tool::Press => {
                if let Some(index) = self.marker_at(view, pos, GRAB_PX) {
                    self.selected = Some(index);
                    self.begin_marker_drag(index, p.shift, view, pos)
                } else if let Some((point, split)) = self.path_hit(view, pos) {
                    self.begin_path_drag(point, split, view, pos)
                } else {
                    Drag::Pan
                }
            }
            Tool::Pen => Drag::Stroke {
                points: vec![view.to_world(pos)],
                straight: false,
            },
            Tool::Line => Drag::Stroke {
                points: vec![view.to_world(pos)],
                straight: true,
            },
            Tool::Eraser => {
                self.snapshot();
                self.erase_at(pos, view);
                Drag::Erase
            }
        });
    }

    /// Dragging a click moves where it happens on screen, bending the line to
    /// reach it. With Shift, it instead slides along the line to a new moment.
    fn begin_marker_drag(&mut self, index: usize, shift: bool, view: &View, pos: Pos2) -> Drag {
        let t = self.recording.events[index].t;
        let after = self.points.partition_point(|q| q.t <= t);
        let point = after.saturating_sub(1);
        let movable = self.points.get(point).is_some_and(|q| q.event.is_some());
        if shift || !movable {
            self.snapshot();
            return Drag::Event { index };
        }
        self.snapshot();
        Drag::Path {
            base: self.recording.clone(),
            point,
            grab: view.to_world(pos),
        }
    }

    fn continue_drag(&mut self, pos: Pos2, delta: Vec2, view: &View, surface: Surface) {
        match self.drag.take() {
            Some(Drag::Path { base, point, grab }) => {
                let (wx, wy) = view.to_world(pos);
                self.recording = drag_path(
                    &base,
                    self.absolute,
                    point,
                    wx - grab.0,
                    wy - grab.1,
                    self.reach,
                );
                self.analyse();
                self.playhead = self.points.get(point).map_or(self.playhead, |p| p.t);
                self.drag = Some(Drag::Path { base, point, grab });
            }
            Some(Drag::Event { index }) => {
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
                let (next, index) = move_event(&self.recording, index, t);
                self.recording = next;
                self.selected = Some(index);
                self.analyse();
                self.playhead = t;
                self.drag = Some(Drag::Event { index });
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
            Some(Drag::Erase) => {
                self.erase_at(pos, view);
                self.drag = Some(Drag::Erase);
            }
            Some(Drag::Pan) => {
                match surface {
                    Surface::Canvas => self.pan += delta,
                    // On screen, this slides the drawing to where the script
                    // will start. Screen positions are fixed.
                    Surface::Overlay { px_per_unit } => {
                        if let Some(origin) = &mut self.overlay_origin {
                            origin.0 += f64::from(delta.x * px_per_unit);
                            origin.1 += f64::from(delta.y * px_per_unit);
                        }
                    }
                }
                self.drag = Some(Drag::Pan);
            }
            None => {}
        }
    }

    fn finish_drag(&mut self) {
        if let Some(Drag::Stroke { points, .. }) = self.drag.take() {
            self.add_stroke(&points);
        }
    }

    fn add_stroke(&mut self, points: &[(f64, f64)]) {
        // On a blank page, the script starts where the first line does, rather
        // than travelling there from an arbitrary point. The view shifts to match,
        // so the line stays where it was drawn.
        let shifted: Vec<(f64, f64)>;
        let mut points = points;
        if !self.absolute && self.recording.events.is_empty() {
            if let Some(&(fx, fy)) = points.first() {
                shifted = points.iter().map(|p| (p.0 - fx, p.1 - fy)).collect();
                points = &shifted;
                if let Some((centre, _)) = &mut self.fit {
                    centre.0 -= fx;
                    centre.1 -= fy;
                }
            }
        }
        let next = append_stroke(
            &self.recording,
            self.absolute,
            points,
            self.pen_speed,
            self.pen_button,
        );
        self.apply(next);
        self.playhead = self.recording.duration_us();
    }

    /// Rubs out whatever is under the brush.
    fn erase_at(&mut self, pos: Pos2, view: &View) {
        let radius = self.eraser_size / 2.0;
        while let Some(index) = self.marker_at(view, pos, radius) {
            let next = delete_event(&self.recording, index);
            self.recording = next;
            self.analyse();
        }
        // Each run of points under the brush. Indexes change as runs are erased,
        // so this goes from the end.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for (i, p) in self.points.iter().enumerate() {
            if (view.to_screen(p.x, p.y) - pos).length() <= radius {
                match runs.last_mut() {
                    Some(run) if run.1 + 1 == i => run.1 = i,
                    _ => runs.push((i, i)),
                }
            }
        }
        for (a, b) in runs.into_iter().rev() {
            let from = a.saturating_sub(1);
            let to = (b + 1).min(self.points.len().saturating_sub(1));
            if to > from {
                self.recording = erase_range(&self.recording, self.absolute, from, to);
            }
        }
        self.analyse();
    }

    fn click(&mut self, pos: Pos2, view: &View) {
        match self.tool {
            Tool::Pen if self.can_edit() => {
                // A dot: with a button chosen, that's a click at this spot.
                self.add_stroke(&[view.to_world(pos)]);
                return;
            }
            Tool::Line if self.can_edit() => return,
            Tool::Eraser if self.can_edit() => {
                self.snapshot();
                self.erase_at(pos, view);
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
            (marker, _) => self.selected = marker,
        }
    }

    fn begin_path_drag(
        &mut self,
        point: usize,
        split: Option<f64>,
        view: &View,
        pos: Pos2,
    ) -> Drag {
        self.snapshot();
        let (base, point) = match split {
            Some(f) => match split_segment(&self.recording, self.absolute, point, f) {
                Some((next, new_point)) => (next, new_point),
                None => (self.recording.clone(), point),
            },
            None => (self.recording.clone(), point),
        };
        Drag::Path {
            base,
            point,
            grab: view.to_world(pos),
        }
    }

    /// Draws the script: thick and orange where a mouse button is held, as that's
    /// the part that draws or mines, and thin where the mouse only travels.
    pub fn scene(&self, view: &View) -> Scene {
        let mut items = Vec::new();
        let at = |x: f64, y: f64| {
            let p = view.to_screen(x, y);
            [p.x, p.y]
        };
        if self.points.len() >= 2 {
            let buttons: Vec<(u64, u64)> = self
                .presses
                .iter()
                .filter(|p| matches!(p.input, Input::Button(_)))
                .map(|p| (p.down_t, p.up_t))
                .collect();
            let is_held = |t: u64| buttons.iter().any(|(a, b)| *a < t && t <= *b);
            let stride = (self.points.len() / MAX_DRAWN).max(1);
            let last = self.points.len() - 1;
            let mut run: Vec<[f32; 2]> = Vec::new();
            let mut run_held = false;
            let mut flush = |run: &mut Vec<[f32; 2]>, held: bool| {
                if run.len() >= 2 {
                    items.push(Item::Line {
                        points: std::mem::take(run),
                        width: if held { 3.5 } else { 1.5 },
                        colour: if held { STROKE_HELD } else { STROKE_IDLE },
                    });
                }
                run.clear();
            };
            for (i, p) in self.points.iter().enumerate() {
                if i % stride != 0 && i != last {
                    continue;
                }
                let held = is_held(p.t);
                let here = at(p.x, p.y);
                if !run.is_empty() && held != run_held {
                    let end = *run.last().unwrap_or(&here);
                    flush(&mut run, run_held);
                    run.push(end);
                }
                run.push(here);
                run_held = held;
            }
            flush(&mut run, run_held);

            // The part already played in the preview.
            let played: Vec<[f32; 2]> = self
                .points
                .iter()
                .step_by(stride)
                .take_while(|p| p.t <= self.playhead)
                .map(|p| at(p.x, p.y))
                .collect();
            // Not at the very end, where it would cover the whole drawing.
            if played.len() >= 2 && self.playhead < self.recording.duration_us() {
                items.push(Item::Line {
                    points: played,
                    width: 1.5,
                    colour: PLAYHEAD,
                });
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

        // Many labels would hide the drawing, so then only nearby ones show.
        let all_labels = self.presses.len() <= MAX_LABELLED_PRESSES;
        for p in &self.presses {
            for (index, t, down) in [(Some(p.down), p.down_t, true), (p.up, p.up_t, false)] {
                let Some(index) = index else { continue };
                let (x, y) = exact_position_at(&self.points, t);
                let here = at(x, y);
                let colour = if self.selected == Some(index) {
                    SELECTED
                } else if t <= self.playhead && self.playhead < t + 150_000 {
                    PLAYHEAD
                } else {
                    MARKER
                };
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
                // Either side of the point, so a quick press's labels don't overlap.
                let offset = if down { [9.0, -16.0] } else { [9.0, 3.0] };
                let state = if down { "down" } else { "up" };
                let near = self
                    .hover
                    .is_some_and(|h| (h - Pos2::new(here[0], here[1])).length() < LABEL_HOVER_PX);
                if all_labels || near || self.selected == Some(index) {
                    items.push(Item::Label {
                        at: [here[0] + offset[0], here[1] + offset[1]],
                        text: format!("{} {state}", p.input),
                        colour,
                    });
                }
            }
        }

        if let Some(Drag::Stroke { points, .. }) = &self.drag {
            items.push(Item::Line {
                points: points.iter().map(|p| at(p.0, p.1)).collect(),
                width: 3.0,
                colour: DRAFT,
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
                if self.tool == Tool::Eraser {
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
        self.shortcuts(ui, &mut action);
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
                .add_enabled(!self.undo.is_empty(), egui::Button::new("Undo"))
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
            if ui.button("Done").on_hover_text("Esc").clicked() {
                *mode = OverlayMode::View;
            }
        });
        ui.horizontal(|ui| self.tool_buttons(ui));
        ui.horizontal_wrapped(|ui| self.tool_options(ui));
        ui.horizontal_wrapped(|ui| {
            ui.label("Opacity");
            ui.add(egui::Slider::new(opacity, 0.1..=1.0).show_value(false));
            if !self.absolute && !self.recording.header.homed {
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
        self.absolute || self.recording.header.homed
    }

    /// The key and button rows under the canvas. Bars' ends drag; clicking moves
    /// the playhead.
    fn strip(&mut self, ui: &mut egui::Ui, rows: &[(Input, Vec<Press>)], height: f32) {
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
        let painter = ui.painter_at(rect);
        let area = Rect::from_min_max(Pos2::new(rect.left() + LABEL_WIDTH, rect.top()), rect.max);
        let duration = self.recording.duration_us().max(1) as f32;
        let x_at = |t: u64| area.left() + area.width() * (t as f32 / duration);
        let text_colour = ui.visuals().text_color();

        if rows.is_empty() {
            painter.text(
                rect.left_center(),
                Align2::LEFT_CENTER,
                "No key or button presses",
                FontId::proportional(12.0),
                ui.visuals().weak_text_color(),
            );
        }
        let mut moved = None;
        for (row, (input, list)) in rows.iter().enumerate() {
            let top = rect.top() + ROW_HEIGHT * row as f32 + 2.0;
            let bottom = top + ROW_HEIGHT - 4.0;
            painter.text(
                Pos2::new(rect.left(), top),
                Align2::LEFT_TOP,
                input.to_string(),
                FontId::proportional(12.0),
                text_colour,
            );
            for p in list {
                let bar = Rect::from_min_max(
                    Pos2::new(x_at(p.down_t), top),
                    Pos2::new(x_at(p.up_t).max(x_at(p.down_t) + 3.0), bottom),
                );
                let selected = self.selected == Some(p.down)
                    || self.selected.is_some() && self.selected == p.up;
                painter.rect_filled(
                    bar,
                    2.0,
                    if selected {
                        colour32(SELECTED)
                    } else {
                        colour32(MARKER)
                    },
                );
                if !self.can_edit() {
                    continue;
                }
                for (index, x, is_down) in
                    [(Some(p.down), bar.left(), true), (p.up, bar.right(), false)]
                {
                    let Some(index) = index else { continue };
                    let hit = Rect::from_center_size(
                        Pos2::new(x, bar.center().y),
                        Vec2::new(10.0, ROW_HEIGHT),
                    );
                    let edge = ui
                        .interact(
                            hit,
                            ui.id().with(("edge", index, is_down)),
                            Sense::click_and_drag(),
                        )
                        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                    if edge.clicked() || edge.drag_started() {
                        self.selected = Some(index);
                        self.playing = false;
                    }
                    if edge.drag_started() {
                        self.undo.push(self.recording.clone());
                        self.redo.clear();
                    }
                    if edge.dragged() {
                        if let Some(pos) = edge.interact_pointer_pos() {
                            let f = ((pos.x - area.left()) / area.width()).clamp(0.0, 1.0);
                            moved = Some((index, (f64::from(f) * f64::from(duration)) as u64));
                        }
                    }
                }
            }
        }
        if let Some((index, t)) = moved {
            let (next, at) = move_event(&self.recording, index, t);
            self.recording = next;
            self.selected = Some(at);
            self.analyse();
            self.playhead = self.recording.events[at].t;
        }
        if response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let f = ((pos.x - area.left()) / area.width()).clamp(0.0, 1.0);
                self.playhead = (f64::from(f) * f64::from(duration)) as u64;
            }
        }
        let x = x_at(self.playhead);
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(2.0_f32, colour32(PLAYHEAD)),
        );
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        if !self.can_edit() {
            return;
        }
        let Some(index) = self.selected else {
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
        ui.horizontal(|ui| {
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
            if response.changed() {
                let (next, at) = move_event(&self.recording, index, (ms * 1000.0) as u64);
                self.apply(next);
                self.selected = Some(at);
            }
            if ui.button("Delete press").clicked() {
                let next = delete_event(&self.recording, index);
                self.selected = None;
                self.apply(next);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
