//! The main window.

use crate::amend_view::{Action, AmendView, OverlayMode, Pointer, PointerTracker, Surface, Tool};
use crate::monitor;
use crate::pacing::{self, Pacer};
use crate::preview::{analyse, describe_net, path_ui, Analysis};
use crate::scene::Scene;
use crate::steps::steps_ui;
use crate::templates_view::{
    self, preview_window, save_window, template_menu, Pick, Preview, PreviewAnswer, SaveAnswer,
    SaveForm,
};
use crate::theme::{self, AMBER, GREEN, RED};
use crate::worker::{Command, Shared, Worker};
use anyhow::Context as _;
use eframe::egui::{self, Color32, Pos2, RichText, Sense, Vec2};
use follow_app::controller::{Activity, HubState};
use follow_backend::{NativeOverlay, OverlayEvent};
use follow_core::amend::Smoothing;
use follow_core::event::MouseButton;
use follow_core::hotkey::Hotkeys;
use follow_core::keys::Key;
use follow_core::math::MouseCorrection;
use follow_core::mathify::Style;
use follow_core::preset::{
    ChainItem, Config, MouseMode, OnLocked, OnMissed, OnUserInput, Preset, PresetStore, RepeatMode,
    Resume, ScheduleConfig, Theme,
};
use follow_core::recording::{Header, Recording};
use follow_core::screens::{Area, MonitorView, Screens, ViewSettings};
use follow_core::trace::{Placement, TraceOptions};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How often it's checked whether monitors have been plugged in or changed.
const MONITORS_EVERY: Duration = Duration::from_secs(2);

/// Redraws of the on-screen overlay per second, at most, while it's changing.
const OVERLAY_FPS: u64 = 30;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Editor,
    Playback,
    Steps,
    Chain,
}

/// The selected preset, being edited. Valid changes save themselves.
struct Editing {
    name: String,
    draft: Preset,
    saved: Preset,
    error: Option<String>,
    analysis: Option<Analysis>,
    preview_error: Option<String>,
    history: MathHistory,
}

/// What Undo in Math steps puts back: the steps, mode and calibration.
type MathState = (Vec<follow_core::math::Step>, MouseMode, Option<f64>);

fn math_state(p: &Preset) -> MathState {
    (p.steps.clone(), p.mouse_mode, p.units_per_degree)
}

/// Undo for Math steps: one entry per gesture, taken once nothing's held or
/// being typed into.
#[derive(Default)]
struct MathHistory {
    undo: Vec<MathState>,
    redo: Vec<MathState>,
    settled: Option<MathState>,
}

impl MathHistory {
    /// Makes whatever changed since the last gesture an undo of its own.
    fn settle(&mut self, draft: &Preset) {
        let now = math_state(draft);
        match self.settled.replace(now.clone()) {
            Some(before) if before != now => {
                self.undo.push(before);
                self.redo.clear();
                if self.undo.len() > 100 {
                    self.undo.remove(0);
                }
            }
            _ => {}
        }
    }

    fn step(&mut self, draft: &mut Preset, back: bool) {
        self.settle(draft);
        let (from, to) = if back {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        if let Some(state) = from.pop() {
            to.push(math_state(draft));
            (draft.steps, draft.mouse_mode, draft.units_per_degree) = state.clone();
            self.settled = Some(state);
        }
    }
}

/// What a preset plays, for the badge beside its name.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Empty,
    Recording,
    Math,
    Chain,
    Broken,
}

impl Kind {
    fn badge(self) -> &'static str {
        match self {
            Kind::Empty => "NEW",
            Kind::Recording => "REC",
            Kind::Math => "MATH",
            Kind::Chain => "CHAIN",
            Kind::Broken => "ERROR",
        }
    }

    fn tip(self) -> &'static str {
        match self {
            Kind::Empty => "Nothing recorded yet",
            Kind::Recording => "Plays a recording",
            Kind::Math => "Plays math steps",
            Kind::Chain => "Plays other presets in order",
            Kind::Broken => "This preset's file has a problem",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HotkeySlot {
    Record,
    PlayPause,
    Overlay,
    Panic,
}

/// Something that would lose or overwrite unsaved edits, so waits until they've
/// been dealt with. Anything new that switches preset, or replaces its script,
/// belongs here and starts with [`App::ask_first`].
#[derive(Clone, Debug)]
enum Next {
    Open(String),
    /// Opens a preset in the Editor.
    Edit(String),
    New,
    Duplicate(String),
    Merge(Vec<String>),
    Chain(Vec<String>),
    Import,
    FromImage,
    RemoveJitter(String, Smoothing),
    ToMath(String, Style),
    Record(String),
    /// Adds a template's steps to the open preset, with a calibration for turns.
    AddTemplate(Box<follow_core::templates::Template>, Option<f64>),
    Close,
}

/// An answer to "Unsaved changes".
#[derive(Clone, Copy, Debug)]
enum Answer {
    Save,
    DontSave,
    Cancel,
}

pub struct App {
    store: PresetStore,
    config: Config,
    hotkeys: Hotkeys,
    worker: Worker,
    names: Vec<(String, Kind)>,
    /// Selected rows, for acting on several at once. `editing` is the main one.
    selection: Vec<String>,
    editing: Option<Editing>,
    tab: Tab,
    search: String,
    /// A preset whose name is being typed: its current name, and the text.
    renaming: Option<(String, String)>,
    focus_rename: bool,
    confirm_delete: Option<Vec<String>>,
    /// Chains that use what's being deleted, for the group they were found for.
    delete_users: Option<(Vec<String>, Vec<String>)>,
    settings_open: bool,
    listening: Option<HotkeySlot>,
    settings_error: Option<String>,
    log_open: bool,
    run_schedules: bool,
    message: Option<String>,
    doctor: Option<Vec<follow_backend::Check>>,
    last_activity: Activity,
    amend: Option<AmendView>,
    /// What the amend view was last loaded from.
    amend_source: Option<(String, Preset, Option<std::time::SystemTime>)>,
    /// What's waiting on the answer to "Unsaved changes".
    pending: Option<Next>,
    /// Why the last Save from that question failed.
    unsaved_error: Option<String>,
    overlay: OverlayMode,
    overlay_presses_seen: u64,
    /// The overlay window on systems that have one. Elsewhere, egui draws it.
    native: Option<Box<dyn NativeOverlay>>,
    native_missing: bool,
    native_through: Option<bool>,
    native_pointer: PointerTracker,
    native_frame: Option<(Scene, bool, f32)>,
    native_drawn_at: Option<Instant>,
    image_form: Option<ImageForm>,
    press_tool_next: bool,
    /// What in this window can still be clicked while the overlay has the mouse.
    clickable: Vec<egui::Rect>,
    /// The preset list was clicked last, so Del is for presets.
    list_focused: bool,
    /// A template being looked at before it's added.
    template_preview: Option<Preview>,
    save_template: Option<SaveForm>,
    /// "Manage templates…", kept while closed so its undo lasts the session.
    manager: crate::manager::Manager,
    manager_open: bool,
    hub_view: crate::hub_view::HubView,
    view_settings: ViewSettings,
    /// The monitor settings as they're typed, which may not be valid yet.
    monitor_draft: MonitorView,
    monitors: Vec<Area>,
    /// The monitor's size, where only that is known.
    monitor_size: Option<(i32, i32)>,
    monitors_checked: Option<Instant>,
    /// Where each relative script's assumed to start. Only for this session.
    starts: HashMap<String, (f64, f64)>,
    /// Spaces frames out, only when there's no GPU.
    pacer: Option<Pacer>,
}

/// The "From image" dialog.
struct ImageForm {
    path: String,
    name: String,
    speed: f64,
    press: Option<MouseButton>,
    screen_position: bool,
    offset: (i32, i32),
    error: Option<String>,
}

impl ImageForm {
    fn new(path: String, name: String) -> Self {
        ImageForm {
            path,
            name,
            speed: 500.0,
            press: None,
            screen_position: false,
            offset: (0, 0),
            error: None,
        }
    }
}

/// A preset name suggested by a file's name.
fn name_from_path(path: &str) -> String {
    let stem = std::path::Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    stem.chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches(|c| c == '-' || c == ' ')
        .to_string()
}

/// A button with the accent colour, for the main thing to do.
fn primary(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).color(Color32::WHITE).strong()).fill(theme::ACCENT),
    )
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut message = None;
        let store = follow_app::default_store().unwrap_or_else(|e| {
            message = Some(format!("{e:#}"));
            PresetStore::new(std::path::PathBuf::from("follow-me-data"))
        });
        let config = store.config().unwrap_or_else(|e| {
            message = Some(format!("{e:#}. Using the default settings."));
            Config::default()
        });
        theme::load_fonts(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx, config.theme);
        let hotkeys = config.hotkeys();
        let worker = Worker::start(
            store.root().to_path_buf(),
            hotkeys,
            Duration::from_secs(config.timers.record_countdown_secs),
            cc.egui_ctx.clone(),
        );
        let mut app = Self::with_parts(store, config, worker, message);
        if cc.gl.as_ref().is_some_and(|gl| {
            use eframe::glow::HasContext as _;
            // SAFETY: reads a string from the context eframe has just made current.
            pacing::is_software(&unsafe { gl.get_parameter_string(eframe::glow::RENDERER) })
        }) {
            app.pacer = Some(Pacer::new());
        }
        app.refresh_names();
        if let Some((first, _)) = app.names.first().cloned() {
            app.select(&first);
        }
        app
    }

    fn with_parts(
        store: PresetStore,
        config: Config,
        worker: Worker,
        message: Option<String>,
    ) -> Self {
        let hotkeys = config.hotkeys();
        let mut message = message;
        let view_settings = store.view_settings().unwrap_or_else(|e| {
            message = Some(format!(
                "{e:#}. Showing the monitor with the default settings."
            ));
            ViewSettings::default()
        });
        App {
            monitor_draft: view_settings.monitor.clone(),
            view_settings,
            monitors: Vec::new(),
            monitor_size: None,
            monitors_checked: None,
            starts: HashMap::new(),
            pacer: None,
            store,
            config,
            hotkeys,
            worker,
            names: Vec::new(),
            selection: Vec::new(),
            editing: None,
            tab: Tab::Editor,
            search: String::new(),
            renaming: None,
            focus_rename: false,
            confirm_delete: None,
            delete_users: None,
            settings_open: false,
            listening: None,
            settings_error: None,
            log_open: false,
            run_schedules: false,
            message,
            doctor: None,
            last_activity: Activity::Idle,
            amend: None,
            amend_source: None,
            pending: None,
            unsaved_error: None,
            overlay: OverlayMode::Off,
            overlay_presses_seen: 0,
            native: None,
            native_missing: false,
            native_through: None,
            native_pointer: PointerTracker::default(),
            native_frame: None,
            native_drawn_at: None,
            image_form: None,
            press_tool_next: false,
            list_focused: false,
            template_preview: None,
            save_template: None,
            manager: crate::manager::Manager::new(),
            hub_view: crate::hub_view::HubView::default(),
            manager_open: false,
            clickable: Vec::new(),
        }
    }

    fn kind_of(&self, name: &str) -> Kind {
        match self.store.load(name) {
            Ok(p) if p.uses_chain() => Kind::Chain,
            Ok(p) if p.uses_script() => Kind::Math,
            Ok(p) => {
                let has = self
                    .store
                    .recording_path(name, &p)
                    .is_ok_and(|path| path.exists());
                if has {
                    Kind::Recording
                } else {
                    Kind::Empty
                }
            }
            Err(_) => Kind::Broken,
        }
    }

    fn refresh_names(&mut self) {
        match self.store.list() {
            Ok(names) => {
                self.names = names
                    .into_iter()
                    .map(|n| {
                        let kind = self.kind_of(&n);
                        (n, kind)
                    })
                    .collect();
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    fn is_editing(&self, name: &str) -> bool {
        self.editing.as_ref().is_some_and(|e| e.name == name)
    }

    fn has_unsaved(&self) -> bool {
        self.has_unsaved_edits() || self.has_unsaved_settings()
    }

    fn has_unsaved_edits(&self) -> bool {
        self.amend.as_ref().is_some_and(|a| a.is_dirty())
    }

    /// Settings and steps save as they change, so these are ones that couldn't,
    /// such as a half-typed duration.
    fn has_unsaved_settings(&self) -> bool {
        self.editing.as_ref().is_some_and(|e| e.draft != e.saved)
    }

    /// Does something straight away, or once unsaved edits have been dealt with
    /// if it would lose them.
    fn ask_first(&mut self, next: Next) {
        // So that only what can't save is asked about.
        self.save_changes();
        let at_risk = match &next {
            // Acting on the open preset keeps its edits. Another one replaces them.
            Next::Open(name)
            | Next::Edit(name)
            | Next::RemoveJitter(name, _)
            | Next::ToMath(name, _) => !self.is_editing(name),
            // Only a recording over the open preset would overwrite them.
            Next::Record(name) => self.is_editing(name),
            _ => true,
        };
        let unsaved = match &next {
            // This keeps the preset open, so only its drawing is at risk.
            Next::Record(_) => self.has_unsaved_edits(),
            _ => self.has_unsaved(),
        };
        if at_risk && unsaved {
            self.pending = Some(next);
            self.unsaved_error = None;
        } else {
            self.carry_out(next);
        }
    }

    fn answer(&mut self, answer: Answer, ctx: &egui::Context) {
        let Some(next) = self.pending.clone() else {
            return;
        };
        match answer {
            Answer::Cancel => {
                self.pending = None;
                self.unsaved_error = None;
                return;
            }
            Answer::Save => {
                if let Err(why) = self.save_unsaved() {
                    self.unsaved_error = Some(why);
                    return;
                }
            }
            Answer::DontSave => match next {
                // It acts on the open preset's file, so starts from what's saved.
                Next::Record(_) => {
                    if let Some(view) = &mut self.amend {
                        view.revert();
                    }
                }
                Next::Close => {
                    self.amend = None;
                    if let Some(e) = &mut self.editing {
                        e.draft = e.saved.clone();
                    }
                }
                // The rest let go of the edits only once they've worked.
                _ => {}
            },
        }
        self.pending = None;
        self.unsaved_error = None;
        match next {
            Next::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            next => self.carry_out(next),
        }
    }

    fn carry_out(&mut self, next: Next) {
        match next {
            Next::Open(name) => {
                self.open(&name);
            }
            Next::Edit(name) => {
                if self.open(&name) {
                    self.tab = Tab::Editor;
                }
            }
            Next::New => self.new_preset(),
            Next::Duplicate(name) => self.duplicate(&name),
            Next::Merge(parts) => self.merge(&parts),
            Next::Chain(parts) => self.chain_selected(&parts),
            Next::Import => self.import(),
            Next::FromImage => self.create_from_image(),
            // Checked, as carrying on would change whichever preset was open.
            Next::RemoveJitter(name, strength) => {
                if self.is_editing(&name) || self.select(&name) {
                    self.open_and_remove_jitter(strength);
                }
            }
            Next::ToMath(name, style) => {
                if self.is_editing(&name) || self.select(&name) {
                    self.convert_to_math(style);
                }
            }
            Next::Record(name) => self.worker.send(Command::Record(name)),
            Next::AddTemplate(template, units) => self.add_template(&template, units),
            // Closing needs the window, so `answer` does it.
            Next::Close => {}
        }
    }

    /// Opens a preset. The one that's open keeps any unsaved edits.
    fn open(&mut self, name: &str) -> bool {
        if self.is_editing(name) && self.has_unsaved() {
            self.selection = vec![name.to_string()];
            return true;
        }
        self.select(name)
    }

    /// Switches to a preset as it is on disk, returning whether it could. Unsaved
    /// edits are dropped if it does, so get here through [`Self::ask_first`].
    fn select(&mut self, name: &str) -> bool {
        self.selection = vec![name.to_string()];
        match self.store.load(name) {
            Ok(preset) => {
                self.amend = None;
                self.amend_source = None;
                let mut editing = Editing {
                    name: name.to_string(),
                    draft: preset.clone(),
                    saved: preset,
                    error: None,
                    analysis: None,
                    preview_error: None,
                    history: MathHistory::default(),
                };
                Self::refresh_preview(&self.store, &mut editing);
                self.editing = Some(editing);
                self.worker.send(Command::SetActive(Some(name.to_string())));
                true
            }
            Err(e) => {
                self.message = Some(format!("{name}: {e:#}"));
                false
            }
        }
    }

    fn refresh_preview(store: &PresetStore, e: &mut Editing) {
        match store.load_playable(&e.name, &e.draft) {
            Ok(recording) => {
                e.analysis = Some(analyse(&recording));
                e.preview_error = None;
            }
            Err(err) => {
                e.analysis = None;
                e.preview_error = Some(format!("{err:#}"));
            }
        }
    }

    /// Saves valid changes as they're made, so Play and the hotkeys always use
    /// what's on screen.
    fn save_changes(&mut self) {
        let Some(e) = &mut self.editing else {
            return;
        };
        if e.draft == e.saved {
            // Back to what's saved, as after an Undo: the preview may still
            // show the error from before.
            if e.error.take().is_some() || e.preview_error.is_some() {
                Self::refresh_preview(&self.store, e);
            }
            return;
        }
        // A chain that leads back to itself can never play, so it isn't saved.
        // Other problems, such as a part since deleted, are saved and shown.
        let looped = || -> anyhow::Result<()> {
            if e.draft.uses_chain() {
                if let Err(err) = self.store.load_playable(&e.name, &e.draft) {
                    let text = format!("{err:#}");
                    if text.contains("chain loop") {
                        anyhow::bail!(text);
                    }
                }
            }
            Ok(())
        };
        match e
            .draft
            .validate()
            .and_then(|()| looped())
            .and_then(|()| self.store.save(&e.name, &e.draft))
        {
            Ok(()) => {
                e.saved = e.draft.clone();
                e.error = None;
            }
            Err(err) => e.error = Some(format!("{err:#}")),
        }
        Self::refresh_preview(&self.store, e);
        self.refresh_names();
    }

    /// Makes an empty preset, ready to be named.
    fn new_preset(&mut self) {
        let result = self.store.unique_name("New preset").and_then(|name| {
            let preset = Preset {
                start_delay_secs: self.config.timers.play_countdown_secs,
                ..Preset::default()
            };
            self.store.save(&name, &preset)?;
            Ok(name)
        });
        match result {
            Ok(name) => {
                self.refresh_names();
                self.select(&name);
                self.tab = Tab::Editor;
                self.start_rename(&name);
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    fn start_rename(&mut self, name: &str) {
        self.renaming = Some((name.to_string(), name.to_string()));
        self.focus_rename = true;
    }

    fn commit_rename(&mut self) {
        let Some((old, text)) = self.renaming.take() else {
            return;
        };
        let new = text.trim().to_string();
        if new.is_empty() || new == old {
            return;
        }
        match self.store.rename(&old, &new) {
            Ok(()) => self.follow_rename(&old, &new),
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    /// Keeps what's open in step with a rename on disk, rather than reloading it
    /// and losing its edits.
    fn follow_rename(&mut self, old: &str, new: &str) {
        self.refresh_names();
        self.selection = vec![new.to_string()];
        let Some(e) = &mut self.editing else {
            return;
        };
        // The store has updated chains on disk. An open one would save the old
        // name back over that with its next change.
        for item in e.draft.chain.iter_mut().chain(&mut e.saved.chain) {
            if item.preset == old {
                item.preset = new.to_string();
            }
        }
        if e.name == old {
            e.name = new.to_string();
            if let Some(view) = &mut self.amend {
                view.renamed(new);
            }
            self.amend_source = None;
            self.worker.send(Command::SetActive(Some(new.to_string())));
        }
    }

    fn duplicate(&mut self, name: &str) {
        let result = self
            .store
            .unique_name(&format!("{name} copy"))
            .and_then(|new| {
                self.store.duplicate(name, &new)?;
                Ok(new)
            });
        match result {
            Ok(new) => {
                self.refresh_names();
                self.select(&new);
                self.start_rename(&new);
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    fn merge(&mut self, parts: &[String]) {
        let base = parts.join(" and ");
        let base: String = base.chars().take(60).collect();
        let result = self.store.unique_name(base.trim()).and_then(|new| {
            self.store.merge(&new, parts)?;
            Ok(new)
        });
        match result {
            Ok(new) => {
                follow_app::log_line(
                    &self.store,
                    &format!("{new}: merged from {}", parts.join(", ")),
                );
                self.refresh_names();
                self.select(&new);
                self.tab = Tab::Editor;
                self.start_rename(&new);
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    fn chain_selected(&mut self, parts: &[String]) {
        let base: String = format!("{} chain", parts.join(" then "))
            .chars()
            .take(60)
            .collect();
        let result = self.store.unique_name(base.trim()).and_then(|new| {
            let preset = Preset {
                start_delay_secs: self.config.timers.play_countdown_secs,
                chain: parts
                    .iter()
                    .map(|p| ChainItem {
                        preset: p.clone(),
                        count: 1,
                        gap_ms: 0,
                    })
                    .collect(),
                ..Preset::default()
            };
            self.store.save(&new, &preset)?;
            Ok(new)
        });
        match result {
            Ok(new) => {
                self.refresh_names();
                self.select(&new);
                self.tab = Tab::Chain;
                self.start_rename(&new);
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    fn export(&mut self, name: &str) {
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(format!("{name}.json"))
            .add_filter("follow-me preset", &["json"])
            .save_file()
        else {
            return;
        };
        let result = self
            .store
            .export(name)
            .and_then(|data| std::fs::write(&path, data).context("writing the file"));
        self.message = Some(match result {
            Ok(()) => format!(
                "Exported to {}. It includes everything typed while recording.",
                path.display()
            ),
            Err(e) => format!("{e:#}"),
        });
    }

    fn import(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("follow-me preset", &["json"])
            .pick_file()
        else {
            return;
        };
        let name = name_from_path(&path.display().to_string());
        let result = std::fs::read_to_string(&path)
            .context("reading the file")
            .and_then(|text| {
                let unique = self.store.unique_name(&name)?;
                self.store.import(&text, Some(&unique))
            });
        match result {
            Ok(new) => {
                self.refresh_names();
                self.select(&new);
            }
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    fn show_in_folder(&mut self, name: &str) {
        let Ok(dir) = self.store.dir(name) else {
            return;
        };
        let program = if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };
        if let Err(e) = std::process::Command::new(program).arg(dir).spawn() {
            self.message = Some(format!("Couldn't open the folder: {e}"));
        }
    }

    /// Does what a row's click means: selects it, or with Ctrl or Shift, adds to
    /// the selection, as in a file explorer.
    fn row_clicked(&mut self, name: &str, modifiers: egui::Modifiers) {
        if modifiers.command {
            if let Some(i) = self.selection.iter().position(|n| n == name) {
                self.selection.remove(i);
            } else {
                self.selection.push(name.to_string());
            }
            return;
        }
        if modifiers.shift {
            if let Some(anchor) = self.selection.first().cloned() {
                let position = |n: &str| self.names.iter().position(|(m, _)| m == n);
                if let (Some(a), Some(b)) = (position(&anchor), position(name)) {
                    let (from, to) = (a.min(b), a.max(b));
                    let mut picked: Vec<String> = self.names[from..=to]
                        .iter()
                        .map(|(n, _)| n.clone())
                        .collect();
                    // The anchor stays first, so a further Shift-click pivots on it.
                    picked.retain(|n| *n != anchor);
                    picked.insert(0, anchor);
                    self.selection = picked;
                    return;
                }
            }
        }
        self.ask_first(Next::Open(name.to_string()));
    }

    fn context_menu(&mut self, ui: &mut egui::Ui, name: &str, kind: Kind, busy: bool) {
        // Right-clicking outside the selection acts on just that row.
        let group: Vec<String> = if self.selection.iter().any(|n| n == name) {
            self.selection.clone()
        } else {
            vec![name.to_string()]
        };
        let single = group.len() == 1;
        if !single {
            ui.weak(format!("{} presets selected", group.len()));
            ui.separator();
        }
        ui.add_enabled_ui(!busy, |ui| {
            if single {
                if ui.button("Open").clicked() {
                    self.ask_first(Next::Edit(name.to_string()));
                    ui.close();
                }
                if ui.button("Play").clicked() {
                    // The bar then shows how it went, not an old message.
                    self.message = None;
                    self.worker.send(Command::Play(name.to_string()));
                    ui.close();
                }
                if ui.button("Record").clicked() {
                    self.ask_first(Next::Record(name.to_string()));
                    ui.close();
                }
                ui.separator();
                if ui.button("Rename").clicked() {
                    self.start_rename(name);
                    ui.close();
                }
                if ui.button("Duplicate").clicked() {
                    self.ask_first(Next::Duplicate(name.to_string()));
                    ui.close();
                }
                if ui
                    .button("Assign a combination…")
                    .on_hover_text("Plays it from any window, in the Hub")
                    .clicked()
                {
                    self.hub_view.add_for(&self.store, &self.worker, name);
                    ui.close();
                }
                ui.menu_button("Merge with", |ui| {
                    let others: Vec<String> = self
                        .names
                        .iter()
                        .map(|(n, _)| n.clone())
                        .filter(|n| n != name)
                        .collect();
                    if others.is_empty() {
                        ui.weak("No other presets");
                    }
                    for other in others {
                        if ui
                            .button(&other)
                            .on_hover_text("Makes one new recording: this, then that")
                            .clicked()
                        {
                            self.ask_first(Next::Merge(vec![name.to_string(), other]));
                            ui.close();
                        }
                    }
                });
            } else {
                if ui
                    .button("Merge into one recording")
                    .on_hover_text("Makes a new recording from these, in this order")
                    .clicked()
                {
                    self.ask_first(Next::Merge(group.clone()));
                    ui.close();
                }
                if ui
                    .button("Chain them")
                    .on_hover_text("Makes a preset that plays these in order, and follows later changes to them")
                    .clicked()
                {
                    self.ask_first(Next::Chain(group.clone()));
                    ui.close();
                }
            }
            if single && kind == Kind::Recording {
                ui.separator();
                ui.menu_button("Remove jitter", |ui| {
                    for (label, strength) in [
                        ("Light", Smoothing::Light),
                        ("Medium", Smoothing::Medium),
                        ("Strong", Smoothing::Strong),
                    ] {
                        if ui.button(label).clicked() {
                            self.ask_first(Next::RemoveJitter(name.to_string(), strength));
                            ui.close();
                        }
                    }
                });
                ui.menu_button("Convert to math", |ui| {
                    if ui.button("Straight lines").clicked() {
                        self.ask_first(Next::ToMath(name.to_string(), Style::Lines));
                        ui.close();
                    }
                    if ui.button("Curves").clicked() {
                        self.ask_first(Next::ToMath(name.to_string(), Style::Curves));
                        ui.close();
                    }
                });
            }
            if single {
                ui.separator();
                if ui.button("Export…").clicked() {
                    self.export(name);
                    ui.close();
                }
                if ui.button("Show in folder").clicked() {
                    self.show_in_folder(name);
                    ui.close();
                }
            }
            ui.separator();
            if ui
                .button(RichText::new("Delete").color(RED))
                .clicked()
            {
                self.confirm_delete = Some(group.clone());
                ui.close();
            }
        });
    }

    fn open_and_remove_jitter(&mut self, strength: Smoothing) {
        self.tab = Tab::Editor;
        self.sync_amend();
        if let Some(view) = &mut self.amend {
            view.remove_jitter(strength);
        }
    }

    fn side_panel(&mut self, ctx: &egui::Context, busy: bool) {
        egui::SidePanel::left("presets")
            .default_width(230.0)
            .width_range(170.0..=420.0)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Presets").strong().size(15.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_enabled_ui(!busy, |ui| {
                            ui.menu_button("More", |ui| {
                                if ui.button("From image…").on_hover_text("Make a script from a PNG with a transparent background. You can also drop one on this window.").clicked() {
                                    self.image_form = Some(ImageForm::new(String::new(), String::new()));
                                    ui.close();
                                }
                                if ui.button("Import…").clicked() {
                                    self.ask_first(Next::Import);
                                    ui.close();
                                }
                            });
                            if primary(ui, true, "New")
                                .on_hover_text("Ctrl+N")
                                .clicked()
                            {
                                self.ask_first(Next::New);
                            }
                        });
                    });
                });
                ui.add_space(4.0);
                if self.names.len() > 8 {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Search")
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(2.0);
                }
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let names = self.names.clone();
                    let search = self.search.to_lowercase();
                    for (name, kind) in names {
                        if !search.is_empty() && !name.to_lowercase().contains(&search) {
                            continue;
                        }
                        self.preset_row(ui, &name, kind, busy);
                    }
                    if self.names.is_empty() {
                        ui.add_space(20.0);
                        ui.vertical_centered(|ui| {
                            ui.weak("No presets yet.\nPress New to make one.");
                        });
                    }
                });
            });
    }

    fn preset_row(&mut self, ui: &mut egui::Ui, name: &str, kind: Kind, busy: bool) {
        let height = 30.0;
        if self.renaming.as_ref().is_some_and(|(old, _)| old == name) {
            let mut done = false;
            let mut cancelled = false;
            if let Some((_, text)) = &mut self.renaming {
                let edit = ui.add(
                    egui::TextEdit::singleline(text)
                        .desired_width(f32::INFINITY)
                        .margin(Vec2::new(8.0, 6.0)),
                );
                if self.focus_rename {
                    edit.request_focus();
                    // Selects the old name, so typing replaces it.
                    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), edit.id) {
                        let all = egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(text.chars().count()),
                        );
                        state.cursor.set_char_range(Some(all));
                        state.store(ui.ctx(), edit.id);
                    }
                    self.focus_rename = false;
                }
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    cancelled = true;
                } else if edit.lost_focus() {
                    done = true;
                }
            }
            if cancelled {
                self.renaming = None;
            } else if done {
                self.commit_rename();
            }
            return;
        }
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
        if response.clicked() || response.secondary_clicked() {
            self.list_focused = true;
        }
        let selected = self.selection.iter().any(|n| n == name);
        let primary_row = self.editing.as_ref().is_some_and(|e| e.name == name);
        let visuals = ui.visuals().clone();
        let (fill, text) = if primary_row {
            (theme::ACCENT, Color32::WHITE)
        } else if selected {
            (visuals.widgets.active.bg_fill, visuals.strong_text_color())
        } else if response.hovered() {
            (visuals.widgets.hovered.bg_fill, visuals.text_color())
        } else {
            (Color32::TRANSPARENT, visuals.text_color())
        };
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 6.0, fill);
        let badge = kind.badge();
        let badge_font = egui::FontId::proportional(10.0);
        let galley =
            painter.layout_no_wrap(badge.to_string(), badge_font, text.gamma_multiply(0.75));
        let badge_width = galley.size().x;
        painter.galley(
            Pos2::new(
                rect.right() - badge_width - 8.0,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            Color32::WHITE,
        );
        let name_space = rect.width() - badge_width - 26.0;
        let font = egui::TextStyle::Body.resolve(ui.style());
        let mut shown = name.to_string();
        let mut galley = painter.layout_no_wrap(shown.clone(), font.clone(), text);
        while galley.size().x > name_space && shown.chars().count() > 1 {
            shown.pop();
            galley = painter.layout_no_wrap(format!("{}…", shown.trim_end()), font.clone(), text);
        }
        painter.galley(
            Pos2::new(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0),
            galley,
            Color32::WHITE,
        );
        let modifiers = ui.input(|i| i.modifiers);
        let response = response.on_hover_text(format!("{name}\n{}", kind.tip()));
        if response.double_clicked() && !busy {
            self.start_rename(name);
        } else if response.clicked() && !busy {
            self.row_clicked(name, modifiers);
        }
        response.context_menu(|ui| {
            ui.set_min_width(190.0);
            self.context_menu(ui, name, kind, busy);
        });
    }

    fn top_bar(&mut self, ctx: &egui::Context, shared: &Shared) {
        egui::TopBottomPanel::top("controls").show(ctx, |ui| {
            ui.add_space(8.0);
            let can_run = shared.capture_error.is_none() && !shared.capture_waiting;
            let selected = self.editing.as_ref().map(|e| e.name.clone());
            let has_error = self.editing.as_ref().is_some_and(|e| e.error.is_some());
            ui.horizontal(|ui| {
                match &shared.activity {
                    Activity::Idle => {
                        let ready = can_run && selected.is_some() && !has_error;
                        if primary(ui, ready, "▶  Play")
                            .on_hover_text(format!("Or press {}", self.hotkeys.play_pause))
                            .clicked()
                        {
                            if let Some(name) = &selected {
                                self.message = None;
                                self.worker.send(Command::Play(name.clone()));
                            }
                        }
                        if ui
                            .add_enabled(
                                ready,
                                egui::Button::new(RichText::new("●  Record").color(RED)),
                            )
                            .on_hover_text(format!(
                                "Or press {}. The countdown is in Settings.",
                                self.hotkeys.record
                            ))
                            .clicked()
                        {
                            if let Some(name) = &selected {
                                self.ask_first(Next::Record(name.clone()));
                            }
                        }
                    }
                    Activity::Running { status, .. } => {
                        let label = if status.paused {
                            "▶  Resume"
                        } else {
                            "Pause"
                        };
                        if ui
                            .add_enabled(status.countdown == 0, egui::Button::new(label))
                            .clicked()
                        {
                            self.worker.send(Command::SetPaused(!status.paused));
                        }
                        if ui.button("■  Stop").clicked() {
                            self.worker.send(Command::Stop);
                        }
                    }
                    Activity::Recording { .. } | Activity::RecordCountdown { .. } => {
                        if ui.button("Cancel recording").clicked() {
                            self.worker.send(Command::CancelRecording);
                        }
                    }
                }
                ui.add_space(6.0);
                let (text, colour) = status_text(&shared.activity, &self.hotkeys);
                if !can_run {
                    ui.colored_label(RED, "Can't play or record");
                } else {
                    ui.label(RichText::new(text).color(colour).strong());
                }
                if self.has_unsaved() {
                    ui.colored_label(AMBER, "Unsaved changes won't play until saved");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.overlay != OverlayMode::Off {
                        let hide = ui
                            .button("Hide overlay")
                            .on_hover_text("Takes the drawing off the screen");
                        self.clickable.push(hide.rect);
                        if hide.clicked() {
                            self.overlay = OverlayMode::Off;
                        }
                    }
                    if ui
                        .button("Settings")
                        .on_hover_text("Hotkeys, timers and appearance")
                        .clicked()
                    {
                        self.settings_open = true;
                    }
                    if ui
                        .button("Hub")
                        .on_hover_text("Combinations that play presets from any window (Ctrl+H)")
                        .clicked()
                    {
                        self.hub_view.toggle(&self.store, &self.worker);
                    }
                    let hub = match shared.hub_state {
                        HubState::On => "  ·  hub on",
                        HubState::Elsewhere => "  ·  hub in the background",
                        _ => "",
                    };
                    let hint = format!(
                        "{} record  ·  {} play  ·  {} panic{hub}",
                        self.hotkeys.record, self.hotkeys.play_pause, self.hotkeys.panic
                    );
                    // Only where it fits: it's also in the buttons' tips.
                    let width = ui
                        .painter()
                        .layout_no_wrap(
                            hint.clone(),
                            egui::TextStyle::Body.resolve(ui.style()),
                            Color32::WHITE,
                        )
                        .size()
                        .x;
                    if ui.available_width() > width + 8.0 {
                        ui.weak(hint);
                    }
                });
            });
            ui.add_space(8.0);
            if shared.capture_waiting {
                ui.colored_label(
                    AMBER,
                    "Starting keyboard and mouse input. On Linux, approve it with your password when asked.",
                );
                ui.add_space(6.0);
            }
            if let Some(error) = &shared.capture_error {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(RED, error);
                    if ui
                        .button("Retry")
                        .on_hover_text("Tries again, asking for approval again where it's needed")
                        .clicked()
                    {
                        self.worker.send(Command::RetryCapture);
                    }
                    if ui.button("Check setup").clicked() {
                        // Only here, where capture has already failed: on Windows
                        // this check restarts capture.
                        self.doctor = Some(follow_backend::doctor());
                    }
                });
                ui.add_space(6.0);
            }
        });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                let log = follow_app::recent_log();
                // Long messages are cut short, so the buttons stay on screen.
                let room = (ui.available_width() - 110.0).max(60.0);
                let line = |ui: &mut egui::Ui, text: RichText, full: &str| {
                    ui.scope(|ui| {
                        ui.set_max_width(room);
                        ui.add(egui::Label::new(text).truncate())
                            .on_hover_text(full);
                    });
                };
                if let Some(message) = self.message.clone() {
                    line(ui, RichText::new(&message).color(AMBER), &message);
                    if ui.small_button("×").on_hover_text("Dismiss").clicked() {
                        self.message = None;
                    }
                } else if let Some(last) = log.last() {
                    line(ui, RichText::new(last).weak(), last);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if self.log_open { "Hide log" } else { "Log" };
                    if ui.small_button(label).clicked() {
                        self.log_open = !self.log_open;
                    }
                });
            });
            ui.add_space(3.0);
            if self.log_open {
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(160.0)
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, log_ui);
            }
        });
    }

    fn tab_button(&mut self, ui: &mut egui::Ui, tab: Tab, label: &str) {
        let selected = self.tab == tab;
        let text = if selected {
            RichText::new(label)
                .strong()
                .color(ui.visuals().strong_text_color())
        } else {
            RichText::new(label)
        };
        let response = ui.add(egui::Button::new(text).frame(false));
        if selected {
            let r = response.rect;
            ui.painter().hline(
                r.x_range(),
                r.bottom() + 3.0,
                egui::Stroke::new(2.5_f32, theme::ACCENT),
            );
        }
        if response.clicked() {
            self.tab = tab;
        }
    }

    fn central(&mut self, ctx: &egui::Context, busy: bool) {
        egui::CentralPanel::default().show(ctx, |ui| {
            if ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(ui.max_rect()) {
                self.list_focused = false;
            }
            if self.editing.is_none() {
                ui.add_space(90.0);
                ui.vertical_centered(|ui| {
                    ui.heading("Welcome to follow-me");
                    ui.add_space(6.0);
                    ui.weak("Record what you do, or draw it, then replay it as often as you need.");
                    ui.add_space(14.0);
                    if primary(ui, true, "New preset").clicked() {
                        self.ask_first(Next::New);
                    }
                    ui.add_space(4.0);
                    if ui.button("From an image…").clicked() {
                        self.image_form = Some(ImageForm::new(String::new(), String::new()));
                    }
                });
                return;
            }
            ui.horizontal(|ui| {
                self.tab_button(ui, Tab::Editor, "Editor");
                self.tab_button(ui, Tab::Playback, "Playback");
                self.tab_button(ui, Tab::Steps, "Math steps");
                self.tab_button(ui, Tab::Chain, "Chain");
            });
            ui.add_space(6.0);
            ui.separator();
            if self.tab == Tab::Editor {
                self.amend_tab(ui);
                return;
            }
            let names: Vec<String> = self.names.iter().map(|(n, _)| n.clone()).collect();
            let arrows = self.config.show_arrows;
            let mut pick = None;
            self.tab_body(ui, busy, &names, arrows, &mut pick);
            if let Some(pick) = pick {
                self.template_pick(pick);
            }
        });
    }

    fn tab_body(
        &mut self,
        ui: &mut egui::Ui,
        busy: bool,
        names: &[String],
        arrows: bool,
        pick: &mut Option<Pick>,
    ) {
        {
            let Some(e) = &mut self.editing else {
                return;
            };
            // Always one scope, shown or not: egui numbers widgets in order,
            // so a banner appearing before the fields would change their ids
            // and take the focus from the one being typed in.
            ui.scope(|ui| {
                if let Some(error) = &e.error {
                    ui.colored_label(RED, format!("Not saved: {error}"));
                    ui.add_space(4.0);
                }
            });
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // Changing a running preset would be confusing, as the run keeps
                    // using what it started with.
                    ui.add_enabled_ui(!busy, |ui| match self.tab {
                        Tab::Playback => {
                            playback_ui(ui, e);
                            section(ui, "Hub");
                            ui.horizontal_wrapped(|ui| {
                                let combos =
                                    crate::hub_view::HubView::combos_for(&self.store, &e.name);
                                if combos.is_empty() {
                                    ui.weak("No combinations play this.");
                                } else {
                                    ui.label(format!("Played by {}", combos.join(", ")));
                                }
                                if ui
                                    .button("Add combination…")
                                    .on_hover_text("Plays it from any window")
                                    .clicked()
                                {
                                    self.hub_view.add_for(&self.store, &self.worker, &e.name);
                                }
                            });
                        }
                        Tab::Steps => {
                            *pick = math_ui(ui, e, &self.store, arrows, !self.manager.focused)
                        }
                        Tab::Chain => chain_ui(ui, e, names, arrows),
                        Tab::Editor => {}
                    });
                });
        }
    }

    /// Something chosen from "Add from template".
    fn template_pick(&mut self, pick: Pick) {
        let root = self.store.root().to_path_buf();
        match pick {
            Pick::Unchanged(id) => {
                let store = follow_core::templates::TemplateStore::new(&root);
                match store.unchanged_starter(&id) {
                    Some(template) => self.ask_first(Next::AddTemplate(Box::new(template), None)),
                    // It changed since the menu opened, so it's looked at first.
                    None => self.template_pick(Pick::Other(id)),
                }
            }
            Pick::Other(id) => match Preview::load(&root, &id) {
                Ok(preview) => self.template_preview = Some(preview),
                Err(e) => self.message = Some(format!("{id}: {e}")),
            },
            Pick::Manage => self.manager_open = true,
            Pick::SaveSteps => {
                if let Some(e) = &self.editing {
                    self.save_template = Some(SaveForm::new(&e.name, e.draft.steps.len()));
                }
            }
        }
    }

    /// Adds a template to the open preset, once any unsaved drawing has been
    /// dealt with, as steps play instead of it.
    fn add_template(&mut self, template: &follow_core::templates::Template, units: Option<f64>) {
        let Some(e) = &mut self.editing else {
            return;
        };
        let has_recording = !e.saved.uses_chain()
            && self
                .store
                .recording_path(&e.name, &e.saved)
                .is_ok_and(|p| p.exists());
        match follow_core::templates::insert(&e.draft, has_recording, template, units) {
            Ok(inserted) => {
                // Whatever was being changed is an undo of its own, and so is this.
                e.history.settle(&e.draft);
                e.draft = inserted.preset;
                e.history.settle(&e.draft);
                self.message = inserted.note;
                self.template_preview = None;
                self.save_changes();
                // Steps play now, so the Editor shows them afresh.
                self.amend = None;
                self.amend_source = None;
            }
            Err(why) => {
                let why = format!(
                    "Not added: {why:#}. Use as new preset makes one that plays only this."
                );
                match &mut self.template_preview {
                    Some(preview) => preview.error = Some(why),
                    None => self.message = Some(why),
                }
            }
        }
    }

    /// Makes a preset that plays only the previewed template, and opens it.
    fn use_template_as_new(&mut self, preview: &Preview) {
        let base = preview.id.rsplit('/').next().unwrap_or("Template");
        let units = (preview.template.turns()).then_some(preview.units);
        let made = self.store.unique_name(base).and_then(|name| {
            let mut preset = preview.template.to_preset(units)?;
            preset.start_delay_secs = self.config.timers.play_countdown_secs;
            self.store.save(&name, &preset)?;
            Ok(name)
        });
        match made {
            Ok(name) => {
                self.template_preview = None;
                self.refresh_names();
                self.ask_first(Next::Open(name));
            }
            Err(e) => {
                if let Some(p) = &mut self.template_preview {
                    p.error = Some(format!("{e:#}"));
                }
            }
        }
    }

    /// The preview, "Save steps as template" and manager windows.
    fn template_windows(&mut self, ctx: &egui::Context) {
        if self.manager_open {
            let root = self.store.root().to_path_buf();
            let can_add = self.editing.is_some();
            let mut open = true;
            let request =
                crate::manager::manager_window(ctx, &mut self.manager, &root, &mut open, can_add);
            self.manager_open = open;
            match request {
                Some(crate::manager::Request::Add(template, units)) => {
                    self.ask_first(Next::AddTemplate(Box::new(template), units));
                    if let Some(why) = self.message.as_ref().filter(|m| m.starts_with("Not added"))
                    {
                        self.manager.error = Some(why.clone());
                    }
                }
                Some(crate::manager::Request::UseAsNew(id)) => match Preview::load(&root, &id) {
                    Ok(preview) => self.use_template_as_new(&preview),
                    Err(e) => self.manager.error = Some(e),
                },
                None => {}
            }
        } else {
            self.manager.focused = false;
        }
        if let Some(mut preview) = self.template_preview.take() {
            let draft = self.editing.as_ref().map(|e| &e.draft);
            let answer = preview_window(ctx, &mut preview, draft);
            self.template_preview = Some(preview);
            match answer {
                Some(PreviewAnswer::Add) => {
                    if let (Some(p), Some(e)) = (&self.template_preview, &self.editing) {
                        let template = Box::new(p.template.clone());
                        let units = p.units_for(&e.draft);
                        self.ask_first(Next::AddTemplate(template, units));
                    }
                }
                Some(PreviewAnswer::UseAsNew) => {
                    if let Some(p) = self.template_preview.take() {
                        self.use_template_as_new(&p);
                        if self.template_preview.is_none() && p.error.is_some() {
                            self.template_preview = Some(p);
                        }
                    }
                }
                Some(PreviewAnswer::Cancel) => self.template_preview = None,
                None => {}
            }
        }
        if let (Some(mut form), Some(e)) = (self.save_template.take(), &self.editing) {
            let draft = e.draft.clone();
            match save_window(ctx, &mut form, &draft) {
                Some(SaveAnswer::Save { replace }) => {
                    match templates_view::save(self.store.root(), &draft, &mut form, replace) {
                        Ok(id) => {
                            self.message = Some(format!(
                                "Saved as the template {id}. It's in Add from template."
                            ));
                            return;
                        }
                        Err(why) => form.error = Some(why),
                    }
                    self.save_template = Some(form);
                }
                Some(SaveAnswer::Cancel) => {}
                None => self.save_template = Some(form),
            }
        }
    }

    /// Makes sure the editor shows the selected preset as it is on disk, unless it
    /// has unsaved edits of its own.
    fn sync_amend(&mut self) {
        let Some(e) = &self.editing else {
            self.amend = None;
            self.amend_source = None;
            return;
        };
        if let Some(view) = self.amend.as_mut().filter(|a| a.preset == e.name) {
            // Even with unsaved edits, which stay.
            view.set_mode(e.saved.mouse_mode);
            view.set_playback(e.saved.speed, e.saved.mouse_correction);
            if view.is_dirty() {
                return;
            }
        }
        // Only reads the disk when something could have changed, as this runs on
        // every frame and recordings can be large.
        let recording_path = self.store.recording_path(&e.name, &e.saved).ok();
        let modified = recording_path
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());
        let source = (e.name.clone(), e.saved.clone(), modified);
        if self.amend.is_some() && self.amend_source.as_ref() == Some(&source) {
            return;
        }
        self.amend_source = Some(source);
        // Recordings are edited as they are; steps and chains as what they play.
        let editable = !e.saved.uses_script() && !e.saved.uses_chain();
        let missing = recording_path.is_none_or(|p| !p.exists());
        let loaded = if editable && missing {
            // A new preset is a blank page to draw on.
            Ok(Recording {
                header: Header::new(false),
                events: Vec::new(),
            })
        } else if editable {
            self.store.load_recording(&e.name, &e.saved)
        } else {
            self.store.load_playable(&e.name, &e.saved)
        };
        match loaded {
            Ok(recording) => {
                let same = self
                    .amend
                    .as_ref()
                    .is_some_and(|a| a.preset == e.name && a.matches(&recording));
                if !same {
                    let mut view =
                        AmendView::new(e.name.clone(), recording, e.saved.mouse_mode, editable);
                    view.pen_speed = self.config.pen_speed;
                    view.show_arrows = self.config.show_arrows;
                    view.show_monitor = self.view_settings.monitor.show;
                    view.set_screens(self.screens());
                    view.set_playback(e.saved.speed, e.saved.mouse_correction);
                    if let Some(start) = self.starts.get(&e.name) {
                        view.set_start(*start);
                    }
                    if std::mem::take(&mut self.press_tool_next) {
                        view.set_tool(Tool::Press);
                    }
                    self.amend = Some(view);
                }
            }
            Err(_) => self.amend = None,
        }
    }

    /// Handles an editor action, from the tab or the overlay's toolbar.
    fn apply_action(&mut self, action: Action) {
        match action {
            Action::Save(recording) => self.save_amendment(&recording),
            Action::ConvertSteps => self.convert_steps(),
            Action::ConvertMath(style) => self.convert_to_math(style),
            Action::Correct(correction) => {
                if let Some(e) = &mut self.editing {
                    e.draft.mouse_correction = correction;
                    self.save_changes();
                }
            }
            Action::OpenPreset(name) => self.ask_first(Next::Open(name)),
        }
    }

    /// Replaces a recording's playback with steps joining its clicks and key
    /// presses.
    fn convert_to_math(&mut self, style: Style) {
        if let Err(why) = self.save_unsaved() {
            self.message = Some(format!(
                "Not converted, as your changes couldn't be saved: {why}"
            ));
            return;
        }
        let Some(e) = &self.editing else {
            return;
        };
        let name = e.name.clone();
        match self.store.convert_to_math(&name, &e.saved, style) {
            Ok((preset, deviation)) => {
                let count = preset.steps.len();
                self.refresh_names();
                self.select(&name);
                self.tab = Tab::Steps;
                self.message = Some(format!(
                    "Converted to {count} steps, within {deviation:.0} counts of the recording. Clear steps to go back to it."
                ));
                follow_app::log_line(&self.store, &format!("{name}: converted to math"));
            }
            Err(err) => self.message = Some(format!("{err:#}")),
        }
    }

    /// Where the whole desktop is, in physical pixels.
    fn screen(&self, ctx: &egui::Context) -> (f64, f64, f64, f64) {
        let ppp = f64::from(ctx.pixels_per_point());
        follow_backend::virtual_screen()
            .or_else(|| Area::around(&self.monitors).map(|a| (a.x, a.y, a.width, a.height)))
            .map(|(x, y, w, h)| (f64::from(x), f64::from(y), f64::from(w), f64::from(h)))
            .or_else(|| {
                ctx.input(|i| i.viewport().monitor_size)
                    .map(|size| (0.0, 0.0, f64::from(size.x) * ppp, f64::from(size.y) * ppp))
            })
            .unwrap_or((0.0, 0.0, 1920.0, 1080.0))
    }

    /// Shows the script over the screen at true size: in a native see-through
    /// window where there's one, and in a transparent egui window elsewhere.
    fn overlay_viewport(&mut self, ctx: &egui::Context, busy: bool) {
        let asking = self.pending.is_some();
        if let Some(view) = &mut self.amend {
            view.set_locked(busy);
            view.set_paused(asking);
        }
        // It's on top of every window, so it would cover a question. It's back, in
        // View, once that's answered.
        if asking && self.overlay == OverlayMode::Edit {
            self.overlay = OverlayMode::View;
        }
        if asking || self.overlay == OverlayMode::Off {
            self.native = None;
            self.native_through = None;
            self.native_frame = None;
            return;
        }
        self.sync_amend();
        if self.amend.is_none() {
            self.overlay = OverlayMode::Off;
            return;
        }
        // A run's clicks must reach what's underneath, not the overlay.
        if busy && self.overlay == OverlayMode::Edit {
            self.overlay = OverlayMode::View;
        }
        if let Some(view) = &mut self.amend {
            view.advance_playback(ctx);
        }
        let screen = self.screen(ctx);
        // A new window each time editing starts: under Wine, a long-lived overlay
        // window can lose its state, and is then shown on solid black.
        if self.overlay == OverlayMode::Edit && self.native_through == Some(true) {
            self.native = None;
            self.native_through = None;
            self.native_frame = None;
        }
        if self.native.is_none() && !self.native_missing {
            let wake = ctx.clone();
            let area = overlay_area(screen);
            match follow_backend::open_overlay(
                (area.0 as i32, area.1 as i32),
                (area.2 as i32, area.3 as i32),
                std::sync::Arc::new(move || wake.request_repaint()),
            ) {
                Some(Ok(native)) => self.native = Some(native),
                Some(Err(e)) => {
                    self.message = Some(format!("The overlay couldn't open: {e:#}"));
                    self.overlay = OverlayMode::Off;
                    return;
                }
                None => self.native_missing = true,
            }
        }
        if self.native.is_some() {
            self.drive_native_overlay(ctx, screen);
        } else {
            self.egui_overlay(ctx, screen);
        }
        if self.overlay != OverlayMode::Off {
            self.overlay_tools_window(ctx, screen);
        }
    }

    fn drive_native_overlay(&mut self, ctx: &egui::Context, screen: (f64, f64, f64, f64)) {
        let edit = self.overlay == OverlayMode::Edit;
        let (Some(native), Some(view)) = (&mut self.native, &mut self.amend) else {
            return;
        };
        if self.native_through != Some(!edit) {
            native.set_click_through(!edit);
            self.native_through = Some(!edit);
        }
        let mut clickable = self.clickable.clone();
        clickable.extend(view.take_on_screen_choice());
        native.set_let_through(&in_screen_pixels(ctx, &clickable));
        let area = overlay_area(screen);
        let window = (area.0, area.1);
        let kind = Surface::Overlay { px_per_unit: 1.0 };
        let mut close = false;
        for event in native.events() {
            let pointer = match event {
                OverlayEvent::Press { x, y } => self.native_pointer.press(Pos2::new(x, y)),
                OverlayEvent::Move { x, y, shift } => {
                    self.native_pointer.moved(Pos2::new(x, y), shift)
                }
                OverlayEvent::Release { x, y } => self.native_pointer.release(Pos2::new(x, y)),
                OverlayEvent::Undo => {
                    view.undo();
                    Pointer::default()
                }
                OverlayEvent::Escape => {
                    close = true;
                    Pointer::default()
                }
            };
            if edit {
                // Afresh for each event, as drawing or dragging can move the origin.
                let surface = view.overlay_view(window, screen, 1.0);
                view.pointer_input(&pointer, &surface, kind);
            }
        }
        if close {
            self.overlay = OverlayMode::Off;
        }
        let surface = view.overlay_view(window, screen, 1.0);
        let scene = view.scene(&surface);
        let opacity = self.config.overlay_opacity;
        let state = (scene, edit, opacity);
        if self.native_frame.as_ref() == Some(&state) {
            return;
        }
        // A frame of the whole desktop is large, so changes are drawn at a steady
        // rate, with a repaint booked for anything still waiting.
        let gap = Duration::from_millis(1000 / OVERLAY_FPS);
        if self.native_drawn_at.is_some_and(|at| at.elapsed() < gap) {
            ctx.request_repaint_after(gap);
            return;
        }
        let (width, height) = native.size();
        let image = state.0.rasterize(width, height, opacity);
        native.show_frame(&image);
        self.native_frame = Some(state);
        self.native_drawn_at = Some(Instant::now());
    }

    /// The overlay as an egui window, for systems where OpenGL transparency works.
    fn egui_overlay(&mut self, ctx: &egui::Context, screen: (f64, f64, f64, f64)) {
        let ppp = f64::from(ctx.pixels_per_point());
        let edit = self.overlay == OverlayMode::Edit;
        let area = overlay_area(screen);
        let builder = egui::ViewportBuilder::default()
            .with_title("follow-me overlay")
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_position([(area.0 / ppp) as f32, (area.1 / ppp) as f32])
            .with_inner_size([(area.2 / ppp) as f32, (area.3 / ppp) as f32])
            .with_mouse_passthrough(!edit);
        let mut closed = false;
        let mut unsupported = false;
        let opacity = self.config.overlay_opacity;
        let amend = &mut self.amend;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("follow-me-overlay"),
            builder,
            |ctx, class| {
                if class == egui::ViewportClass::Embedded {
                    unsupported = true;
                    return;
                }
                if ctx.input(|i| {
                    i.viewport().close_requested() || edit && i.key_pressed(egui::Key::Escape)
                }) {
                    closed = true;
                }
                let Some(view) = amend.as_mut() else {
                    return;
                };
                let pixels = f64::from(ctx.pixels_per_point());
                let inner = ctx
                    .input(|i| i.viewport().inner_rect)
                    .map_or(Pos2::ZERO, |r| r.min);
                let window = (f64::from(inner.x) * pixels, f64::from(inner.y) * pixels);
                let surface = view.overlay_view(window, screen, pixels);
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let rect = ui.max_rect();
                        let sense = if edit {
                            Sense::click_and_drag()
                        } else {
                            Sense::hover()
                        };
                        let response = ui.allocate_rect(rect, sense);
                        if edit {
                            view.pointer_input(
                                &Pointer::from_response_for_overlay(&response),
                                &surface,
                                Surface::Overlay {
                                    px_per_unit: pixels as f32,
                                },
                            );
                        }
                        let surface = view.overlay_view(window, screen, pixels);
                        view.scene(&surface).paint(ui.painter(), opacity);
                        view.hover_cursor(ui);
                    });
            },
        );
        if closed {
            self.overlay = OverlayMode::Off;
        }
        if unsupported {
            self.overlay = OverlayMode::Off;
            self.message = Some("This system can't open an overlay window.".into());
        }
    }

    /// A small always-on-top window with the tools, above the overlay.
    fn overlay_tools_window(&mut self, ctx: &egui::Context, screen: (f64, f64, f64, f64)) {
        let ppp = f64::from(ctx.pixels_per_point());
        let builder = egui::ViewportBuilder::default()
            .with_title(follow_backend::OVERLAY_TOOLS_TITLE)
            // One window for the whole overlay session, hidden in View. Creating a
            // new one on each switch to Edit could knock the overlay out of its
            // window state, which showed it on black under Wine.
            .with_visible(self.overlay == OverlayMode::Edit)
            .with_always_on_top()
            .with_resizable(false)
            .with_minimize_button(false)
            .with_position([
                ((screen.0 + screen.2 / 2.0) / ppp) as f32 - 240.0,
                (screen.1 / ppp) as f32 + 30.0,
            ])
            .with_inner_size([480.0, 210.0]);
        let mut action = None;
        let mut mode = self.overlay;
        let mut opacity = self.config.overlay_opacity;
        let amend = &mut self.amend;
        ctx.show_viewport_immediate(tools_viewport(), builder, |ctx, _| {
            if mode != OverlayMode::Edit {
                return;
            }
            // Minimised counts as closed, as some desktops offer it regardless.
            // Edit takes the mouse, so without this window there'd be no way out.
            let left = ctx.input(|i| {
                i.viewport().close_requested()
                    || i.viewport().minimized == Some(true)
                    || i.key_pressed(egui::Key::Escape)
            });
            if left {
                mode = OverlayMode::Off;
            }
            egui::CentralPanel::default()
                .frame(theme::filled_panel(ctx))
                .show(ctx, |ui| {
                    if let Some(view) = amend.as_mut() {
                        let note = if view.is_fixed() {
                            ""
                        } else {
                            "Drag empty space to move the drawing to where it'll start."
                        };
                        action = view.overlay_tools(ui, &mut mode, &mut opacity, note);
                    }
                });
        });
        if mode != self.overlay {
            self.overlay = mode;
            // The tools window may be all that's redrawing, and the overlay only
            // goes when the main window does.
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        self.keep_view_choices();
        if opacity != self.config.overlay_opacity {
            self.config.overlay_opacity = opacity;
            self.save_config();
        }
        if let Some(action) = action {
            self.apply_action(action);
        }
    }

    fn amend_tab(&mut self, ui: &mut egui::Ui) {
        self.sync_amend();
        let Some(e) = &self.editing else {
            return;
        };
        let parts: Vec<String> = e.saved.chain.iter().map(|i| i.preset.clone()).collect();
        let error = e.preview_error.clone();
        let is_chain = !parts.is_empty();
        let asking = self.pending.is_some();
        let Some(view) = &mut self.amend else {
            ui.colored_label(RED, error.unwrap_or_else(|| "This can't be shown.".into()));
            return;
        };
        view.set_paused(asking);
        let mut action = None;
        if is_chain {
            action = view.chain_links(ui, &parts);
        }
        view.keys_elsewhere = self.manager.focused;
        if let Some(a) = view.ui(ui, is_chain, &mut self.overlay) {
            action = Some(a);
        }
        self.keep_view_choices();
        if let Some(action) = action {
            self.apply_action(action);
        }
    }

    fn save_amendment(&mut self, recording: &Recording) {
        if let Err(why) = self.write_amendment(recording) {
            self.message = Some(why);
        }
    }

    /// Saves unsaved edits, if there are any. Whatever needed them saved mustn't
    /// carry on if this fails.
    fn save_unsaved(&mut self) -> Result<(), String> {
        self.save_changes();
        if let Some(why) = self.editing.as_ref().and_then(|e| e.error.clone()) {
            return Err(why);
        }
        let unsaved = self.amend.as_ref().filter(|a| a.is_dirty());
        match unsaved.map(|a| a.current().clone()) {
            Some(recording) => self.write_amendment(&recording),
            None => Ok(()),
        }
    }

    fn write_amendment(&mut self, recording: &Recording) -> Result<(), String> {
        let Some(e) = &mut self.editing else {
            return Err("no preset is open".into());
        };
        self.store
            .amend_recording(&e.name, &e.saved, recording)
            .map_err(|err| format!("{err:#}"))?;
        if let Some(view) = &mut self.amend {
            view.mark_saved();
        }
        Self::refresh_preview(&self.store, e);
        let name = e.name.clone();
        follow_app::log_line(&self.store, &format!("{name}: saved"));
        self.refresh_names();
        Ok(())
    }

    /// The hotkey records without asking, as it works from any window. So if that
    /// replaced what was being edited, the edits move into Undo.
    fn recording_finished(&mut self, name: &str) {
        let (Some(e), Some(view)) = (&self.editing, &mut self.amend) else {
            return;
        };
        if e.name != name || !view.is_dirty() {
            return;
        }
        let Ok(recording) = self.store.load_recording(name, &e.saved) else {
            return;
        };
        // A cancelled recording leaves the file as it was.
        if view.matches(&recording) {
            return;
        }
        view.take_new_recording(recording, e.saved.mouse_mode);
        self.pending = None;
        self.unsaved_error = None;
        self.message =
            Some("Showing the new recording. Undo brings back your unsaved changes.".into());
    }

    fn convert_steps(&mut self) {
        if let Err(why) = self.save_unsaved() {
            self.message = Some(format!(
                "Not converted, as your changes couldn't be saved: {why}"
            ));
            return;
        }
        let Some(e) = &self.editing else {
            return;
        };
        let name = e.name.clone();
        match self.store.convert_steps(&name, &e.saved) {
            Ok(_) => {
                self.select(&name);
                self.refresh_names();
                follow_app::log_line(
                    &self.store,
                    &format!("{name}: steps converted to a drawing"),
                );
            }
            Err(err) => self.message = Some(format!("{err:#}")),
        }
    }

    fn create_from_image(&mut self) {
        let Some(form) = &self.image_form else {
            return;
        };
        let name = form.name.trim().to_string();
        let options = TraceOptions {
            speed: form.speed,
            press: form.press,
            placement: if form.screen_position {
                Placement::Screen {
                    x: form.offset.0,
                    y: form.offset.1,
                }
            } else {
                Placement::FromCursor
            },
        };
        let result = std::fs::read(form.path.trim())
            .with_context(|| format!("reading {}", form.path.trim()))
            .and_then(|png| {
                self.store
                    .import_image(&name, &png, &options, follow_backend::supports_absolute())
            });
        match result {
            Ok(_) => {
                follow_app::log_line(&self.store, &format!("{name}: made from an image"));
                self.image_form = None;
                self.refresh_names();
                self.press_tool_next = true;
                self.select(&name);
                self.tab = Tab::Editor;
            }
            Err(e) => {
                if let Some(form) = &mut self.image_form {
                    form.error = Some(format!("{e:#}"));
                }
            }
        }
    }

    fn image_window(&mut self, ctx: &egui::Context) {
        let Some(form) = &mut self.image_form else {
            return;
        };
        let mut create = false;
        let mut cancel = false;
        egui::Window::new("Make a script from an image")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.weak("Use a PNG with a transparent background. The mouse follows whatever is drawn on it, as one line down the middle of each stroke.");
                ui.add_space(6.0);
                egui::Grid::new("image-form").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                    ui.label("Image");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut form.path).desired_width(300.0).hint_text("path to a .png"));
                        if ui.button("Browse…").clicked() {
                            if let Some(path) = rfd::FileDialog::new().add_filter("PNG image", &["png"]).pick_file() {
                                form.path = path.display().to_string();
                                if form.name.is_empty() {
                                    form.name = name_from_path(&form.path);
                                }
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Preset name");
                    ui.text_edit_singleline(&mut form.name);
                    ui.end_row();
                    ui.label("Speed");
                    ui.add(egui::DragValue::new(&mut form.speed).range(1.0..=100_000.0).speed(10.0).suffix(" px/s"));
                    ui.end_row();
                    ui.label("While following a line, hold");
                    egui::ComboBox::from_id_salt("image-press")
                        .selected_text(match form.press {
                            None => "Nothing",
                            Some(MouseButton::Left) => "Left mouse button",
                            Some(_) => "Right mouse button",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut form.press, None, "Nothing");
                            ui.selectable_value(&mut form.press, Some(MouseButton::Left), "Left mouse button");
                            ui.selectable_value(&mut form.press, Some(MouseButton::Right), "Right mouse button");
                        });
                    ui.end_row();
                    ui.label("Placement");
                    ui.vertical(|ui| {
                        ui.radio_value(&mut form.screen_position, false, "From the cursor: starts wherever the mouse is (games)");
                        ui.radio_value(&mut form.screen_position, true, "Screen position: image pixels are screen pixels");
                        if form.screen_position {
                            ui.horizontal(|ui| {
                                ui.label("Image's top-left corner is at");
                                ui.add(egui::DragValue::new(&mut form.offset.0).prefix("x "));
                                ui.add(egui::DragValue::new(&mut form.offset.1).prefix("y "));
                            });
                        }
                    });
                    ui.end_row();
                });
                if !form.screen_position && form.speed > follow_core::trace::SAFE_RELATIVE_SPEED {
                    ui.colored_label(AMBER, "Above 600 px/s, Windows may accelerate movement, and the shape can come out larger than drawn.");
                }
                if let Some(error) = &form.error {
                    ui.colored_label(RED, error);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let ready = !form.path.trim().is_empty() && !form.name.trim().is_empty();
                    if ui.add_enabled(ready, egui::Button::new("Create script")).clicked() {
                        create = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if cancel {
            self.image_form = None;
        }
        if create {
            self.ask_first(Next::FromImage);
        }
    }

    fn save_config(&mut self) {
        if let Err(e) = self.store.save_config(&self.config) {
            self.settings_error = Some(format!("{e:#}"));
        }
    }

    /// Remembers the Arrows box, from the editor or the overlay's toolbar.
    fn keep_view_choices(&mut self) {
        let Some(view) = &self.amend else {
            return;
        };
        let (arrows, monitor) = (view.show_arrows, view.show_monitor);
        if self.starts.get(&view.preset) != Some(&view.start()) {
            self.starts.insert(view.preset.clone(), view.start());
        }
        if arrows != self.config.show_arrows {
            self.config.show_arrows = arrows;
            self.save_config();
        }
        if monitor != self.view_settings.monitor.show {
            self.view_settings.monitor.show = monitor;
            self.monitor_draft.show = monitor;
            self.save_view_settings();
        }
    }

    fn save_view_settings(&mut self) {
        if let Err(e) = self.store.save_view_settings(&self.view_settings) {
            self.message = Some(format!("The monitor setting wasn't saved: {e:#}"));
        }
    }

    fn check_monitors(&mut self, ctx: &egui::Context) {
        if self
            .monitors_checked
            .is_some_and(|at| at.elapsed() < MONITORS_EVERY)
        {
            return;
        }
        self.monitors_checked = Some(Instant::now());
        self.monitors = follow_backend::monitors();
        let ppp = ctx.pixels_per_point();
        self.monitor_size = ctx
            .input(|i| i.viewport().monitor_size)
            .filter(|size| size.x > 0.0 && size.y > 0.0)
            .map(|size| ((size.x * ppp).round() as i32, (size.y * ppp).round() as i32));
        let screens = self.screens();
        if let Some(view) = &mut self.amend {
            view.set_screens(screens);
        }
    }

    fn screens(&self) -> Screens {
        self.view_settings
            .monitor
            .screens(&self.monitors, self.monitor_size)
    }

    fn hotkey_row(
        &mut self,
        ui: &mut egui::Ui,
        slot: HotkeySlot,
        label: &str,
        tip: &str,
        key: Key,
    ) {
        ui.label(label).on_hover_text(tip);
        if self.listening == Some(slot) {
            ui.horizontal(|ui| {
                ui.colored_label(AMBER, "Press a key…");
                if ui.small_button("Cancel").clicked() {
                    self.listening = None;
                    self.worker.send(Command::StopListening);
                }
            });
        } else if ui
            .add_sized([110.0, 24.0], egui::Button::new(key.to_string()))
            .on_hover_text("Click, then press the new key")
            .clicked()
        {
            self.listening = Some(slot);
            self.settings_error = None;
            self.worker.send(Command::ListenForKey);
        }
        ui.end_row();
    }

    /// Applies the key chosen for a hotkey, once it's been pressed.
    fn take_heard_key(&mut self) {
        let heard = self.worker.shared.lock().unwrap().heard_key.take();
        let Some(key) = heard else {
            return;
        };
        let Some(slot) = self.listening.take() else {
            return;
        };
        let mut h = self.hotkeys;
        match slot {
            HotkeySlot::Record => h.record = key,
            HotkeySlot::PlayPause => h.play_pause = key,
            HotkeySlot::Overlay => h.overlay = key,
            HotkeySlot::Panic => h.panic = key,
        }
        self.set_hotkeys(h);
    }

    fn set_hotkeys(&mut self, hotkeys: Hotkeys) {
        let new = [
            hotkeys.record,
            hotkeys.play_pause,
            hotkeys.overlay,
            hotkeys.panic,
        ];
        if let Some(key) = new
            .into_iter()
            .find(|k| !self.hotkeys.contains(*k) && follow_core::hotkey::is_typing_key(*k))
        {
            self.settings_error = Some(format!(
                "{key} is for typing, so it can't be a hotkey: it would act in every window. Try an F key."
            ));
            return;
        }
        if let Ok((hub, _)) = self.store.hub() {
            let new = [
                hotkeys.record,
                hotkeys.play_pause,
                hotkeys.overlay,
                hotkeys.panic,
            ];
            for key in new.into_iter().filter(|k| !self.hotkeys.contains(*k)) {
                if let Some(m) = hub.uses_key(key) {
                    self.settings_error =
                        Some(format!("{key} is used by the hub, for {}.", m.preset));
                    return;
                }
            }
        }
        match self.config.set_hotkeys(hotkeys) {
            Ok(()) => {
                self.hotkeys = hotkeys;
                self.worker.send(Command::SetHotkeys(hotkeys));
                self.settings_error = None;
                self.save_config();
            }
            Err(_) => {
                self.settings_error = Some("That key is already used by another hotkey.".into());
            }
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context, shared: &Shared) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        let hotkeys = self.hotkeys;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(470.0)
            .vscroll(true)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                section(ui, "Hotkeys");
                ui.weak("These work from any window.");
                ui.add_space(4.0);
                egui::Grid::new("hotkeys").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    self.hotkey_row(ui, HotkeySlot::Record, "Record", "Start or stop recording", hotkeys.record);
                    self.hotkey_row(ui, HotkeySlot::PlayPause, "Play and pause", "Start the selected preset, or pause and resume it", hotkeys.play_pause);
                    self.hotkey_row(ui, HotkeySlot::Overlay, "On-screen overlay", "Step through off, view and edit", hotkeys.overlay);
                    self.hotkey_row(ui, HotkeySlot::Panic, "Panic stop", "Stops everything, straight away", hotkeys.panic);
                });
                ui.horizontal(|ui| {
                    if ui.button("Reset hotkeys").clicked() {
                        self.set_hotkeys(Hotkeys::default());
                    }
                    if let Some(error) = &self.settings_error {
                        ui.colored_label(RED, error);
                    }
                });
                ui.add_space(4.0);
                ui.separator();

                section(ui, "Timers");
                ui.weak("Time to get to the right window before things start.");
                ui.add_space(4.0);
                let mut changed = false;
                egui::Grid::new("timers").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    ui.label("Before recording");
                    changed |= ui
                        .add(egui::DragValue::new(&mut self.config.timers.record_countdown_secs).range(0..=600).suffix(" s"))
                        .on_hover_text("Pressing the record hotkey again during the countdown starts straight away")
                        .changed();
                    ui.end_row();
                    ui.label("Before playing");
                    changed |= ui
                        .add(egui::DragValue::new(&mut self.config.timers.play_countdown_secs).range(0..=600).suffix(" s"))
                        .on_hover_text("For new presets. Each preset can then have its own, in its Playback tab.")
                        .changed();
                    if ui
                        .button("Apply to all presets")
                        .on_hover_text("Gives every existing preset this countdown")
                        .clicked()
                    {
                        self.apply_play_countdown();
                    }
                    ui.end_row();
                });
                if changed {
                    self.worker.send(Command::SetRecordCountdown(Duration::from_secs(
                        self.config.timers.record_countdown_secs,
                    )));
                    self.save_config();
                }
                ui.add_space(4.0);
                ui.separator();

                section(ui, "Appearance");
                let before = (self.config.theme, self.config.overlay_opacity, self.config.pen_speed, self.config.show_arrows);
                ui.horizontal(|ui| {
                    ui.label("Theme");
                    ui.selectable_value(&mut self.config.theme, Theme::System, "System");
                    ui.selectable_value(&mut self.config.theme, Theme::Light, "Light");
                    ui.selectable_value(&mut self.config.theme, Theme::Dark, "Dark");
                });
                ui.horizontal(|ui| {
                    ui.label("Overlay opacity");
                    ui.add(egui::Slider::new(&mut self.config.overlay_opacity, 0.1..=1.0).show_value(false));
                });
                ui.horizontal(|ui| {
                    ui.label("Pen speed");
                    ui.add(egui::DragValue::new(&mut self.config.pen_speed).range(10.0..=100_000.0).speed(10.0).suffix(" px/s"))
                        .on_hover_text("How fast lines drawn in the editor play. Above about 600, Windows may accelerate them.");
                });
                ui.checkbox(&mut self.config.show_arrows, "Arrows on paths")
                    .on_hover_text("Shows which way the mouse moves, in the editor, overlay and previews");
                if before != (self.config.theme, self.config.overlay_opacity, self.config.pen_speed, self.config.show_arrows) {
                    theme::apply(ctx, self.config.theme);
                    if let Some(view) = &mut self.amend {
                        view.pen_speed = self.config.pen_speed;
                        view.show_arrows = self.config.show_arrows;
                    }
                    self.save_config();
                }
                ui.add_space(4.0);
                ui.separator();

                section(ui, "Monitor");
                ui.weak("Drawn in the Editor and on the overlay, to show where a script fits.");
                if monitor::settings_ui(ui, &mut self.monitor_draft, &self.monitors)
                    && self.monitor_draft.validate().is_ok()
                {
                    self.view_settings.monitor = self.monitor_draft.clone();
                    self.save_view_settings();
                    let screens = self.screens();
                    if let Some(view) = &mut self.amend {
                        view.set_screens(screens);
                    }
                }
                ui.add_space(4.0);
                ui.separator();

                section(ui, "Schedules");
                if ui
                    .checkbox(&mut self.run_schedules, "Run presets' schedules while this window is open")
                    .on_hover_text("Don't also run `follow-me daemon`, or each would run them.")
                    .changed()
                {
                    self.worker.send(Command::SetSchedules(self.run_schedules));
                }
                for line in &shared.schedule_summary {
                    ui.weak(line);
                }
            });
        if !open {
            self.settings_open = false;
            if self.listening.take().is_some() {
                self.worker.send(Command::StopListening);
            }
        }
    }

    fn apply_play_countdown(&mut self) {
        let secs = self.config.timers.play_countdown_secs;
        let names: Vec<String> = self.names.iter().map(|(n, _)| n.clone()).collect();
        for name in names {
            let Ok(mut preset) = self.store.load(&name) else {
                continue;
            };
            preset.start_delay_secs = secs;
            if let Err(e) = self.store.save(&name, &preset) {
                self.settings_error = Some(format!("{name}: {e:#}"));
            }
        }
        let Some(e) = &mut self.editing else {
            return;
        };
        // Not reloaded, which would drop unsaved edits.
        if let Ok(saved) = self.store.load(&e.name) {
            e.draft.start_delay_secs = saved.start_delay_secs;
            e.saved = saved;
        }
    }

    fn windows(&mut self, ctx: &egui::Context, shared: &Shared) {
        self.settings_window(ctx, shared);
        let names: Vec<String> = self.names.iter().map(|(n, _)| n.clone()).collect();
        let selected = self.editing.as_ref().map(|e| e.name.clone());
        self.hub_view.show(
            ctx,
            &self.store,
            crate::hub_view::Presets {
                names: &names,
                selected: selected.as_deref(),
            },
            &self.hotkeys,
            shared,
            &self.worker,
        );
        if let Some(group) = self.confirm_delete.clone() {
            if self.delete_users.as_ref().is_none_or(|(g, _)| *g != group) {
                let users = self
                    .names
                    .iter()
                    .map(|(n, _)| n)
                    .filter(|n| !group.contains(n))
                    .filter(|n| {
                        self.store
                            .load(n)
                            .is_ok_and(|p| p.chain.iter().any(|c| group.contains(&c.preset)))
                    })
                    .cloned()
                    .collect();
                self.delete_users = Some((group.clone(), users));
            }
            let users = self
                .delete_users
                .as_ref()
                .map(|(_, u)| u.clone())
                .unwrap_or_default();
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.confirm_delete = None;
            }
            egui::Window::new(if group.len() == 1 {
                "Delete preset?"
            } else {
                "Delete presets?"
            })
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let names = group.join("\", \"");
                ui.label(format!(
                    "Delete \"{names}\" and everything in it? This can't be undone."
                ));
                if !users.is_empty() {
                    ui.colored_label(
                        AMBER,
                        format!(
                            "Used in the chain{} \"{}\", which won't play without it.",
                            if users.len() == 1 { "" } else { "s" },
                            users.join("\", \"")
                        ),
                    );
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Delete").color(Color32::WHITE))
                                .fill(RED),
                        )
                        .clicked()
                    {
                        let mut removed = Vec::new();
                        for name in &group {
                            match self.store.remove(name) {
                                Ok(()) => removed.push(name.clone()),
                                Err(e) => self.message = Some(format!("{e:#}")),
                            }
                        }
                        if self
                            .editing
                            .as_ref()
                            .is_some_and(|e| removed.contains(&e.name))
                        {
                            self.editing = None;
                            self.amend = None;
                            self.amend_source = None;
                            self.overlay = OverlayMode::Off;
                            self.worker.send(Command::SetActive(None));
                        }
                        self.selection.clear();
                        self.refresh_names();
                        self.confirm_delete = None;
                    }
                    if ui.button("Keep").clicked() {
                        self.confirm_delete = None;
                    }
                });
            });
        }
        self.unsaved_question(ctx);
        if let Some(checks) = self.doctor.clone() {
            let mut open = true;
            egui::Window::new("Setup check")
                .open(&mut open)
                .show(ctx, |ui| {
                    for c in &checks {
                        let colour = match c.status {
                            follow_backend::CheckStatus::Ok => GREEN,
                            follow_backend::CheckStatus::Warn => AMBER,
                            follow_backend::CheckStatus::Fail => RED,
                        };
                        ui.colored_label(colour, &c.name);
                        let mut detail = c.detail.as_str();
                        ui.add(
                            egui::TextEdit::multiline(&mut detail)
                                .desired_width(560.0)
                                .font(egui::TextStyle::Monospace),
                        );
                    }
                });
            if !open {
                self.doctor = None;
            }
        }
    }

    /// Keyboard shortcuts for the preset list, as in a file explorer.
    fn unsaved_question(&mut self, ctx: &egui::Context) {
        let Some(next) = &self.pending else {
            return;
        };
        let name = self.editing.as_ref().map_or("", |e| e.name.as_str());
        let question = match next {
            Next::Close => format!("Save your changes to \"{name}\" before closing?"),
            _ => format!("Save your changes to \"{name}\" first?"),
        };
        let mut answer = None;
        egui::Modal::new(egui::Id::new("unsaved-changes"))
            .frame(egui::Frame::window(&ctx.style()))
            .show(ctx, |ui| {
                ui.set_max_width(300.0);
                ui.heading("Unsaved changes");
                ui.add_space(6.0);
                ui.label(question);
                if let Some(why) = &self.unsaved_error {
                    ui.colored_label(RED, format!("Couldn't save, so nothing was lost: {why}"));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if primary(ui, true, "Save").clicked() {
                        answer = Some(Answer::Save);
                    }
                    if ui.button("Don't save").clicked() {
                        answer = Some(Answer::DontSave);
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(Answer::Cancel);
                    }
                });
            });
        if let Some(answer) = answer {
            self.answer(answer, ctx);
        }
    }

    fn global_shortcuts(&mut self, ctx: &egui::Context, busy: bool) {
        // A question has to be answered first. Ctrl+N would lose what it's asking about.
        if busy || self.pending.is_some() {
            return;
        }
        let new = ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::N,
            ))
        });
        if new {
            self.ask_first(Next::New);
        }
        let comma = ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::Comma,
            ))
        });
        if comma {
            self.settings_open = true;
        }
        let hub = ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::H,
            ))
        });
        if hub && !self.hub_view.is_listening() {
            self.hub_view.toggle(&self.store, &self.worker);
        }
        if ctx.wants_keyboard_input()
            || self.listening.is_some()
            || self.hub_view.is_listening()
            || self.manager.focused
        {
            return;
        }
        // Edit takes the mouse, so Esc leaves it from here too.
        if self.overlay == OverlayMode::Edit && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.overlay = OverlayMode::Off;
        }
        let (rename, delete) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::F2),
                i.key_pressed(egui::Key::Delete),
            )
        });
        if rename {
            if let Some(name) = self.editing.as_ref().map(|e| e.name.clone()) {
                self.start_rename(&name);
            }
        }
        // Elsewhere Del would be meant for what's being edited there.
        if delete && self.list_focused && !self.selection.is_empty() {
            self.confirm_delete = Some(self.selection.clone());
        }
    }
}

/// Where the overlay window goes: the desktop, less one pixel on each edge. A
/// window that exactly covers a monitor gets treated as full screen, which turned
/// this one black behind its lines.
fn overlay_area(screen: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    (
        screen.0 + 1.0,
        screen.1 + 1.0,
        screen.2 - 2.0,
        screen.3 - 2.0,
    )
}

/// Parts of the main window, as the desktop's pixels.
fn in_screen_pixels(ctx: &egui::Context, rects: &[egui::Rect]) -> Vec<(i32, i32, i32, i32)> {
    let Some(window) = ctx.input(|i| i.viewport().inner_rect) else {
        return Vec::new();
    };
    let scale = ctx.pixels_per_point();
    rects
        .iter()
        .map(|rect| {
            let r = rect.translate(window.min.to_vec2()) * scale;
            (
                r.left().floor() as i32,
                r.top().floor() as i32,
                r.right().ceil() as i32,
                r.bottom().ceil() as i32,
            )
        })
        .collect()
}

fn tools_viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("follow-me-tools")
}

fn status_text(activity: &Activity, hotkeys: &Hotkeys) -> (String, Color32) {
    match activity {
        Activity::Idle => ("Ready".into(), GREEN),
        Activity::RecordCountdown { name, seconds } => (
            format!("Recording {name} in {seconds}… switch to your window"),
            AMBER,
        ),
        Activity::Recording { name, events } => (
            format!(
                "● Recording {name}: {events} events. {} saves, {} cancels",
                hotkeys.record, hotkeys.panic
            ),
            RED,
        ),
        Activity::Running { name, status } => {
            if status.countdown > 0 {
                (
                    format!(
                        "{name} starts in {}… switch to your window",
                        status.countdown
                    ),
                    AMBER,
                )
            } else if status.paused_by_input {
                (
                    format!("{name} paused by your input, after {} loops", status.loops),
                    AMBER,
                )
            } else if status.paused {
                (
                    format!("{name} paused, after {} loops", status.loops),
                    AMBER,
                )
            } else {
                (
                    format!("{name} playing, {} loops done", status.loops),
                    GREEN,
                )
            }
        }
    }
}

fn combo<T: PartialEq + Copy>(ui: &mut egui::Ui, id: &str, value: &mut T, options: &[(T, &str)]) {
    let current = options
        .iter()
        .find(|(o, _)| o == value)
        .map_or("", |(_, label)| label);
    egui::ComboBox::from_id_salt(id)
        .selected_text(current)
        .width(300.0)
        .show_ui(ui, |ui| {
            for (option, label) in options {
                ui.selectable_value(value, *option, *label);
            }
        });
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).strong());
    ui.add_space(2.0);
}

fn playback_ui(ui: &mut egui::Ui, e: &mut Editing) {
    let p = &mut e.draft;
    ui.label(if p.uses_chain() {
        "Plays its chain, using these repeat and input settings. Each part keeps its own speed."
    } else if p.uses_script() {
        "Plays its math steps. Any recording is kept, but isn't used."
    } else {
        "Plays its recording."
    });

    section(ui, "Playback");
    egui::Grid::new("playback")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Speed");
            ui.add(
                egui::DragValue::new(&mut p.speed)
                    .speed(0.05)
                    .range(0.05..=20.0)
                    .suffix("×"),
            );
            ui.end_row();
            ui.label("Countdown before starting");
            ui.add(
                egui::DragValue::new(&mut p.start_delay_secs)
                    .range(0..=600)
                    .suffix(" s"),
            );
            ui.end_row();
            if !p.uses_script() {
                ui.label("Mouse");
                combo(
                    ui,
                    "mouse-mode",
                    &mut p.mouse_mode,
                    &[
                        (MouseMode::Relative, "Relative (games)"),
                        (MouseMode::Absolute, "Absolute (fixed screen positions)"),
                    ],
                );
                ui.end_row();
                ui.label("Mouse correction");
                combo(
                    ui,
                    "correction",
                    &mut p.mouse_correction,
                    &[
                        (MouseCorrection::None, "None (play as recorded)"),
                        (
                            MouseCorrection::CloseLoop,
                            "Cancel drift (end each loop where it began)",
                        ),
                        (MouseCorrection::Remove, "Remove mouse movement"),
                    ],
                );
                ui.end_row();
            }
        });

    section(ui, "Repeat");
    ui.horizontal(|ui| {
        ui.radio_value(&mut p.repeat.mode, RepeatMode::Count, "Times");
        ui.radio_value(&mut p.repeat.mode, RepeatMode::Duration, "For a duration");
        ui.radio_value(
            &mut p.repeat.mode,
            RepeatMode::Forever,
            "Until the runtime limit",
        );
        ui.radio_value(&mut p.repeat.mode, RepeatMode::Endless, "Endless");
    });
    egui::Grid::new("repeat")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            match p.repeat.mode {
                RepeatMode::Count => {
                    ui.label("Loops");
                    ui.add(egui::DragValue::new(&mut p.repeat.count).range(1..=u32::MAX as u64));
                    ui.end_row();
                }
                RepeatMode::Duration => {
                    ui.label("Duration");
                    let text = p.repeat.duration.get_or_insert_with(|| "30m".to_string());
                    ui.add(egui::TextEdit::singleline(text).desired_width(90.0));
                    ui.end_row();
                }
                _ => {}
            }
            ui.label("Gap between loops");
            ui.add(
                egui::DragValue::new(&mut p.repeat.gap_ms)
                    .range(0..=3_600_000)
                    .suffix(" ms"),
            );
            ui.end_row();
            ui.label("Runtime limit");
            if p.repeat.mode == RepeatMode::Endless {
                ui.weak("none: runs until you stop it");
            } else {
                ui.add(egui::TextEdit::singleline(&mut p.safety.max_runtime).desired_width(90.0))
                    .on_hover_text("A duration such as 2h, or off");
            }
            ui.end_row();
        });
    if p.repeat.mode == RepeatMode::Endless {
        ui.colored_label(
            AMBER,
            "Replay can't see the screen, so an endless run won't notice if something goes wrong.",
        );
    }

    section(ui, "When you touch your keyboard or mouse");
    combo(
        ui,
        "on-input",
        &mut p.safety.on_user_input,
        &[
            (OnUserInput::Abort, "Stop the run"),
            (OnUserInput::Pause, "Pause where it is"),
            (
                OnUserInput::Ignore,
                "Ignore everything except the panic hotkey",
            ),
        ],
    );
    if p.safety.on_user_input == OnUserInput::Pause {
        ui.horizontal(|ui| {
            ui.radio_value(
                &mut p.safety.resume,
                Resume::Rest,
                "Rest until I press the pause hotkey",
            );
            ui.radio_value(
                &mut p.safety.resume,
                Resume::Continue,
                "Continue when I stop, after",
            );
            ui.add_enabled(
                p.safety.resume == Resume::Continue,
                egui::TextEdit::singleline(&mut p.safety.resume_after).desired_width(60.0),
            );
        });
        ui.checkbox(&mut p.safety.reverse_input, "Auto reversal: undo my mouse movement when it resumes")
            .on_hover_text("Moves the mouse back by what you moved it, so the script carries on with its original aim. It can't undo anything else you did, such as walking.");
        ui.weak("It lets go of everything while paused, then presses held keys again and carries on from the same point in the script.");
    }
    if p.safety.on_user_input == OnUserInput::Ignore {
        ui.weak("Your keyboard, mouse and the pause hotkey have no effect during a run.");
    }

    section(ui, "Vary");
    ui.weak("Small random changes around the base values, on every loop. They never add up: times stay on schedule, and the mouse ends each loop exactly where it would have.");
    egui::Grid::new("vary")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Timing ±");
            ui.add(
                egui::DragValue::new(&mut p.vary.timing_ms)
                    .range(0..=1000)
                    .suffix(" ms"),
            );
            ui.end_row();
            ui.label("Mouse ±");
            ui.add(
                egui::DragValue::new(&mut p.vary.mouse)
                    .range(0..=100)
                    .suffix(" counts"),
            );
            ui.end_row();
        });

    section(ui, "Schedule");
    let mut scheduled = p.schedule.is_some();
    if ui.checkbox(&mut scheduled, "Run on a schedule").changed() {
        p.schedule = scheduled.then(|| ScheduleConfig {
            cron: "0 9 * * 1-5".into(),
            on_missed: OnMissed::Skip,
            on_locked: OnLocked::Skip,
        });
    }
    if let Some(s) = &mut p.schedule {
        egui::Grid::new("schedule")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label("Cron");
                ui.add(egui::TextEdit::singleline(&mut s.cron).desired_width(140.0))
                    .on_hover_text(
                        "minute hour day month weekday. 0 9 * * 1-5 is 09:00, Monday to Friday",
                    );
                ui.end_row();
                ui.label("If a run was missed");
                combo(
                    ui,
                    "missed",
                    &mut s.on_missed,
                    &[
                        (OnMissed::Skip, "Skip it"),
                        (OnMissed::RunOnce, "Run once when possible"),
                    ],
                );
                ui.end_row();
                ui.label("If the screen is locked");
                combo(
                    ui,
                    "locked",
                    &mut s.on_locked,
                    &[
                        (OnLocked::Skip, "Skip it"),
                        (OnLocked::Wait, "Wait until it's unlocked"),
                    ],
                );
                ui.end_row();
            });
        ui.weak(
            "Schedules run while `follow-me daemon` is running, or with Run schedules ticked here.",
        );
    }
}

fn drift_line(ui: &mut egui::Ui, analysis: &Analysis) {
    if analysis.net == (0, 0) {
        ui.colored_label(GREEN, "No drift: each loop ends where it began.");
    } else {
        ui.colored_label(
            AMBER,
            format!(
                "Each loop ends {} from where it began, so it will drift.",
                describe_net(analysis.net)
            ),
        );
    }
}

fn math_ui(
    ui: &mut egui::Ui,
    e: &mut Editing,
    store: &PresetStore,
    arrows: bool,
    keys: bool,
) -> Option<Pick> {
    ui.weak("Describe input exactly instead of recording it. Holding keys with no mouse steps can't veer, and lines and circles are calculated, so they repeat exactly. Steps play instead of any recording.");
    ui.add_space(6.0);
    // Undo and Redo, unless a box has the keys for its own.
    if keys && !ui.ctx().wants_keyboard_input() {
        let (undo, redo) = ui.ctx().input_mut(|i| {
            let mut pressed = |key| {
                i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, key))
            };
            (pressed(egui::Key::Z), pressed(egui::Key::Y))
        });
        if undo {
            e.history.step(&mut e.draft, true);
        }
        if redo {
            e.history.step(&mut e.draft, false);
        }
    }
    let mut pick = None;
    ui.horizontal(|ui| {
        pick = template_menu(ui, store.root(), true);
        if ui
            .add_enabled(!e.draft.steps.is_empty(), egui::Button::new("Clear steps"))
            .on_hover_text("Go back to playing the recording")
            .clicked()
        {
            e.draft.steps.clear();
        }
        if ui
            .add_enabled(!e.history.undo.is_empty(), egui::Button::new("Undo"))
            .on_hover_text("Ctrl+Z")
            .clicked()
        {
            e.history.step(&mut e.draft, true);
        }
        if ui
            .add_enabled(!e.history.redo.is_empty(), egui::Button::new("Redo"))
            .on_hover_text("Ctrl+Y")
            .clicked()
        {
            e.history.step(&mut e.draft, false);
        }
        ui.separator();
        ui.label("Mouse counts per degree");
        let mut calibrated = e.draft.units_per_degree.is_some();
        if ui
            .checkbox(&mut calibrated, "")
            .on_hover_text("Needed for Turn steps")
            .changed()
        {
            e.draft.units_per_degree = calibrated.then_some(6.667);
        }
        if let Some(u) = &mut e.draft.units_per_degree {
            ui.add(
                egui::DragValue::new(u)
                    .speed(0.01)
                    .range(0.001..=1000.0)
                    .max_decimals(3),
            );
        }
    });
    ui.add_space(6.0);
    ui.columns(2, |columns| {
        let id = columns[0].id().with("steps");
        steps_ui(&mut columns[0], &mut e.draft.steps, id);
        let right = &mut columns[1];
        match (&e.analysis, &e.preview_error) {
            (Some(a), _) if e.draft.uses_script() => {
                right.label(format!(
                    "One loop takes {:.2}s. Mouse path:",
                    a.duration_us as f64 / 1e6
                ));
                path_ui(right, a, 300.0, arrows);
                drift_line(right, a);
            }
            (_, Some(err)) if e.draft.uses_script() => {
                right.colored_label(RED, err);
            }
            _ => {
                right.weak("Add a step to see its path here.");
            }
        }
    });
    // A gesture's over once nothing's held or being typed into.
    if !ui.input(|i| i.pointer.any_down()) && !ui.ctx().wants_keyboard_input() {
        e.history.settle(&e.draft);
    }
    pick
}

fn chain_ui(ui: &mut egui::Ui, e: &mut Editing, names: &[String], arrows: bool) {
    ui.weak("Plays other presets in order, as one script. Repeat, endless and input settings come from this preset, on the Settings tab. A chain plays instead of any steps or recording.");
    ui.add_space(6.0);
    let own_name = e.name.clone();
    let mut remove = None;
    let mut swap = None;
    let count = e.draft.chain.len();
    for (i, item) in e.draft.chain.iter_mut().enumerate() {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(format!("{}.", i + 1));
                egui::ComboBox::from_id_salt(("chain-part", i))
                    .selected_text(&item.preset)
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for name in names.iter().filter(|n| **n != own_name) {
                            ui.selectable_value(&mut item.preset, name.clone(), name);
                        }
                    });
                ui.label("plays");
                ui.add(egui::DragValue::new(&mut item.count).range(1..=100_000));
                ui.label("times, then waits");
                ui.add(
                    egui::DragValue::new(&mut item.gap_ms)
                        .range(0..=3_600_000)
                        .suffix(" ms"),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("×")
                        .on_hover_text("Remove from the chain")
                        .clicked()
                    {
                        remove = Some(i);
                    }
                    if ui
                        .add_enabled(i + 1 < count, egui::Button::new("Down").small())
                        .clicked()
                    {
                        swap = Some((i, i + 1));
                    }
                    if ui
                        .add_enabled(i > 0, egui::Button::new("Up").small())
                        .clicked()
                    {
                        swap = Some((i - 1, i));
                    }
                });
            });
        });
    }
    if let Some(i) = remove {
        e.draft.chain.remove(i);
    }
    if let Some((a, b)) = swap {
        e.draft.chain.swap(a, b);
    }
    let addable: Vec<&String> = names.iter().filter(|n| **n != own_name).collect();
    ui.add_enabled_ui(!addable.is_empty(), |ui| {
        ui.menu_button("Add part", |ui| {
            for name in &addable {
                if ui.button(name.as_str()).clicked() {
                    e.draft.chain.push(ChainItem {
                        preset: name.to_string(),
                        count: 1,
                        gap_ms: 0,
                    });
                    ui.close();
                }
            }
        });
    });
    ui.add_space(8.0);
    if !e.draft.uses_chain() {
        ui.weak("Add parts to make this preset a chain.");
    } else if let Some(error) = &e.preview_error {
        ui.colored_label(RED, error);
    } else if let Some(a) = &e.analysis {
        ui.label(format!(
            "One loop takes {:.2}s. Combined mouse path:",
            a.duration_us as f64 / 1e6
        ));
        path_ui(ui, a, 300.0, arrows);
        drift_line(ui, a);
    }
}

fn log_ui(ui: &mut egui::Ui) {
    let lines = follow_app::recent_log();
    if lines.is_empty() {
        ui.weak("Nothing yet. Runs, pauses and skipped schedules appear here, and in runs.log in the config folder.");
    }
    for line in lines {
        ui.monospace(line);
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(pacer) = &mut self.pacer {
            pacer.wait(ctx.input(|i| i.pointer.any_down()));
        }
        let shared = self.worker.shared.lock().unwrap().clone();
        let busy = shared.activity != Activity::Idle;
        self.take_heard_key();

        // A recording just finished: what's on disk is new.
        let recorded = match &self.last_activity {
            Activity::Recording { name, .. } | Activity::RecordCountdown { name, .. } if !busy => {
                Some(name.clone())
            }
            _ => None,
        };
        if let Some(name) = recorded {
            self.recording_finished(&name);
            if let Some(e) = &mut self.editing {
                Self::refresh_preview(&self.store, e);
            }
            self.refresh_names();
        }
        self.last_activity = shared.activity.clone();

        // The overlay hotkey steps through off, view and edit, from any window.
        if shared.overlay_presses != self.overlay_presses_seen {
            self.overlay_presses_seen = shared.overlay_presses;
            if self.pending.is_none() {
                self.overlay = match self.overlay {
                    OverlayMode::Off => OverlayMode::View,
                    // Only what can be edited, not math steps' preview.
                    OverlayMode::View
                        if !busy && self.amend.as_ref().is_some_and(|v| v.can_edit()) =>
                    {
                        OverlayMode::Edit
                    }
                    _ => OverlayMode::Off,
                };
            }
        }

        // Dropping a PNG on the window starts making a script from it.
        let dropped = ctx.input(|i| {
            i.raw
                .dropped_files
                .first()
                .and_then(|f| f.path.as_ref())
                .map(|p| p.display().to_string())
        });
        if let Some(path) = dropped.filter(|_| !busy && self.pending.is_none()) {
            let name = name_from_path(&path);
            self.image_form = Some(ImageForm::new(path, name));
        }

        if ctx.input(|i| i.viewport().close_requested()) && self.has_unsaved() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.ask_first(Next::Close);
        }

        self.global_shortcuts(ctx, busy);
        self.check_monitors(ctx);
        self.clickable.clear();
        self.top_bar(ctx, &shared);
        self.status_bar(ctx);
        self.side_panel(ctx, busy);
        self.central(ctx, busy);
        self.windows(ctx, &shared);
        self.template_windows(ctx);
        self.image_window(ctx);
        self.overlay_viewport(ctx, busy);
        self.save_changes();

        // Counts and the log change without any window event.
        if busy {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    /// The main window's background, as its panels leave it to this. This is only
    /// the main window: eframe clears the overlay and tools windows to transparent.
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        theme::surface(visuals.dark_mode).to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Lets go of any held keys before the process ends.
        self.worker.shutdown();
        if follow_backend::HUB_SUPPORTED && crate::hub_view::HubView::keep_running(&self.store) {
            // It takes the hub over once this process has gone.
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe).arg("--background").spawn();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overlay_never_exactly_covers_the_desktop() {
        let screen = (-1920.0, 0.0, 3840.0, 1080.0);
        let (x, y, w, h) = overlay_area(screen);
        assert!(x > screen.0 && y > screen.1);
        assert!(x + w < screen.0 + screen.2 && y + h < screen.1 + screen.3);
    }

    /// An app on its own folder, with "a" open and a line drawn but not saved.
    struct Rig {
        app: App,
        ctx: egui::Context,
        root: std::path::PathBuf,
        /// "a" as it is on disk, and with the unsaved line.
        saved: Recording,
        edited: Recording,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn wobbly(y: i32) -> Recording {
        Recording {
            header: Header::new(false),
            events: (1..=120)
                .map(|i| follow_core::event::TimedEvent {
                    t: i * 8000,
                    event: follow_core::event::InputEvent::MoveRel {
                        dx: 4,
                        dy: if i % 2 == 0 { y } else { -y },
                    },
                })
                .collect(),
        }
    }

    fn rig() -> Rig {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("follow-me-gui-test-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = PresetStore::new(root.clone());
        for (name, y) in [("a", 1), ("b", 3)] {
            store.save(name, &Preset::default()).unwrap();
            store
                .save_recording(name, &Preset::default(), &wobbly(y))
                .unwrap();
        }
        let mut app = App::with_parts(store, Config::default(), Worker::idle(), None);
        app.refresh_names();
        assert!(app.select("a"));
        app.sync_amend();
        let mut rig = Rig {
            app,
            ctx: egui::Context::default(),
            root,
            saved: wobbly(1),
            edited: wobbly(1),
        };
        rig.edit();
        rig
    }

    impl Rig {
        fn edit(&mut self) {
            let view = self.app.amend.as_mut().unwrap();
            view.set_tool(Tool::Line);
            let rect = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
            let surface = view.make_view(rect);
            let mut pointer = PointerTracker::default();
            let (from, to) = (Pos2::new(100.0, 100.0), Pos2::new(300.0, 160.0));
            for p in [
                pointer.press(from),
                pointer.moved(to, false),
                pointer.release(to),
            ] {
                view.pointer_input(&p, &surface, Surface::Canvas);
            }
            assert!(view.is_dirty());
            self.edited = view.current().clone();
        }

        fn on_disk(&self, name: &str) -> Recording {
            let preset = self.app.store.load(name).unwrap();
            self.app.store.load_recording(name, &preset).unwrap()
        }

        fn steps_in(&self, name: &str) -> usize {
            self.app.store.load(name).unwrap().steps.len()
        }

        fn has_edits(&self) -> bool {
            self.app
                .amend
                .as_ref()
                .is_some_and(|a| a.is_dirty() && *a.current() == self.edited)
        }

        /// A folder where the backup goes, so saving "a" fails.
        fn break_saving(&self) {
            std::fs::create_dir(self.root.join("presets/a/recording.jsonl.bak")).unwrap();
        }
    }

    fn risky() -> Vec<Next> {
        let (a, b) = (|| "a".to_string(), || "b".to_string());
        vec![
            Next::Open(b()),
            Next::Edit(b()),
            Next::New,
            Next::Duplicate(a()),
            Next::Duplicate(b()),
            Next::Merge(vec![a(), b()]),
            Next::Chain(vec![a(), b()]),
            Next::Import,
            Next::FromImage,
            Next::RemoveJitter(b(), Smoothing::Strong),
            Next::ToMath(b(), Style::Lines),
            Next::Record(a()),
            Next::AddTemplate(Box::new(line_template()), None),
            Next::Close,
        ]
    }

    fn line_template() -> follow_core::templates::Template {
        follow_core::templates::Template {
            description: String::new(),
            units_per_degree: None,
            steps: vec![follow_core::math::Step::Line {
                dx: 40.0,
                dy: 0.0,
                duration: "200ms".into(),
            }],
        }
    }

    #[test]
    fn adding_a_template_is_one_undo_of_steps_and_mode() {
        let mut r = rig();
        r.app.amend.as_mut().unwrap().revert();
        r.app
            .ask_first(Next::AddTemplate(Box::new(line_template()), None));
        assert!(r.app.pending.is_none(), "nothing unsaved to ask about");
        assert_eq!(r.steps_in("a"), 1, "saved straight away");
        let e = r.app.editing.as_mut().unwrap();
        assert!(r
            .app
            .message
            .as_deref()
            .is_some_and(|m| m.contains("instead of its recording")));
        e.history.step(&mut e.draft, true);
        assert!(e.draft.steps.is_empty());
        e.history.step(&mut e.draft, false);
        assert_eq!(e.draft.steps.len(), 1);
    }

    #[test]
    fn a_template_that_cant_be_added_changes_nothing() {
        let mut r = rig();
        r.app.amend.as_mut().unwrap().revert();
        let placed = follow_core::templates::Template {
            steps: vec![follow_core::math::Step::MoveTo { x: 3, y: 3 }],
            ..line_template()
        };
        let before = r.app.editing.as_ref().unwrap().draft.clone();
        r.app.ask_first(Next::AddTemplate(Box::new(placed), None));
        assert_eq!(r.app.editing.as_ref().unwrap().draft, before);
        assert!(r
            .app
            .message
            .as_deref()
            .is_some_and(|m| m.starts_with("Not added")));
    }

    #[test]
    fn anything_that_would_lose_edits_asks_and_does_nothing_yet() {
        for next in risky() {
            let mut r = rig();
            r.app.ask_first(next.clone());
            assert!(r.app.pending.is_some(), "{next:?} didn't ask");
            assert!(r.has_edits() && r.app.is_editing("a"), "{next:?}");
            assert_eq!(r.on_disk("a"), r.saved, "{next:?}");
            assert_eq!(r.steps_in("a") + r.steps_in("b"), 0, "{next:?}");
            assert_eq!(r.app.store.list().unwrap().len(), 2, "{next:?}");

            r.app.answer(Answer::Cancel, &r.ctx);
            assert!(r.app.pending.is_none() && r.has_edits(), "{next:?}");
        }
    }

    #[test]
    fn a_failed_save_goes_no_further() {
        for next in risky() {
            let mut r = rig();
            r.break_saving();
            r.app.ask_first(next.clone());
            r.app.answer(Answer::Save, &r.ctx);
            assert!(r.app.pending.is_some(), "{next:?} carried on");
            assert!(r.app.unsaved_error.is_some(), "{next:?} gave no reason");
            assert!(r.has_edits() && r.app.is_editing("a"), "{next:?}");
            assert_eq!(r.steps_in("b"), 0, "{next:?}");
            assert_eq!(r.app.store.list().unwrap().len(), 2, "{next:?}");
        }
    }

    #[test]
    fn save_keeps_the_edits_then_carries_on() {
        // Import opens a file picker, so it's left out.
        for next in risky().into_iter().filter(|n| !matches!(n, Next::Import)) {
            let mut r = rig();
            r.app.ask_first(next.clone());
            r.app.answer(Answer::Save, &r.ctx);
            assert!(r.app.pending.is_none(), "{next:?}");
            assert_eq!(r.on_disk("a"), r.edited, "{next:?}");
        }
    }

    #[test]
    fn dont_save_leaves_the_file_as_it_was() {
        for next in risky().into_iter().filter(|n| !matches!(n, Next::Import)) {
            let mut r = rig();
            r.app.ask_first(next.clone());
            r.app.answer(Answer::DontSave, &r.ctx);
            assert!(r.app.pending.is_none(), "{next:?}");
            assert_eq!(r.on_disk("a"), r.saved, "{next:?}");
        }
    }

    #[test]
    fn converting_another_preset_converts_that_one() {
        for answer in [Answer::Save, Answer::DontSave] {
            let mut r = rig();
            r.app.ask_first(Next::ToMath("b".into(), Style::Lines));
            r.app.answer(answer, &r.ctx);
            assert!(r.steps_in("b") > 0, "{answer:?}");
            assert_eq!(r.steps_in("a"), 0, "{answer:?}");
        }
    }

    #[test]
    fn removing_jitter_from_another_preset_smooths_that_one() {
        let mut r = rig();
        r.app
            .ask_first(Next::RemoveJitter("b".into(), Smoothing::Strong));
        r.app.answer(Answer::Save, &r.ctx);
        let view = r.app.amend.as_ref().unwrap();
        assert!(view.preset == "b" && view.is_dirty());
        assert_eq!(r.on_disk("a"), r.edited);
    }

    #[test]
    fn a_preset_that_wont_open_doesnt_get_another_changed_instead() {
        let b = || "b".to_string();
        for next in [
            Next::ToMath(b(), Style::Lines),
            Next::RemoveJitter(b(), Smoothing::Strong),
            Next::Open(b()),
        ] {
            let mut r = rig();
            std::fs::write(r.root.join("presets/b/preset.toml"), "not toml [").unwrap();
            r.app.ask_first(next.clone());
            r.app.answer(Answer::DontSave, &r.ctx);
            assert!(r.has_edits() && r.app.is_editing("a"), "{next:?}");
            assert_eq!(r.steps_in("a"), 0, "{next:?}");
        }
    }

    #[test]
    fn acting_on_the_open_preset_keeps_its_edits_without_asking() {
        let a = || "a".to_string();
        for next in [Next::Open(a()), Next::Edit(a()), Next::Record("b".into())] {
            let mut r = rig();
            r.app.ask_first(next.clone());
            assert!(r.app.pending.is_none() && r.has_edits(), "{next:?}");
        }
        let mut r = rig();
        r.app.ask_first(Next::RemoveJitter(a(), Smoothing::Strong));
        let view = r.app.amend.as_mut().unwrap();
        view.undo();
        assert_eq!(*view.current(), r.edited, "one Undo from the smoothing");
    }

    #[test]
    fn converting_the_open_preset_stops_if_it_cant_save() {
        let mut r = rig();
        r.break_saving();
        r.app.ask_first(Next::ToMath("a".into(), Style::Lines));
        assert!(r.has_edits());
        assert_eq!(r.steps_in("a"), 0);
    }

    #[test]
    fn renaming_keeps_edits_and_undo() {
        let mut r = rig();
        r.app.renaming = Some(("a".into(), "c".into()));
        r.app.commit_rename();
        r.app.sync_amend();
        assert!(r.has_edits() && r.app.is_editing("c"));
        r.app.save_unsaved().unwrap();
        assert_eq!(r.on_disk("c"), r.edited);
        let view = r.app.amend.as_mut().unwrap();
        view.undo();
        assert_eq!(*view.current(), r.saved);
    }

    #[test]
    fn renaming_a_part_doesnt_break_the_chain_thats_open() {
        let mut r = rig();
        r.app.save_unsaved().unwrap();
        r.app.chain_selected(&["a".to_string(), "b".to_string()]);
        let chain = r.app.editing.as_ref().unwrap().name.clone();
        r.app.renaming = Some(("b".into(), "c".into()));
        r.app.commit_rename();
        r.app.editing.as_mut().unwrap().draft.speed = 2.0;
        r.app.save_changes();
        assert_eq!(r.app.store.load(&chain).unwrap().chain[1].preset, "c");
    }

    #[test]
    fn setting_every_countdown_keeps_edits() {
        let mut r = rig();
        r.app.config.timers.play_countdown_secs = 9;
        r.app.apply_play_countdown();
        r.app.sync_amend();
        assert!(r.has_edits());
        assert_eq!(r.app.editing.as_ref().unwrap().draft.start_delay_secs, 9);
    }

    #[test]
    fn a_hotkey_recording_isnt_saved_over_and_edits_go_to_undo() {
        let mut r = rig();
        let fresh = wobbly(7);
        r.app
            .store
            .save_recording("a", &Preset::default(), &fresh)
            .unwrap();
        r.app.ask_first(Next::New);
        r.app.recording_finished("a");
        assert!(r.app.pending.is_none(), "the question no longer applies");
        let view = r.app.amend.as_mut().unwrap();
        assert!(!view.is_dirty() && *view.current() == fresh);
        view.undo();
        assert!(r.has_edits());
    }

    #[test]
    fn a_cancelled_recording_leaves_edits_alone() {
        let mut r = rig();
        r.app.recording_finished("a");
        assert!(r.has_edits());
    }

    /// Steps with a half-typed duration, which can't be saved.
    fn rig_with_invalid_settings() -> Rig {
        let mut r = rig();
        r.app.save_unsaved().unwrap();
        r.app.sync_amend();
        let wait = |duration: &str| follow_core::math::Step::Wait {
            duration: duration.into(),
        };
        r.app.editing.as_mut().unwrap().draft.steps = vec![wait("1s"), wait("5q")];
        r.app.save_changes();
        r
    }

    #[test]
    fn settings_that_cant_save_arent_dropped_without_asking() {
        for next in risky() {
            // This keeps the preset open, with its settings as they are.
            if matches!(next, Next::Record(_)) {
                continue;
            }
            let mut r = rig_with_invalid_settings();
            r.app.ask_first(next.clone());
            assert!(r.app.pending.is_some(), "{next:?} didn't ask");
            r.app.answer(Answer::Save, &r.ctx);
            assert!(r.app.unsaved_error.is_some(), "{next:?} carried on");
            let e = r.app.editing.as_ref().unwrap();
            assert!(e.name == "a" && e.draft.steps.len() == 2, "{next:?}");
            assert_eq!(r.app.store.list().unwrap().len(), 2, "{next:?}");
        }
    }

    #[test]
    fn reopening_or_converting_keeps_settings_that_cant_save() {
        let a = || "a".to_string();
        for next in [
            Next::Open(a()),
            Next::Edit(a()),
            Next::ToMath(a(), Style::Lines),
        ] {
            let mut r = rig_with_invalid_settings();
            r.app.ask_first(next.clone());
            let steps = &r.app.editing.as_ref().unwrap().draft.steps;
            assert_eq!(steps.len(), 2, "{next:?}");
            assert_eq!(r.steps_in("a"), 0, "{next:?}");
        }
        let mut r = rig_with_invalid_settings();
        r.app.convert_steps();
        assert_eq!(r.app.editing.as_ref().unwrap().draft.steps.len(), 2);
    }

    #[test]
    fn closing_without_saving_settings_that_cant_save_closes() {
        let mut r = rig_with_invalid_settings();
        r.app.ask_first(Next::Close);
        r.app.answer(Answer::DontSave, &r.ctx);
        let e = r.app.editing.as_ref().unwrap();
        assert!(e.draft == e.saved, "or closing would ask again, for ever");
    }

    #[test]
    fn putting_a_bad_setting_back_lets_save_work_again() {
        let mut r = rig_with_invalid_settings();
        r.app.editing.as_mut().unwrap().draft.steps.clear();
        r.app.save_changes();
        assert!(r.app.save_unsaved().is_ok());
    }

    #[test]
    fn file_names_become_valid_preset_names() {
        assert_eq!(name_from_path("/tmp/my drawing (2).png"), "my drawing -2");
        assert_eq!(name_from_path("/tmp/tree.png"), "tree");
        assert_eq!(name_from_path(""), "");
    }

    #[test]
    fn changing_mouse_mode_updates_the_open_editor() {
        let mut r = rig();
        r.app.save_unsaved().unwrap();
        let mut recording = r.on_disk("a");
        recording.events.insert(
            0,
            follow_core::event::TimedEvent {
                t: 0,
                event: follow_core::event::InputEvent::MoveAbs { x: 900, y: 500 },
            },
        );
        r.app
            .store
            .save_recording("a", &Preset::default(), &recording)
            .unwrap();
        r.app.select("a");
        r.app.sync_amend();
        r.app.editing.as_mut().unwrap().draft.mouse_mode = MouseMode::Absolute;
        r.app.save_changes();
        r.app.sync_amend();
        assert!(r.app.amend.as_ref().unwrap().is_fixed());
    }

    fn shown_text(r: &mut Rig, draw: impl Fn(&mut egui::Ui, &mut Editing)) -> String {
        let ctx = r.ctx.clone();
        let e = r.app.editing.as_mut().unwrap();
        let mut text = String::new();
        for _ in 0..3 {
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| draw(ui, e));
            });
            for shape in &output.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    text.push_str(t.galley.text());
                    text.push('|');
                }
            }
        }
        text
    }

    #[test]
    fn hub_window_takes_a_combination_and_settings_then_refuse_its_key() {
        let mut r = rig();
        r.app.hub_view.add_for(&r.app.store, &r.app.worker, "b");
        assert!(r.app.hub_view.is_listening());
        r.app.worker.shared.lock().unwrap().heard_combo = Some("F13".parse().unwrap());
        let shared = r.app.worker.shared.lock().unwrap().clone();
        let ctx = r.ctx.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| r.app.windows(ctx, &shared));
        assert!(!r.app.hub_view.is_listening());
        assert!(r.app.worker.shared.lock().unwrap().heard_combo.is_none());
        let (hub, _) = r.app.store.hub().unwrap();
        assert_eq!(hub.mappings.len(), 1);
        assert_eq!(
            (&*hub.mappings[0].combo, &*hub.mappings[0].preset),
            ("F13", "b")
        );
        assert_eq!(
            crate::hub_view::HubView::combos_for(&r.app.store, "b"),
            ["F13"]
        );

        let f13 = Key::from_name("F13").unwrap();
        let mut hotkeys = r.app.hotkeys;
        hotkeys.record = f13;
        r.app.set_hotkeys(hotkeys);
        assert_ne!(r.app.hotkeys.record, f13);
        assert!(r
            .app
            .settings_error
            .as_deref()
            .is_some_and(|e| e.contains("used by the hub, for b")));
    }

    #[test]
    fn esc_in_the_main_window_leaves_edit() {
        let mut r = rig();
        r.app.overlay = OverlayMode::Edit;
        let key = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let input = egui::RawInput {
            events: vec![key],
            ..Default::default()
        };
        let _ = r.ctx.run(input, |ctx| r.app.global_shortcuts(ctx, false));
        assert_eq!(r.app.overlay, OverlayMode::Off);
    }

    #[test]
    fn del_only_deletes_a_preset_when_the_list_was_clicked_last() {
        let mut r = rig();
        let press_delete = |r: &mut Rig| {
            let key = egui::Event::Key {
                key: egui::Key::Delete,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            let input = egui::RawInput {
                events: vec![key],
                ..Default::default()
            };
            let _ = r.ctx.run(input, |ctx| r.app.global_shortcuts(ctx, false));
        };
        press_delete(&mut r);
        assert!(
            r.app.confirm_delete.is_none(),
            "it was meant for the Editor"
        );
        r.app.list_focused = true;
        press_delete(&mut r);
        assert!(r.app.confirm_delete.is_some());
    }

    #[test]
    fn del_in_the_template_manager_never_reaches_the_presets() {
        let mut r = rig();
        r.app.list_focused = true;
        r.app.manager.focused = true;
        let key = egui::Event::Key {
            key: egui::Key::Delete,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let input = egui::RawInput {
            events: vec![key],
            ..Default::default()
        };
        let _ = r.ctx.run(input, |ctx| r.app.global_shortcuts(ctx, false));
        assert!(r.app.confirm_delete.is_none());
    }

    #[test]
    fn absolute_steps_arent_offered_a_switch_that_breaks_them() {
        let mut r = rig();
        let e = r.app.editing.as_mut().unwrap();
        e.draft.mouse_mode = MouseMode::Absolute;
        e.draft.steps = vec![follow_core::math::Step::MoveTo { x: 5, y: 5 }];
        let store = PresetStore::new(r.root.clone());
        let text = shown_text(&mut r, |ui, e| {
            math_ui(ui, e, &store, false, true);
        });
        assert!(!text.contains("switch to it"), "{text}");
    }
}
