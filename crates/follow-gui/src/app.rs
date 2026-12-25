//! The main window.

use crate::amend_view::{Action, AmendView, OverlayMode, Pointer, PointerTracker, Surface, Tool};
use crate::scene::Scene;
use crate::steps::{steps_ui, templates};
use crate::theme::{self, AMBER, GREEN, RED};
use crate::timeline::{analyse, describe_net, path_ui, timeline_ui, Analysis, Trim};
use crate::worker::{Command, Shared, Worker};
use anyhow::Context as _;
use eframe::egui::{self, Color32, Pos2, RichText, Sense, Vec2};
use follow_app::controller::Activity;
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
use follow_core::trace::{Placement, TraceOptions};
use std::time::{Duration, Instant};

/// Redraws of the on-screen overlay per second, at most, while it's changing.
const OVERLAY_FPS: u64 = 30;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Editor,
    Playback,
    Steps,
    Chain,
    Trim,
}

/// The selected preset, being edited. Valid changes save themselves.
struct Editing {
    name: String,
    draft: Preset,
    saved: Preset,
    error: Option<String>,
    analysis: Option<Analysis>,
    preview_error: Option<String>,
    trim: Trim,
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

/// Something waiting for unsaved amendments to be dealt with first.
enum Pending {
    Select(String),
    Close,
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
    pending: Option<Pending>,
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
        let mut app = App {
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
        };
        app.refresh_names();
        if let Some((first, _)) = app.names.first().cloned() {
            app.select(&first);
        }
        app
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

    /// Opens a preset, first asking about any unsaved amendments.
    fn request_select(&mut self, name: &str) {
        if self.amend.as_ref().is_some_and(|a| a.is_dirty()) {
            self.pending = Some(Pending::Select(name.to_string()));
        } else {
            self.select(name);
        }
    }

    fn select(&mut self, name: &str) {
        self.amend = None;
        self.amend_source = None;
        self.selection = vec![name.to_string()];
        match self.store.load(name) {
            Ok(preset) => {
                let mut editing = Editing {
                    name: name.to_string(),
                    draft: preset.clone(),
                    saved: preset,
                    error: None,
                    analysis: None,
                    preview_error: None,
                    trim: Trim::default(),
                };
                Self::refresh_preview(&self.store, &mut editing);
                self.editing = Some(editing);
                self.worker.send(Command::SetActive(Some(name.to_string())));
            }
            Err(e) => self.message = Some(format!("{name}: {e:#}")),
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
            return;
        }
        match e
            .draft
            .validate()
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
            Ok(()) => {
                self.refresh_names();
                if self.editing.as_ref().is_some_and(|e| e.name == old) {
                    self.select(&new);
                }
                self.selection = vec![new];
            }
            Err(e) => self.message = Some(format!("{e:#}")),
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
        self.request_select(name);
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
                    self.request_select(name);
                    self.tab = Tab::Editor;
                    ui.close();
                }
                if ui.button("Play").clicked() {
                    self.worker.send(Command::Play(name.to_string()));
                    ui.close();
                }
                if ui.button("Record").clicked() {
                    self.worker.send(Command::Record(name.to_string()));
                    ui.close();
                }
                ui.separator();
                if ui.button("Rename").clicked() {
                    self.start_rename(name);
                    ui.close();
                }
                if ui.button("Duplicate").clicked() {
                    self.duplicate(name);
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
                            self.merge(&[name.to_string(), other]);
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
                    self.merge(&group);
                    ui.close();
                }
                if ui
                    .button("Chain them")
                    .on_hover_text("Makes a preset that plays these in order, and follows later changes to them")
                    .clicked()
                {
                    self.chain_selected(&group);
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
                            self.open_and_remove_jitter(name, strength);
                            ui.close();
                        }
                    }
                });
                ui.menu_button("Convert to math", |ui| {
                    if ui.button("Straight lines").clicked() {
                        self.request_select(name);
                        self.convert_to_math(Style::Lines);
                        ui.close();
                    }
                    if ui.button("Curves").clicked() {
                        self.request_select(name);
                        self.convert_to_math(Style::Curves);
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

    fn open_and_remove_jitter(&mut self, name: &str, strength: Smoothing) {
        self.request_select(name);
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
                                    self.import();
                                    ui.close();
                                }
                            });
                            if primary(ui, true, "New")
                                .on_hover_text("Ctrl+N")
                                .clicked()
                            {
                                self.new_preset();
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
            let can_run = shared.capture_error.is_none();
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
                                self.worker.send(Command::Record(name.clone()));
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
                if self.amend.as_ref().is_some_and(|a| a.is_dirty()) {
                    ui.colored_label(AMBER, "Unsaved changes won't play until saved");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button("Settings")
                        .on_hover_text("Hotkeys, timers and appearance")
                        .clicked()
                    {
                        self.settings_open = true;
                    }
                    ui.weak(format!(
                        "{} record  ·  {} play  ·  {} panic",
                        self.hotkeys.record, self.hotkeys.play_pause, self.hotkeys.panic
                    ));
                });
            });
            ui.add_space(8.0);
            if let Some(error) = &shared.capture_error {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(RED, error);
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
                if let Some(message) = self.message.clone() {
                    ui.colored_label(AMBER, message);
                    if ui.small_button("×").on_hover_text("Dismiss").clicked() {
                        self.message = None;
                    }
                } else if let Some(last) = log.last() {
                    ui.weak(last);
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
            if self.editing.is_none() {
                ui.add_space(90.0);
                ui.vertical_centered(|ui| {
                    ui.heading("Welcome to follow-me");
                    ui.add_space(6.0);
                    ui.weak("Record what you do, or draw it, then replay it as often as you need.");
                    ui.add_space(14.0);
                    if primary(ui, true, "New preset").clicked() {
                        self.new_preset();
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
                self.tab_button(ui, Tab::Trim, "Trim");
            });
            ui.add_space(6.0);
            ui.separator();
            if self.tab == Tab::Editor {
                self.amend_tab(ui);
                return;
            }
            let names: Vec<String> = self.names.iter().map(|(n, _)| n.clone()).collect();
            let store = &self.store;
            let Some(e) = &mut self.editing else {
                return;
            };
            if let Some(error) = &e.error {
                ui.colored_label(RED, format!("Not saved: {error}"));
                ui.add_space(4.0);
            }
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // Changing a running preset would be confusing, as the run keeps
                    // using what it started with.
                    ui.add_enabled_ui(!busy, |ui| match self.tab {
                        Tab::Playback => playback_ui(ui, e),
                        Tab::Steps => math_ui(ui, e),
                        Tab::Chain => chain_ui(ui, e, &names),
                        Tab::Trim => {
                            if let Some(message) = timeline_tab(ui, store, e) {
                                self.message = Some(message);
                            }
                        }
                        Tab::Editor => {}
                    });
                });
        });
    }

    /// Makes sure the editor shows the selected preset as it is on disk, unless it
    /// has unsaved edits of its own.
    fn sync_amend(&mut self) {
        let Some(e) = &self.editing else {
            self.amend = None;
            self.amend_source = None;
            return;
        };
        if self
            .amend
            .as_ref()
            .is_some_and(|a| a.preset == e.name && a.is_dirty())
        {
            return;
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
            Action::OpenPreset(name) => self.request_select(&name),
        }
    }

    /// Replaces a recording's playback with steps joining its clicks and key
    /// presses.
    fn convert_to_math(&mut self, style: Style) {
        if let Some(recording) = self
            .amend
            .as_ref()
            .filter(|a| a.is_dirty())
            .map(|a| a.current().clone())
        {
            self.save_amendment(&recording);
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
        if let Some(view) = &mut self.amend {
            view.set_locked(busy);
        }
        if self.overlay == OverlayMode::Off {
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
        let area = overlay_area(screen);
        let window = (area.0, area.1);
        let surface = view.overlay_view(window, screen, 1.0);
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
                if ctx.input(|i| i.viewport().close_requested()) {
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
            if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
                mode = OverlayMode::Off;
            }
            egui::CentralPanel::default().show(ctx, |ui| {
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
        self.overlay = mode;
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
        let Some(view) = &mut self.amend else {
            ui.colored_label(RED, error.unwrap_or_else(|| "This can't be shown.".into()));
            return;
        };
        let mut action = None;
        if is_chain {
            action = view.chain_links(ui, &parts);
        }
        if let Some(a) = view.ui(ui, is_chain, &mut self.overlay) {
            action = Some(a);
        }
        if let Some(action) = action {
            self.apply_action(action);
        }
    }

    fn save_amendment(&mut self, recording: &Recording) {
        let Some(e) = &mut self.editing else {
            return;
        };
        match self.store.amend_recording(&e.name, &e.saved, recording) {
            Ok(()) => {
                if let Some(view) = &mut self.amend {
                    view.mark_saved();
                }
                e.trim = Trim::default();
                Self::refresh_preview(&self.store, e);
                let name = e.name.clone();
                follow_app::log_line(&self.store, &format!("{name}: saved"));
                self.refresh_names();
            }
            Err(err) => self.message = Some(format!("{err:#}")),
        }
    }

    fn convert_steps(&mut self) {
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
            self.create_from_image();
        }
    }

    fn save_config(&mut self) {
        if let Err(e) = self.store.save_config(&self.config) {
            self.settings_error = Some(format!("{e:#}"));
        }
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
                let before = (self.config.theme, self.config.overlay_opacity, self.config.pen_speed);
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
                if before != (self.config.theme, self.config.overlay_opacity, self.config.pen_speed) {
                    theme::apply(ctx, self.config.theme);
                    if let Some(view) = &mut self.amend {
                        view.pen_speed = self.config.pen_speed;
                    }
                    self.save_config();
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
        if let Some(name) = self.editing.as_ref().map(|e| e.name.clone()) {
            self.select(&name);
        }
    }

    fn windows(&mut self, ctx: &egui::Context, shared: &Shared) {
        self.settings_window(ctx, shared);
        if let Some(group) = self.confirm_delete.clone() {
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
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Delete").color(Color32::WHITE))
                                .fill(RED),
                        )
                        .clicked()
                    {
                        for name in &group {
                            if let Err(e) = self.store.remove(name) {
                                self.message = Some(format!("{e:#}"));
                            }
                        }
                        if self
                            .editing
                            .as_ref()
                            .is_some_and(|e| group.contains(&e.name))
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
        if let Some(pending) = &self.pending {
            let (title, target) = match pending {
                Pending::Close => ("Save your changes before closing?", None),
                Pending::Select(name) => ("Save your changes first?", Some(name.clone())),
            };
            egui::Window::new("Unsaved changes")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(title);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let finish = |app: &mut App, ctx: &egui::Context| {
                            app.pending = None;
                            match &target {
                                Some(name) => app.select(name),
                                None => {
                                    app.amend = None;
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                }
                            }
                        };
                        if primary(ui, true, "Save").clicked() {
                            if let Some(recording) =
                                self.amend.as_ref().map(|a| a.current().clone())
                            {
                                self.save_amendment(&recording);
                            }
                            finish(self, ctx);
                        }
                        if ui.button("Don't save").clicked() {
                            finish(self, ctx);
                        }
                        if ui.button("Cancel").clicked() {
                            self.pending = None;
                        }
                    });
                });
        }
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
    fn global_shortcuts(&mut self, ctx: &egui::Context, busy: bool) {
        if busy {
            return;
        }
        let new = ctx.input_mut(|i| {
            i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::N,
            ))
        });
        if new {
            self.new_preset();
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
        if ctx.wants_keyboard_input() || self.listening.is_some() {
            return;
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
        if delete && !self.selection.is_empty() {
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

fn math_ui(ui: &mut egui::Ui, e: &mut Editing) {
    ui.weak("Describe input exactly instead of recording it. Holding keys with no mouse steps can't veer, and lines and circles are calculated, so they repeat exactly. Steps play instead of any recording.");
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.menu_button("Add from template", |ui| {
            for (group, items) in templates() {
                ui.menu_button(group, |ui| {
                    for (name, steps) in items {
                        if ui.button(name).clicked() {
                            e.draft.steps.extend(steps);
                            ui.close();
                        }
                    }
                });
            }
        });
        if ui
            .add_enabled(!e.draft.steps.is_empty(), egui::Button::new("Clear steps"))
            .on_hover_text("Go back to playing the recording")
            .clicked()
        {
            e.draft.steps.clear();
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
    if e.draft.mouse_mode == MouseMode::Absolute
        && !e.draft.steps.is_empty()
        && ui
            .button("Math steps need relative mouse mode: switch to it")
            .clicked()
    {
        e.draft.mouse_mode = MouseMode::Relative;
    }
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
                path_ui(right, a, 300.0);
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
}

fn chain_ui(ui: &mut egui::Ui, e: &mut Editing, names: &[String]) {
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
        path_ui(ui, a, 300.0);
        drift_line(ui, a);
    }
}

fn timeline_tab(ui: &mut egui::Ui, store: &PresetStore, e: &mut Editing) -> Option<String> {
    let mut message = None;
    let Some(analysis) = &e.analysis else {
        ui.weak(e.preview_error.as_deref().unwrap_or("Nothing to show yet."));
        return None;
    };
    let can_trim = !e.draft.uses_script();
    let total = analysis.duration_us as f32 / 1e6;
    ui.label(format!("One loop takes {total:.2}s."));
    ui.add_space(4.0);
    timeline_ui(ui, analysis, &mut e.trim, can_trim);
    ui.add_space(8.0);
    if can_trim {
        ui.horizontal(|ui| {
            ui.label(format!(
                "Keep {:.2}s to {:.2}s (drag the orange handles)",
                total * e.trim.start,
                total * e.trim.end
            ));
            if ui
                .add_enabled(!e.trim.is_full(), egui::Button::new("Apply trim"))
                .clicked()
            {
                let (start, end) = (
                    (total * e.trim.start * 1e6) as u64,
                    (total * e.trim.end * 1e6) as u64,
                );
                let end = (e.trim.end < 1.0).then_some(end);
                let result = (|| -> anyhow::Result<()> {
                    let recording = store.load_recording(&e.name, &e.draft)?;
                    let trimmed = recording.trim(start, end);
                    anyhow::ensure!(
                        !trimmed.events.is_empty(),
                        "that range has no events, so nothing changed"
                    );
                    let path = store.recording_path(&e.name, &e.draft)?;
                    std::fs::copy(&path, path.with_extension("jsonl.bak"))?;
                    store.save_recording(&e.name, &e.draft, &trimmed)
                })();
                match result {
                    Ok(()) => {
                        e.trim = Trim::default();
                        message = Some(
                            "Trimmed. The previous version is saved as recording.jsonl.bak."
                                .to_string(),
                        );
                    }
                    Err(err) => message = Some(format!("{err:#}")),
                }
            }
            if ui
                .add_enabled(!e.trim.is_full(), egui::Button::new("Reset"))
                .clicked()
            {
                e.trim = Trim::default();
            }
        });
    }
    ui.add_space(8.0);
    ui.label("Mouse path (green dot is the start, red ring the end):");
    path_ui(ui, analysis, 260.0);
    drift_line(ui, analysis);
    if analysis.net != (0, 0)
        && can_trim
        && e.draft.mouse_mode == MouseMode::Relative
        && ui
            .button("Cancel the drift")
            .on_hover_text("Sets Mouse correction. The recording itself isn't changed.")
            .clicked()
    {
        e.draft.mouse_correction = MouseCorrection::CloseLoop;
    }
    if message.is_some() {
        App::refresh_preview(store, e);
    }
    message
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
        let shared = self.worker.shared.lock().unwrap().clone();
        let busy = shared.activity != Activity::Idle;
        self.take_heard_key();

        // A recording just finished: what's on disk is new.
        if matches!(self.last_activity, Activity::Recording { .. }) && !busy {
            if let Some(e) = &mut self.editing {
                e.trim = Trim::default();
                Self::refresh_preview(&self.store, e);
            }
            self.refresh_names();
        }
        self.last_activity = shared.activity.clone();

        // The overlay hotkey steps through off, view and edit, from any window.
        if shared.overlay_presses != self.overlay_presses_seen {
            self.overlay_presses_seen = shared.overlay_presses;
            self.overlay = match self.overlay {
                OverlayMode::Off => OverlayMode::View,
                OverlayMode::View if !busy => OverlayMode::Edit,
                _ => OverlayMode::Off,
            };
        }

        // Dropping a PNG on the window starts making a script from it.
        let dropped = ctx.input(|i| {
            i.raw
                .dropped_files
                .first()
                .and_then(|f| f.path.as_ref())
                .map(|p| p.display().to_string())
        });
        if let Some(path) = dropped.filter(|_| !busy) {
            let name = name_from_path(&path);
            self.image_form = Some(ImageForm::new(path, name));
        }

        if ctx.input(|i| i.viewport().close_requested())
            && self.amend.as_ref().is_some_and(|a| a.is_dirty())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending = Some(Pending::Close);
        }

        self.global_shortcuts(ctx, busy);
        self.top_bar(ctx, &shared);
        self.status_bar(ctx);
        self.side_panel(ctx, busy);
        self.central(ctx, busy);
        self.windows(ctx, &shared);
        self.image_window(ctx);
        self.overlay_viewport(ctx, busy);
        self.save_changes();

        // Counts and the log change without any window event.
        if busy {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    /// Lets an egui overlay window show what's behind it. Every panel in the main
    /// window paints its own background, so that stays solid.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Lets go of any held keys before the process ends.
        self.worker.shutdown();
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

    #[test]
    fn file_names_become_valid_preset_names() {
        assert_eq!(name_from_path("/tmp/my drawing (2).png"), "my drawing -2");
        assert_eq!(name_from_path("/tmp/tree.png"), "tree");
        assert_eq!(name_from_path(""), "");
    }
}
